//! A successful compile must never mask a failing integration test. Run the
//! real offline Cargo toolchain, including the second process after resume.

use super::{project_check, tool_stream, Fixture};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

async fn cargo_run(fixture: &Fixture, target: &Path, args: &[&str], exit: i32) -> Value {
    // The fixture isolates HOME. Use the toolchain running this test even
    // when the ordinary Cargo launcher is a rustup proxy in the user's home.
    let toolchain = Path::new(env!("CARGO")).parent().unwrap();
    let path = std::env::var_os("PATH").unwrap();
    let paths = std::iter::once(toolchain.to_owned()).chain(std::env::split_paths(&path));
    let mut command = fixture.cli(&["run", "--json", "--approvals", "auto", "--timeout", "60"]);
    command
        .args(args)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", target)
        .env("PATH", std::env::join_paths(paths).unwrap());
    let result = tokio::time::timeout(Duration::from_secs(75), command.output())
        .await
        .expect("bounded Cargo fixture")
        .unwrap();
    assert_eq!(result.status.code(), Some(exit), "{result:?}");
    serde_json::from_slice(&result.stdout).unwrap()
}

fn action(id: &str, args: Value) -> Option<String> {
    Some(tool_stream("filesystem", args).replace("call_bluebird", id))
}

#[tokio::test]
async fn rust_repair_must_pass_the_integration_test_even_when_cargo_check_succeeds() {
    let read = json!({"operation":"read","path":"src/lib.rs"});
    let edit = |old: &str, new: &str| json!({"operation":"write","path":"src/lib.rs","old_string":old,"new_string":new});
    let mut fixture = Fixture::sequence(
        vec![
            action(
                "find",
                json!({"operation":"search","path":"src","query":"fn +increment",
                "regex":true,"glob":"*.rs"}),
            ),
            action("read_original", read.clone()),
            action("bad_edit", edit("{ value }", "{ value + 2 }")),
            None,
            action("read_again", read),
            action("fix", edit("value + 2", "value + 1")),
        ],
        false,
    )
    .await;
    // Keep nested build artifacts on disk and separate from the parent
    // workspace and any concurrent invocations.
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/harness-reliability");
    std::fs::create_dir_all(&root).unwrap();
    let target = tempfile::tempdir_in(root).unwrap();
    let file = fixture.project.join("src/lib.rs");
    std::fs::create_dir(fixture.project.join("src")).unwrap();
    std::fs::create_dir(fixture.project.join("tests")).unwrap();
    std::fs::write(
        fixture.project.join("Cargo.toml"),
        "[package]\nname='increment_fixture'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    std::fs::write(&file, "pub fn increment(value: i32) -> i32 { value }\n").unwrap();
    std::fs::write(
        fixture.project.join("tests/behavior.rs"),
        "#[test] fn adds_one() { assert_eq!(increment_fixture::increment(2), 3); }\n",
    )
    .unwrap();
    let failed =
        cargo_run(&fixture, target.path(), &["--new", "Implement increment and test it."], 4).await;
    assert_eq!(failed["status"], "blocked");
    assert_eq!(failed["tool_call_count"], 3);
    let compile = &failed["verification"][0];
    assert_eq!(compile["command"], "cargo check");
    assert_eq!(compile["outcome"], "passed");
    assert_eq!(project_check(&failed)["outcome"], "failed");
    assert_ne!(project_check(&failed)["exit_code"].as_i64().unwrap(), 0);
    let initial = std::fs::read_to_string(&file).unwrap();
    assert_eq!(initial, "pub fn increment(value: i32) -> i32 { value + 2 }\n");
    fixture.requests.try_recv().unwrap();
    let after_search = fixture.first_request();
    assert!(after_search["messages"].to_string().contains("pub fn increment"));

    let id = failed["session_id"].as_str().unwrap();
    std::fs::write(&file, format!("{initial}// local change\n")).unwrap();
    let fixed =
        cargo_run(&fixture, target.path(), &["--resume", id, "Fix the failing test."], 0).await;
    assert_eq!(fixed["session_id"], id);
    assert_eq!(fixed["tool_call_count"], 2);
    assert_eq!(fixed["files_modified"], json!(["src/lib.rs"]));
    assert_eq!(project_check(&fixed)["outcome"], "passed");
    assert!(fixture.first_request()["messages"].to_string().contains("failed"));
    assert_eq!(
        std::fs::read_to_string(file).unwrap(),
        "pub fn increment(value: i32) -> i32 { value + 1 }\n// local change\n"
    );
}
