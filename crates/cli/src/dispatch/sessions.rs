//! Session discovery for both interactive and headless callers.

use std::path::Path;

use concerto_core::CancellationToken;
use concerto_sessions::{SessionStore, SqliteSessionStore};
use serde_json::{json, Value};
use time::format_description::well_known::Rfc3339;

const DEFAULT_LIMIT: usize = 20;
const MAX_LIMIT: usize = 200;

pub(crate) fn help() {
    println!(
        "concerto sessions — inspect and continue saved work

  list [--json] [--limit N]  Recent sessions in this project (default {DEFAULT_LIMIT}, max {MAX_LIMIT})
  show <ID> [--json]         Conversation roles and text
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
            _ => anyhow::bail!("usage: concerto sessions list [--json] [--limit N]"),
        }
    }
    Ok((limit.unwrap_or(DEFAULT_LIMIT), json))
}

pub(crate) fn list(args: &[String], project: &Path) -> anyhow::Result<()> {
    let (limit, json) = list_options(args)?;
    let project = camino::Utf8Path::from_path(project)
        .ok_or_else(|| anyhow::anyhow!("project path is not valid UTF-8"))?;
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

pub(crate) fn show(args: &[String]) -> anyhow::Result<()> {
    let (id, json) = match args {
        [id] => (id, false),
        [id, flag] if flag == "--json" => (id, true),
        _ => anyhow::bail!("usage: concerto sessions show <session-id> [--json]"),
    };
    let id = crate::parse_session_id(id)?;
    let messages = tokio::runtime::Runtime::new()?.block_on(async {
        let store = SqliteSessionStore::connect_shared().await?;
        let cancel = CancellationToken::new();
        if store.load_session(id, cancel.clone()).await?.is_none() {
            return Err(concerto_sessions::SessionError::NotFound(id.to_string()));
        }
        store.load_messages(id, cancel).await
    })?;
    if json {
        // Keep this view aligned with the text command. Do not serialize
        // replay metadata, reasoning, tool arguments or tool result objects.
        let rows = messages
            .iter()
            .map(|message| json!({ "role": message.role, "content": message.content }))
            .collect::<Vec<_>>();
        println!("{}", json!({ "session_id": id.to_string(), "messages": rows }));
    } else {
        println!("=== Session {id} === ({} messages)\n", messages.len());
        for msg in messages {
            println!("[{:?}] {}\n", msg.role, msg.content);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
