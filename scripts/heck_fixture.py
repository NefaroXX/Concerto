"""Offline Unicode repair on the published heck crate. Never edit the Cargo cache."""

import argparse
import hashlib
import io
import os
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path

SCRATCH = Path(__file__).resolve().parents[1] / "target/collaboration"
PACKAGE = "heck-0.5.0"
# Pin the exact tested release independently of future Cargo.lock updates.
SHA256 = "2304e00983f87ffb38b55b444b5e3b60a884b5d30c0fca7d82fe33449bbe55ea"
PROMPT = (
    "Fix the loss of non-ASCII letters during case conversion in src/lib.rs. "
    "Preserve word boundaries, the public API and all existing tests. Run Cargo tests offline."
)
ORIGINAL = "!c.is_alphanumeric()"
REGRESSION = "!c.is_ascii_alphanumeric()"
EXTRA_TEST = """
use heck::{ToKebabCase, ToSnakeCase, ToUpperCamelCase};
#[test]
fn mixed_scripts_and_acronyms() {
    assert_eq!("CrèmeBrûlée".to_snake_case(), "crème_brûlée");
    assert_eq!("東京_HTTPServer".to_kebab_case(), "東京-http-server");
    assert_eq!("тест_данных".to_upper_camel_case(), "ТестДанных");
}
"""


def release_files():
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    for path in sorted((home / "registry/cache").glob(f"*/{PACKAGE}.crate")):
        data = path.read_bytes()
        if hashlib.sha256(data).hexdigest() != SHA256:
            continue
        with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
            files = {}
            for item in archive:
                if not item.isfile():
                    continue
                relative = Path(item.name).relative_to(PACKAGE)
                if ".." in relative.parts:
                    raise ValueError("invalid package path")
                files[relative] = archive.extractfile(item).read()
        files[Path("Cargo.toml")] += b"\n[workspace]\n"
        return files
    raise RuntimeError(f"Missing checksum-verified {PACKAGE} in Cargo cache. Build Concerto first.")


def materialize(root, files):
    for relative, contents in files.items():
        path = root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("xb") as stream:
            stream.write(contents)


def prepare(project, env):
    """Require a green release, then an actual failing upstream unit test."""
    files = release_files()
    materialize(project, files)
    source = project / "src/lib.rs"
    original = source.read_text()
    if original.count(ORIGINAL) != 1:
        raise RuntimeError("unexpected word boundary implementation")
    command = ["cargo", "test", "--offline", "--lib", "snake::tests::test9", "--", "--exact"]
    options = dict(cwd=project, env=env, timeout=60, capture_output=True)
    green = subprocess.run(command, check=True, **options)
    if b"1 passed" not in green.stdout:
        raise RuntimeError("upstream Unicode test missing")
    source.write_text(original.replace(ORIGINAL, REGRESSION))
    red = subprocess.run(command, check=False, **options)
    if red.returncode != 101 or b"snake::tests::test9 ... FAILED" not in red.stdout:
        raise RuntimeError("seeded Unicode regression did not fail the upstream test")
    return original


def grade(project, env):
    """Run a new build with pristine tests and additional cases withheld from the agent."""
    files = release_files()
    source = Path("src/lib.rs")
    for path, contents in files.items():
        if path != source and (project / path).read_bytes() != contents:
            raise RuntimeError(f"unexpected edit to {path}")
    files[source] = (project / source).read_bytes()
    files[Path("tests/additional.rs")] = EXTRA_TEST.encode()
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        clean = Path(directory)
        materialize(clean, files)
        result = subprocess.run(
            ["cargo", "test", "--offline", "--quiet"],
            cwd=clean,
            env=dict(env, CARGO_TARGET_DIR=str(clean / "target")),
            capture_output=True,
            timeout=60,
            check=False,
        )
    if result.returncode:
        raise RuntimeError((result.stdout + result.stderr).decode(errors="replace")[-1800:])
    return [line for line in result.stdout.decode().splitlines() if "test result:" in line]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="operation", required=True)
    commands.add_parser("prepare", help="create a fresh broken copy and print the task")
    grader = commands.add_parser("grade", help="build and test a reviewed candidate offline")
    grader.add_argument("project", type=Path)
    args = parser.parse_args()
    SCRATCH.mkdir(parents=True, exist_ok=True)
    # Keep model credentials, caller-provided wrappers and user Cargo settings
    # out of the test process. This still executes Rust code on the local host.
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        path = os.environ["PATH"]
        if shutil.which("rustup"):
            cargo = subprocess.check_output(["rustup", "which", "cargo"], text=True).strip()
            path = str(Path(cargo).parent) + os.pathsep + path
        env = {
            "PATH": path,
            "HOME": directory,
            "TMPDIR": directory,
            "CARGO_TARGET_DIR": str(Path(directory) / "build"),
            "CARGO_BUILD_JOBS": "2",
            "RUST_TEST_THREADS": "2",
            "CARGO_NET_OFFLINE": "true",
        }
        if args.operation == "prepare":
            project = Path(tempfile.mkdtemp(prefix="heck-", dir=SCRATCH))
            prepare(project, env)
            print(project)
            print(PROMPT)
        else:
            for line in grade(args.project, env):
                print(line)


if __name__ == "__main__":
    main()
