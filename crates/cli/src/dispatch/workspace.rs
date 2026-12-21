//! Portable file/context workflows without provider setup.
use std::io::{IsTerminal, Read, Write};
use std::path::Path;
use std::sync::Arc;

use concerto_core::CancellationToken;
use concerto_orchestrator::harness_service::{build_standalone_harness, ApproveInvocationSink};
use concerto_orchestrator::workspace_files::{WorkspaceSearchOptions, MAX_DOCUMENT_BYTES};
use serde_json::{json, Value};

const USAGE: &str = "usage: concerto [--project DIR] workspace COMMAND\n\
    trust status|approve REVISION|revoke [--json]\n\
    list [DIR] [--json]\n\
    read PATH [--json | --raw]\n\
    read PATH --lines FIRST-LAST [--json]\n\
    context PATH ... [--json]\n\
    search QUERY PATH ... [--regex] [--ignore-case] [--max-results N] [--json]\n\
    search QUERY DIR --recursive [--paths] [--glob PATTERN] [--regex] [--ignore-case] [--max-results N] [--json]\n\
    write PATH --stdin (--expect REVISION | --create) --yes [--json]\n\
    delete PATH --expect REVISION --yes [--json]\n\
    diagnostics PATH.rs [--json]\n\
    hover|definition|completion|references PATH.rs LINE UTF16_COLUMN [--json]\n\
Read returns a revision for later write/delete. --raw is for redirected UTF-8\n\
export to an external editor. Apply its edited text with write --stdin; edits\n\
go through policy and audit. Language positions are zero-based; rust-analyzer\n\
is required. Whole documents are limited to 1 MiB. Select up to 32 explicit files.\n\
Use --recursive to search a directory or add --paths to find filenames.";

#[derive(Debug, PartialEq, Eq)]
struct Options {
    operation: String,
    paths: Vec<String>,
    query: String,
    recursive: bool,
    search: WorkspaceSearchOptions,
    lines: Option<(usize, usize)>,
    expected: Option<String>,
    create: bool,
    json: bool,
    raw: bool,
    line: u32,
    character: u32,
}

fn line_range(value: &str) -> anyhow::Result<(usize, usize)> {
    let (start, end) =
        value.split_once('-').ok_or_else(|| anyhow::anyhow!("use --lines FIRST-LAST"))?;
    let (start, end) = (start.parse::<usize>()?, end.parse::<usize>()?);
    anyhow::ensure!(
        start > 0 && end >= start && end - start < 400,
        "choose 1 to 400 consecutive lines starting at line 1 or later"
    );
    Ok((start, end))
}

fn parse_search_flag(
    options: &mut Options,
    args: &[String],
    index: &mut usize,
) -> anyhow::Result<()> {
    let search = &mut options.search;
    match args[*index].as_str() {
        "--recursive" if !options.recursive => options.recursive = true,
        "--paths" if !search.paths_only => search.paths_only = true,
        "--regex" if !search.regex => search.regex = true,
        "--ignore-case" if !search.ignore_case => search.ignore_case = true,
        "--glob" if search.glob.is_none() => {
            *index += 1;
            let glob = args.get(*index)
                .filter(|value| !value.starts_with('-') && !value.is_empty())
                .ok_or_else(|| anyhow::anyhow!("--glob requires one file pattern"))?;
            search.glob = Some(glob.clone());
        }
        "--max-results" if search.max_results.is_none() => {
            *index += 1;
            let count = args.get(*index).and_then(|value| value.parse::<usize>().ok())
                .ok_or_else(|| anyhow::anyhow!("--max-results requires a positive integer"))?;
            search.max_results = Some(count);
        }
        flag => anyhow::bail!("unexpected search argument '{flag}'. Use -- before a literal query starting with a dash."),
    }
    Ok(())
}

