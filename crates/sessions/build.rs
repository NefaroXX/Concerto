// SQLx embeds migrations at compile time. Track the directory so newly
// added files invalidate an existing build even when no Rust file changes.
fn main() {
    println!("cargo::rerun-if-changed=migrations");
}
