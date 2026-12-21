//! Policy boundary regressions exercised against real actions and rule order.

use super::*;
use crate::shell_security::{ShellPermission, ShellSecurity};
use serde_json::json;

fn audit_log() -> Arc<TestAuditLog> {
    Arc::new(TestAuditLog { entries: std::sync::Mutex::new(Vec::new()) })
}

#[test]
fn literal_command_regex_cannot_replace_a_path_glob_or_be_replaced_by_it() {
    let deny = PolicyRule::AutoDeny(Condition::PathGlob("private".into()));
    let allow = PolicyRule::AutoApprove(Condition::CommandPattern("glob:private".into()));
    let file = json!({"path":"private"});
    let command = json!({"command":"glob:private"});
    for mut rules in [vec![allow.clone(), deny.clone()], vec![deny, allow]] {
        rules.push(PolicyRule::AutoApprove(Condition::ToolName("filesystem".into())));
        let engine = SimplePolicyEngine::new(rules, audit_log());
        assert_eq!(
            engine.evaluate_rules(&make_action("filesystem", &file)),
            Some((PolicyVerdict::Deny, "auto_deny".into()))
        );
        assert_eq!(
            engine.evaluate_rules(&make_action("shell", &command)),
            Some((PolicyVerdict::Allow, "auto_approve".into()))
        );
    }
}

#[test]
fn invalid_nested_denial_cannot_fall_through_to_an_allow_rule() {
    let denial = Condition::All(vec![
        Condition::Always,
        Condition::Any(vec![
            Condition::ResolvedExecutable("[".into()),
            Condition::Not(Box::new(Condition::Not(Box::new(Condition::ArgvPattern("(".into()))))),
        ]),
    ]);
    let engine = SimplePolicyEngine::new(
        vec![PolicyRule::AutoDeny(denial), PolicyRule::AutoApprove(Condition::Always)],
        audit_log(),
    );
    let error = engine.validate().unwrap_err().to_string();
    for pattern in ["[", "("] {
        assert!(error.contains(&format!("invalid regex pattern: {pattern}")));
    }
    assert_eq!(
        engine.evaluate_rules(&make_action("shell", &empty_input())),
        Some((PolicyVerdict::Deny, "invalid_rule".into()))
    );
}

#[tokio::test]
async fn cancelled_ceiling_cannot_pass_a_local_read() {
    let audit = audit_log();
    let engine = SimplePolicyEngine::new(Vec::new(), audit.clone()).with_shell_security(
        ShellSecurity { writes: ShellPermission::Deny, ..Default::default() },
        std::env::current_dir().unwrap(),
    );
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = engine
        .evaluate_security_ceiling(&make_action("filesystem", &json!({"operation":"read"})), cancel)
        .await;
    assert!(matches!(result, Err(PolicyError::Cancelled)));
    assert!(audit.entries.lock().unwrap().is_empty());
}

fn ceiling(writes: ShellPermission, processes: ShellPermission) -> SimplePolicyEngine {
    let security = ShellSecurity { writes, processes, ..ShellSecurity::default() };
    SimplePolicyEngine::new(vec![PolicyRule::AutoApprove(Condition::Always)], audit_log())
        .with_shell_security(security, std::env::current_dir().unwrap())
}

#[test]
fn write_ceiling_distinguishes_git_and_filesystem_reads_from_mutations() {
    use ShellPermission::{Deny, Policy};
    let engine = ceiling(Deny, Policy);
    for (tool, operations, expected) in [
        ("filesystem", &["search", "read", "exists", "list"][..], PolicyVerdict::Allow),
        (
            "filesystem",
            &["write", "copy", "delete", "edit", "status", "unknown"][..],
            PolicyVerdict::Deny,
        ),
        ("git", &["status", "diff", "log", "show", "blame"][..], PolicyVerdict::Allow),
        ("git", &["restore", "add", "commit", "search", "unknown"][..], PolicyVerdict::Deny),
        ("clock", &["show", "time", "read"][..], PolicyVerdict::Allow),
    ] {
        for operation in operations {
            let input = json!({"operation":operation});
            let (verdict, _) = engine.apply_shell_security(
                &make_action(tool, &input),
                PolicyVerdict::Allow,
                "policy".into(),
            );
            assert_eq!(verdict, expected, "{tool} {operation}");
        }
    }
}

#[test]
fn process_approval_preserves_a_stricter_verdict_and_its_rule() {
    use ShellPermission::{Ask, Deny, Policy};
    let prompt = PolicyVerdict::RequireApproval { timeout: std::time::Duration::from_secs(30) };
    let managed =
        PolicyVerdict::RequireApprovalWithTimeout { timeout: std::time::Duration::from_secs(8) };
    let input = json!({"command":"test"});
    for tool in ["shell", "process"] {
        let action = make_action(tool, &input);
        for (writes, processes, expected) in [
            (Ask, Policy, prompt.clone()),
            (Policy, Ask, prompt.clone()),
            (Policy, Policy, PolicyVerdict::Allow),
            (Ask, Deny, PolicyVerdict::Deny),
        ] {
            let engine = ceiling(writes, processes);
            let rule = "require_approval_with_timeout";
            assert_eq!(
                engine.apply_shell_security(&action, PolicyVerdict::Allow, "allow".into()).0,
                expected,
                "{tool} {writes:?} {processes:?}"
            );
            if expected != PolicyVerdict::Deny {
                assert_eq!(
                    engine.apply_shell_security(&action, managed.clone(), rule.into()),
                    (managed.clone(), rule.into())
                );
            }
        }
    }
}

