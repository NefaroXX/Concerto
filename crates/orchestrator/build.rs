// Orchestrator tests and benchmarks embed the session schema directly.
fn main() {
    println!("cargo::rerun-if-changed=../sessions/migrations");
}