fn parse(args: &[String]) -> anyhow::Result<Options> {
    let operation = args.first().ok_or_else(|| anyhow::anyhow!(USAGE))?.clone();
    anyhow::ensure!(
        matches!(
            operation.as_str(),
            "list"
                | "read"
                | "context"
                | "search"
                | "write"
                | "delete"
                | "diagnostics"
                | "hover"
                | "definition"
                | "completion"
                | "references"
        ),
        "{USAGE}"
    );
    let mut options = Options {
        operation,
        paths: Vec::new(),
        query: String::new(),
        recursive: false,
        search: WorkspaceSearchOptions::default(),
        lines: None,
        expected: None,
        create: false,
        json: false,
        raw: false,
        line: 0,
        character: 0,
    };
    let mut confirmed = false;
    let mut stdin = false;
    let mut literal = false;
    let mut index = 1;
    while index < args.len() {
        let arg = &args[index];
        if literal {
            options.paths.push(arg.clone());
        } else {
            match arg.as_str() {
                "--" => literal = true,
                "--json" if !options.json => options.json = true,
                "--raw" if options.operation == "read" && !options.raw => options.raw = true,
                "--lines" if options.operation == "read" && options.lines.is_none() => {
                    index += 1;
                    let range =
                        args.get(index).ok_or_else(|| anyhow::anyhow!("use --lines FIRST-LAST"))?;
                    options.lines = Some(line_range(range)?);
                }
                flag if options.operation == "search" && flag.starts_with('-') => {
                    parse_search_flag(&mut options, args, &mut index)?;
                }
                "--yes"
                    if matches!(options.operation.as_str(), "write" | "delete") && !confirmed =>
                {
                    confirmed = true
                }
                "--stdin" if options.operation == "write" && !stdin => stdin = true,
                "--create" if options.operation == "write" && !options.create => {
                    options.create = true
                }
                "--expect"
                    if matches!(options.operation.as_str(), "write" | "delete")
                        && options.expected.is_none() =>
                {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| anyhow::anyhow!("--expect requires a revision"))?;
                    anyhow::ensure!(
                        value.len() == 64 && value.bytes().all(|c| c.is_ascii_hexdigit()),
                        "revision must be the 64-character hash returned by read"
                    );
                    options.expected = Some(value.to_ascii_lowercase());
                }
                value if !value.starts_with('-') => options.paths.push(value.to_owned()),
                other => anyhow::bail!("unexpected argument '{other}'; {USAGE}"),
            }
        }
        index += 1;
    }
    anyhow::ensure!(!(options.json && options.raw), "choose --json or --raw");
    anyhow::ensure!(!(options.raw && options.lines.is_some()), "--raw exports only complete files");
    if options.operation == "search" {
        anyhow::ensure!(options.paths.len() >= 2, "search requires QUERY and files");
        options.query = options.paths.remove(0);
        anyhow::ensure!(!options.query.is_empty(), "query cannot be empty");
        anyhow::ensure!(
            options.recursive || (!options.search.paths_only && options.search.glob.is_none()),
            "--paths and --glob require --recursive"
        );
        if let Some(limit) = options.search.max_results {
            let max = if options.recursive { 100 } else { 1000 };
            anyhow::ensure!(
                (1..=max).contains(&limit),
                "--max-results must be between 1 and {max}"
            );
        }
        anyhow::ensure!(
            !options.recursive || options.paths.len() == 1,
            "specify one search directory"
        );
    }
    if options.operation == "list" && options.paths.is_empty() {
        options.paths.push(".".into());
    }
    if matches!(options.operation.as_str(), "hover" | "definition" | "completion" | "references") {
        anyhow::ensure!(options.paths.len() == 3, "language query requires PATH LINE UTF16_COLUMN");
        options.line = options.paths[1].parse()?;
        options.character = options.paths[2].parse()?;
        options.paths.truncate(1);
    }
    let multi = matches!(options.operation.as_str(), "search" | "context");
    anyhow::ensure!(
        !options.paths.is_empty() && options.paths.len() <= if multi { 32 } else { 1 },
        "invalid file count; {USAGE}"
    );
    if matches!(options.operation.as_str(), "write" | "delete") {
        anyhow::ensure!(confirmed, "mutation requires --yes; {USAGE}");
        anyhow::ensure!(
            options.create != options.expected.is_some(),
            "choose exactly one of --create or --expect REVISION"
        );
    }
    anyhow::ensure!(options.operation != "write" || stdin, "write requires --stdin");
    Ok(options)
}

