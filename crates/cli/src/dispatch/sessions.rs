//! Session discovery for both interactive and headless callers.

use std::path::Path;

use concerto_core::CancellationToken;
use concerto_sessions::{SessionStore, SqliteSessionStore};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = concerto_sessions::history::MAX_MATCHES;

pub(crate) fn help() {
    println!(
        "concerto sessions — inspect and continue saved work

  list [--json] [--limit N]  Recent sessions in this project (default {DEFAULT_LIMIT}, max {MAX_LIMIT})
  show <ID> [--json]         Conversation roles and text, numbered from 1
  search <text> [--json] [--limit N]
                             Find user and assistant text in this project
  fork <ID> [--through N] [--json]
                             Copy this project's conversation through message N
                             (default all). Leaves the active session unchanged.
  events <ID>                Recorded events
  cache <ID> [--json]        Provider cache report
  runtime <ID> [--json]      Runtime state (see sessions runtime --help)
  resume <ID>                Switch to this session and open the terminal UI
  prune --older-than DAYS [--keep N] [--dry-run] [--all-projects]

Use concerto run --resume <ID|active> PROMPT for a headless follow-up.
Use concerto run --new PROMPT for a separate conversation."
    );
}

fn list_options(args: &[String]) -> anyhow::Result<(usize, bool)> {
    let mut args = args.iter().map(String::as_str);
    let mut json = false;
    let mut limit = None;
    while let Some(arg) = args.next() {
        match arg {
            "--json" if !json => json = true,
            "--limit" if limit.is_none() => {
                limit = args
                    .next()
                    .and_then(|value| value.parse::<usize>().ok())
                    .filter(|count| (1..=MAX_LIMIT).contains(count));
                if limit.is_none() {
                    anyhow::bail!("--limit must be an integer between 1 and {MAX_LIMIT}");
                }
            }
            _ => anyhow::bail!("expected at most one --json and one --limit N"),
        }
    }
    Ok((limit.unwrap_or(DEFAULT_LIMIT), json))
}

pub(crate) fn list(args: &[String], project: &Path) -> anyhow::Result<()> {
    let (limit, json) = list_options(args)?;
    let project = utf8_project(project)?;
    let (sessions, active) = tokio::runtime::Runtime::new()?.block_on(async {
        let store = SqliteSessionStore::connect_shared().await?;
        let cancel = CancellationToken::new();
        let sessions = store.list_sessions_for_project(project, limit, cancel.clone()).await?;
        let active = store.get_active_session_for_project(project, cancel).await?;
        Ok::<_, concerto_sessions::SessionError>((sessions, active))
    })?;
    if json {
        let rows = sessions
            .iter()
            .map(|s| {
                Ok(json!({
                    "session_id": s.id.to_string(),
                    "created_at": s.created_at.format(&Rfc3339)?,
                    "provider": s.provider,
                    "model": s.model,
                    "message_count": s.message_count,
                    "tokens_in": s.total_tokens_in,
                    "tokens_out": s.total_tokens_out,
                    "cost_usd": s.total_cost_usd,
                }))
            })
            .collect::<anyhow::Result<Vec<Value>>>()?;
        println!(
            "{}",
            json!({
                "project": project.as_str(),
                "active_session_id": active.map(|id| id.to_string()),
                "sessions": rows
            })
        );
    } else if sessions.is_empty() {
        println!("No sessions found.");
    } else {
        println!("=== Recent Sessions ===");
        for s in sessions {
            let marker = if active == Some(s.id) { '*' } else { ' ' };
            println!(
                "{marker} {} — {} msgs, ${:.4}, created {}",
                s.id,
                s.message_count,
                s.total_cost_usd,
                s.created_at.format(&Rfc3339)?
            );
        }
    }
    Ok(())
}

fn utf8_project(project: &Path) -> anyhow::Result<&camino::Utf8Path> {
    camino::Utf8Path::from_path(project)
        .ok_or_else(|| anyhow::anyhow!("project path is not valid UTF-8"))
}

pub(crate) fn search(args: &[String], project: &Path) -> anyhow::Result<()> {
    let (query, options) = match args {
        [dash, query, options @ ..] if dash == "--" => (query, options),
        [query, options @ ..] if !query.starts_with('-') => (query, options),
        _ => anyhow::bail!("usage: concerto sessions search <text> [--json] [--limit N]"),
    };
    let (limit, json) = list_options(options)?;
    let project = utf8_project(project)?;
    let result = tokio::runtime::Runtime::new()?.block_on(async {
        let store = SqliteSessionStore::connect_shared().await?;
        store.search_history(project, query, limit, CancellationToken::new()).await
    })?;
    if json {
        let rows = result
            .matches
            .iter()
            .map(|hit| {
                json!({
                    "session_id": hit.session_id.to_string(),
                    "message_number": hit.message_number,
                    "role": hit.role,
                    "excerpt": hit.excerpt,
                })
            })
            .collect::<Vec<_>>();
        println!(
            "{}",
            json!({
                "project": project.as_str(), "matches": rows, "has_more": result.has_more
            })
        );
    } else if result.matches.is_empty() {
        println!("No matching messages.");
    } else {
        for hit in result.matches {
            println!(
                "{} #{} [{:?}] {}",
                hit.session_id,
                hit.message_number,
                hit.role,
                hit.excerpt.escape_debug()
            );
        }
        if result.has_more {
            println!(
                "More matches available. Refine the query or increase --limit (max {MAX_LIMIT})."
            );
        }
    }
    Ok(())
}