#[tokio::test]
async fn independent_ceiling_records_interventions_once_and_leaves_passes_unaudited() {
    let root = tempfile::tempdir().unwrap();
    let audit = audit_log();
    let security = ShellSecurity {
        protected_paths: vec!["config/secret".into()],
        writes: ShellPermission::Ask,
        ..ShellSecurity::default()
    };
    let engine = SimplePolicyEngine::new(Vec::new(), audit.clone())
        .with_shell_security(security, root.path().to_owned());
    for (operation, path, expected) in [
        ("search", "config", PolicyVerdict::Allow),
        ("read", "config/secret", PolicyVerdict::Deny),
        ("delete", "config", PolicyVerdict::Deny),
        (
            "write",
            "notes",
            PolicyVerdict::RequireApproval { timeout: std::time::Duration::from_secs(30) },
        ),
    ] {
        let input = json!({"operation":operation,"path":path});
        let verdict = engine
            .evaluate_security_ceiling(&make_action("filesystem", &input), CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(verdict, expected, "{operation} {path}");
    }
    let entries = audit.entries.lock().unwrap();
    let rules: Vec<_> = entries.iter().filter_map(|row| row.rule_matched.as_deref()).collect();
    assert_eq!(entries.len(), 3);
    assert_eq!(
        rules,
        [
            "shell_security_protected_path",
            "shell_security_protected_path",
            "shell_security_approval"
        ]
    );
}

#[test]
fn missing_security_paths_preserve_components_and_apply_parent_steps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    for name in ["new/./file", "new/sub/../file", "other/../new/file"] {
        assert_eq!(resolve_security_path(&root.join(name)), Some(root.join("new/file")));
    }
}

#[test]
fn git_rules_bind_both_command_and_tool() {
    let engine = SimplePolicyEngine::new(Vec::new(), audit_log());
    for (tool, operation, matches) in
        [("git", "show", true), ("git", "commit", false), ("filesystem", "show", false)]
    {
        assert_eq!(
            engine.eval_cond(
                &Condition::GitOperation("show".into()),
                &make_action(tool, &json!({"operation":operation}))
            ),
            matches
        );
    }
}

#[test]
fn nested_globs_match_exact_directory_depth_and_single_wildcards() {
    let condition = Condition::All(vec![
        Condition::Not(Box::new(Condition::PathGlob("src/review/*.rs".into()))),
        Condition::Any(vec![Condition::PathGlob("src/**/*-test.rs".into())]),
    ]);
    let engine =
        SimplePolicyEngine::new(vec![PolicyRule::AutoApprove(condition.clone())], audit_log());
    assert!(engine.validate().is_ok());
    for (path, expected) in [
        ("src/review/a-test.rs", false),
        ("src/review/sub/a-test.rs", true),
        ("src/a-test.rs", true),
        ("src/aXtest.rs", false),
        ("src/no.txt", false),
    ] {
        assert_eq!(
            engine.eval_cond(&condition, &make_action("filesystem", &json!({"path":path}))),
            expected,
            "{path}"
        );
    }
}

#[test]
fn network_heuristic_recognizes_independent_signals_and_whole_words() {
    for command in [
        "git pull",
        "git fetch origin",
        "git clone repo",
        "git push",
        "curl example",
        "WGET data",
        "ssh host",
        "env /bin/scp from to",
        "echo http://localhost",
        "echo HTTPS://localhost",
        "echo github.com",
        "nc",
    ] {
        assert!(cmd_is_network_op(command), "{command}");
    }
    for command in ["git status", "echo ncurses", "echo curled", "rsyncing"] {
        assert!(!cmd_is_network_op(command), "{command}");
    }
}

#[test]
fn container_plan_requires_a_routable_tool_and_a_working_directory() {
    let input = empty_input();
    let mut action = facts_action(&input, sample_facts());
    assert!(container_plan_is_well_formed(&action));
    action.tool_name = "filesystem";
    assert!(!container_plan_is_well_formed(&action));
    action.tool_name = "shell";
    action.command_facts.as_mut().unwrap().working_directory = None;
    assert!(!container_plan_is_well_formed(&action));
}

#[cfg(unix)]
#[test]
fn ordinary_files_cannot_be_used_as_missing_directories() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("file");
    std::fs::write(&file, "fixture").unwrap();
    assert!(resolve_security_path(&file.join("child")).is_none());
}

#[cfg(unix)]
#[test]
fn parent_steps_recheck_existing_links_and_reject_unresolvable_links() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("target")).unwrap();
    symlink("target", root.join("alias")).unwrap();
    symlink("gone", root.join("dangling")).unwrap();
    assert_eq!(
        resolve_security_path(&root.join("new/../alias/file")),
        Some(root.join("target/file"))
    );
    assert_eq!(resolve_security_path(&root.join("dangling/file")), None);
}

#[tokio::test]
async fn cancelled_rate_limiter_does_not_spend_an_available_request() {
    let limiter = RpmLimiter::new(1);
    let cancel = CancellationToken::new();
    cancel.cancel();
    let request = limiter.acquire("model", &cancel);
    tokio::pin!(request);
    assert!(matches!(
        futures::poll!(&mut request),
        std::task::Poll::Ready(Err(PolicyError::Cancelled))
    ));
    assert!(limiter.check("model").is_ok());
}