fn project_trust(args: &[String], project: &Path) -> anyhow::Result<()> {
    use concerto_config::project_trust::{set_approval, status};
    let global = concerto_config::default_config_path()
        .ok_or_else(|| anyhow::anyhow!("cannot determine the user configuration path"))?;
    let json = args.last().is_some_and(|value| value == "--json");
    let args = &args[..args.len() - usize::from(json)];
    let result = match args {
        [command] if command == "status" => serde_json::to_value(status(&global, project)?)?,
        [command, revision] if command == "approve" => {
            set_approval(&global, project, Some(revision))?;
            json!({"approved":true,"revision":revision})
        }
        [command] if command == "revoke" => {
            set_approval(&global, project, None)?;
            json!({"approved":false})
        }
        _ => {
            anyhow::bail!("usage: concerto workspace trust status|approve REVISION|revoke [--json]")
        }
    };
    if json {
        writeln!(std::io::stdout().lock(), "{result}")?;
    } else {
        serde_json::to_writer_pretty(std::io::stdout().lock(), &result)?;
        writeln!(std::io::stdout().lock())?;
        if result["approved"] == false
            && result["guarded_keys"].as_array().is_some_and(|keys| !keys.is_empty())
        {
            eprintln!("Review .concerto.toml, including provider destinations, commands and external resources. Only approve a revision you trust with `concerto workspace trust approve REVISION`.");
        }
    }
    Ok(())
}