fn fork_options(
    args: &[String],
) -> anyhow::Result<(concerto_core::ids::Ulid, Option<usize>, bool)> {
    const USAGE: &str = "usage: concerto sessions fork <ID> [--through N] [--json]";
    let (value, rest) = args.split_first().ok_or_else(|| anyhow::anyhow!(USAGE))?;
    let id = crate::parse_session_id(value)?;
    let mut args = rest.iter().map(String::as_str);
    let mut through = None;
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg {
            "--json" if !json => json = true,
            "--through" if through.is_none() => {
                through = args.next().and_then(|v| v.parse::<usize>().ok()).filter(|n| *n > 0);
                if through.is_none() {
                    anyhow::bail!("--through requires a positive message number");
                }
            }
            _ => anyhow::bail!(USAGE),
        }
    }
    Ok((id, through, json))
}

pub(crate) fn fork(args: &[String], project: &Path) -> anyhow::Result<()> {
    let (source, through, json) = fork_options(args)?;
    let project = utf8_project(project)?;
    let fork = tokio::runtime::Runtime::new()?.block_on(async {
        let store = SqliteSessionStore::connect_shared().await?;
        store.fork_session(project, source, through, CancellationToken::new()).await
    })?;
    if json {
        println!(
            "{}",
            json!({
                "session_id": fork.session_id.to_string(),
                "source_session_id": source.to_string(),
                "message_count": fork.message_count,
            })
        );
    } else {
        println!("Copied {} messages from {source} into {}.", fork.message_count, fork.session_id);
        println!("Continue with concerto run --resume {} PROMPT", fork.session_id);
    }
    Ok(())
}

fn display_text(value: &str) -> String {
    let mut clean = String::with_capacity(value.len());
    for c in value.chars() {
        match c {
            '\n' | '\t' => clean.push(c),
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => clean.extend(c.escape_unicode()),
            _ if c.is_control() => clean.extend(c.escape_debug()),
            _ => clean.push(c),
        }
    }
    clean
}

pub(crate) fn show(args: &[String]) -> anyhow::Result<()> {
    let (id, json) = match args {
        [id] => (id, false),
        [id, flag] if flag == "--json" => (id, true),
        _ => anyhow::bail!("usage: concerto sessions show <session-id> [--json]"),
    };
    let id = crate::parse_session_id(id)?;
    let (messages, origin) = tokio::runtime::Runtime::new()?.block_on(async {
        let store = SqliteSessionStore::connect_shared().await?;
        let cancel = CancellationToken::new();
        if store.load_session(id, cancel.clone()).await?.is_none() {
            return Err(concerto_sessions::SessionError::NotFound(id.to_string()));
        }
        let origin = store.fork_origin(id, cancel.clone()).await?;
        Ok((store.load_messages(id, cancel).await?, origin))
    })?;
    if json {
        // Keep this view aligned with the text command. Do not serialize
        // replay metadata, reasoning, tool arguments or tool result objects.
        let rows = messages
            .iter()
            .map(|message| json!({ "role": message.role, "content": message.content }))
            .collect::<Vec<_>>();
        let mut result = json!({ "session_id": id.to_string(), "messages": rows });
        if let Some(origin) = origin {
            result["forked_from"] = json!({
                "session_id": origin.source_session_id.to_string(),
                "message_count": origin.message_count,
            });
        }
        println!("{result}");
    } else {
        println!("=== Session {id} === ({} messages)\n", messages.len());
        if let Some(origin) = origin {
            println!(
                "Forked from {} after {} messages.\n",
                origin.source_session_id, origin.message_count
            );
        }
        for (index, msg) in messages.iter().enumerate() {
            println!("#{} [{:?}] {}\n", index + 1, msg.role, display_text(&msg.content));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_fork_requires_an_unambiguous_message_number() {
        let id = concerto_core::ids::Ulid::new();
        let options = |flags: &str| {
            let args = std::iter::once(id.to_string())
                .chain(flags.split_whitespace().map(str::to_owned))
                .collect::<Vec<_>>();
            fork_options(&args)
        };
        assert_eq!(options("").unwrap(), (id, None, false));
        assert_eq!(options("--json --through 3").unwrap(), (id, Some(3), true));
        for bad in [
            "--through",
            "--through 0",
            "--through -1",
            "--through 1 --through 2",
            "--json --json",
            "--limit 3",
            "--through all",
        ] {
            assert!(options(bad).is_err(), "{bad}");
        }
        assert!(fork_options(&[]).is_err());
        assert!(fork_options(&["not-a-session".into()]).is_err());
    }

    #[test]
    fn session_display_escapes_terminal_controls_but_preserves_code() {
        let text = "fn main() {\n\tlet x = '\\\\';\n}\n";
        assert_eq!(display_text(text), text);
        for control in ['\r', '\x1b', '\u{009b}', '\u{202e}', '\u{2067}'] {
            assert!(!display_text(&control.to_string()).contains(control));
        }
    }

    #[test]
    fn list_limits_are_bounded_and_flags_are_unambiguous() {
        assert_eq!(list_options(&[]).unwrap(), (20, false));
        assert_eq!(
            list_options(&["--limit".into(), "200".into(), "--json".into()]).unwrap(),
            (200, true)
        );
        for bad in [
            "--limit",
            "--limit 0",
            "--limit 201",
            "--limit --json",
            "--json --json",
            "--limit 1 --limit 2",
            "extra",
        ] {
            let args = bad.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
            assert!(list_options(&args).is_err(), "{bad}");
        }
    }
}