pub(crate) fn run(args: &[String], project: &Path) -> anyhow::Result<()> {
    if matches!(args.first(),Some(arg) if arg=="trust") {
        return project_trust(&args[1..], project);
    }
    if matches!(args, [arg] if matches!(arg.as_str(), "help" | "--help" | "-h")) {
        println!("{USAGE}");
        return Ok(());
    }
    let options = parse(args)?;
    anyhow::ensure!(
        !options.raw || !std::io::stdout().is_terminal(),
        "--raw requires redirected stdout; use JSON for terminal-safe inspection"
    );
    let content = if options.operation == "write" {
        anyhow::ensure!(
            !std::io::stdin().is_terminal(),
            "redirect the edited UTF-8 buffer to stdin"
        );
        let mut bytes = Vec::new();
        std::io::stdin().take(MAX_DOCUMENT_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        anyhow::ensure!(bytes.len() <= MAX_DOCUMENT_BYTES, "document exceeds 1 MiB limit");
        Some(String::from_utf8(bytes)?)
    } else {
        None
    };
    let project = project.canonicalize()?;
    let config = concerto_config::load_config(None, Some(&project))?;
    let runtime = tokio::runtime::Runtime::new()?;
    let value = runtime.block_on(async {
        let cancel = CancellationToken::new();
        let signal = cancel.clone();
        let listener = tokio::spawn(async move { if tokio::signal::ctrl_c().await.is_ok() { signal.cancel(); } });
        let result = async {
            let harness = tokio::select! {
                biased;
                _ = cancel.cancelled() => anyhow::bail!("cancelled"),
                result = build_standalone_harness(&project, &config, false, Arc::new(ApproveInvocationSink)) => result?,
            };
            let service = &harness.service;
            let path = &options.paths[0];
            let value = match options.operation.as_str() {
                "list" => service.workspace_list(path, cancel.clone()).await?,
                "diagnostics" | "hover" | "definition" | "completion" | "references" => service.workspace_language(path, &options.operation, options.line, options.character, cancel.clone()).await?,
                "read" => match options.lines {
                    Some((first,last)) => service.workspace_lines(path, first, last, cancel.clone()).await?,
                    None => serde_json::to_value(service.workspace_read(path, cancel.clone()).await?)?,
                },
                "search" if options.recursive => service.workspace_search_tree_with_options(path, &options.query, &options.search, cancel.clone()).await?,
                "search" => service.workspace_search_with_options(&options.paths, &options.query, &options.search, cancel.clone()).await?,
                "context" => {
                    let mut documents = Vec::new();
                    let mut total = 0;
                    for path in &options.paths {
                        let document = service.workspace_read(path, cancel.clone()).await?;
                        total += document.content.len();
                        anyhow::ensure!(total <= 4 * MAX_DOCUMENT_BYTES, "context exceeds 4 MiB; select fewer files");
                        documents.push(document);
                    }
                    json!({"documents": documents, "bytes": total})
                }
                "write" => service.workspace_write(path, content.as_deref().unwrap_or_default(), options.expected.as_deref(), cancel.clone()).await?,
                "delete" => service.workspace_delete(path, options.expected.as_deref().unwrap_or_default(), cancel.clone()).await?,
                _ => anyhow::bail!(USAGE),
            };
            Ok::<Value, anyhow::Error>(value)
        }.await;
        listener.abort();
        result
    })?;
    if options.raw {
        let content =
            value["content"].as_str().ok_or_else(|| anyhow::anyhow!("read returned no text"))?;
        std::io::stdout().write_all(content.as_bytes())?;
    } else if options.json {
        println!("{}", serde_json::to_string(&value)?);
    } else {
        println!("{}", serde_json::to_string_pretty(&value)?);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).into()).collect()
    }

    #[test]
    fn workspace_navigation_rejects_ambiguous_or_unbounded_arguments() {
        for values in [
            vec!["read", "file", "--raw", "--lines", "2-3"],
            vec!["read", "file", "--lines", "1-401"],
            vec!["read", "file", "--lines", "3-2"],
            vec!["read", "file", "--lines", "0-1"],
            vec!["read", "file", "--lines"],
            vec!["search", "foo", "file", "--paths"],
            vec!["search", "foo", "one", "two", "--recursive"],
            vec!["search", "foo", "--recursive"],
            vec!["read", "foo", "--recursive"],
            vec!["read", "foo", "--regex"],
            vec!["search", "foo", "file", "--regex", "--regex"],
            vec!["search", "foo", "file", "--ignore-case", "--ignore-case"],
            vec!["search", "foo", "file", "--glob", "*.txt"],
            vec!["search", "foo", ".", "--recursive", "--glob", "--json"],
            vec!["search", "foo", ".", "--recursive", "--max-results", "101"],
            vec!["search", "foo", "file", "--max-results", "0"],
            vec!["search", "foo", "file", "--max-results", "1001"],
            vec!["search", "foo", "file", "--max-results"],
        ] {
            assert!(parse(&args(&values)).is_err(), "{values:?}");
        }
        let options = parse(&args(&["read", "file", "--lines", "2-401"])).unwrap();
        assert_eq!(options.lines, Some((2, 401)));
        let options =
            parse(&args(&["search", "--recursive", "--paths", "--", "--flag", "."])).unwrap();
        assert_eq!(options.query, "--flag");
        assert!(options.recursive && options.search.paths_only);
    }

    #[test]
    fn mutations_require_confirmation_and_one_revision_mode() {
        for values in [
            vec!["write", "a", "--stdin", "--create"],
            vec!["write", "a", "--stdin", "--yes"],
            vec!["delete", "a", "--yes"],
            vec!["delete", "a", "--create", "--yes"],
            vec!["write", "a", "--stdin", "--expect", "invalid", "--yes"],
            vec!["read", "a", "--raw", "--json"],
            vec!["search", "", "a"],
        ] {
            assert!(parse(&args(&values)).is_err(), "{values:?}");
        }
        assert!(parse(&args(&["write", "a", "--stdin", "--create", "--yes"])).is_ok());
        let revision = "a".repeat(64);
        assert!(parse(&args(&["delete", "a", "--expect", &revision, "--yes"])).is_ok());
        assert!(parse(&args(&[
            "write", "a", "--stdin", "--expect", &revision, "--create", "--yes"
        ]))
        .is_err());
    }

    #[test]
    fn literal_operands_preserve_startup_flag_names() {
        let options = parse(&args(&["search", "--json", "--", "--fast", "--project"])).unwrap();
        assert_eq!(options.query, "--fast");
        assert_eq!(options.paths, ["--project"]);
        assert!(options.json);
    }
}
