#!/usr/bin/env python3
"""Compare real headless workflows on identical offline Rust projects (Linux).

The local HTTP fixture scripts provider decisions and meters synthetic tokens.
The CLI, tool policy, file edits, spawned workers and Cargo tests are real.
No user project, credentials or external model service are needed.
"""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROMPT = "Fix increment to add one, preserve unrelated code and test it."
SOURCE = "pub fn increment(n: i32) -> i32 { n }\n// keep this\n"
TARGET = SOURCE.replace("{ n }", "{ n + 1 }")


class Script:
    def __init__(self, repair, scheduled, reject_review):
        self.reject_review = reject_review
        self.scheduled = scheduled
        self.requests = []
        self.steps = [
            ("filesystem", {"path": "src/lib.rs", "operation": "read"}),
            (
                "filesystem",
                {
                    "path": "src/lib.rs",
                    "operation": "write",
                    "old_string": "{ n }",
                    "new_string": "{ n + 1 }",
                },
            ),
        ]
        if repair:
            self.steps.insert(1, self.steps[0])
            self.steps.insert(
                1,
                (
                    "filesystem",
                    {
                        "path": "src/lib.rs",
                        "operation": "write",
                        "old_string": "{ old }",
                        "new_string": "{ n + 1 }",
                    },
                ),
            )
        self.delegated = False
        self.child = False
        self.sent = False
        self.received = False
        self.rejected = False
        self.reviewed = False
        self.requested_read = False

    def respond(self, request):
        history = json.dumps(request["messages"])
        self.child |= "Work only on this assignment." in history
        self.rejected |= any(
            message.get("role") == "tool"
            and "old_string was not found" in str(message.get("content"))
            for message in request["messages"]
        )
        names = {tool["function"]["name"] for tool in request.get("tools", [])}
        role = "writer"
        action = None
        if "call_specialist" in names:
            role = "coordinator"
            if not self.delegated:
                self.delegated = True
                item = {
                    "agent_id": "coder",
                    "task": PROMPT,
                    "expected_artifacts": ["src/lib.rs"],
                }
                if self.scheduled:
                    action = (
                        "declare_obligations",
                        {"obligations": [item], "schedule": True},
                    )
                else:
                    action = ("call_specialist", item)
        elif "submit_review_report" in names:
            role = "reviewer"
            self.received |= (
                "check negative inputs too" in history and "peer_inbox" in history
            )
            if not self.requested_read:
                self.requested_read = True
                action = ("filesystem", {"path": "src/lib.rs", "operation": "read"})
            else:
                self.reviewed = any(
                    msg.get("role") == "tool" and "n + 1" in str(msg.get("content"))
                    for msg in request["messages"]
                )
                action = (
                    "submit_review_report",
                    {
                        "verdict": "Fail" if self.reject_review else "Pass",
                        "issues": [],
                        "suggestions": [],
                    },
                )
        elif self.steps:
            action = self.steps.pop(0)
        elif self.delegated and not self.sent and "send_agent_message" in names:
            self.sent = True
            action = (
                "send_agent_message",
                {
                    "recipient": "reviewer",
                    "topic": "increment",
                    "position": "note",
                    "body": "check negative inputs too",
                },
            )
        self.requests.append([role, action[0] if action else "answer"])
        message = {"role": "assistant", "content": "Finished the assigned work."}
        if action:
            name, args = action
            call = {
                "index": 0,
                "id": f"call_{len(self.requests)}",
                "type": "function",
                "function": {"name": name, "arguments": json.dumps(args)},
            }
            message = {"role": "assistant", "content": "", "tool_calls": [call]}
        finish = "tool_calls" if action else "stop"
        usage = {"prompt_tokens": 10, "completion_tokens": 3, "total_tokens": 13}
        if request.get("stream"):
            chunks = [
                {"choices": [{"index": 0, "delta": message, "finish_reason": None}]},
                {
                    "choices": [{"index": 0, "delta": {}, "finish_reason": finish}],
                    "usage": usage,
                },
            ]
            return "text/event-stream", "".join(
                f"data: {json.dumps(c)}\n\n" for c in chunks
            ) + "data: [DONE]\n\n"
        return "application/json", json.dumps(
            {
                "id": "local",
                "object": "chat.completion",
                "choices": [{"index": 0, "message": message, "finish_reason": finish}],
                "usage": usage,
            }
        )


class Endpoint(BaseHTTPRequestHandler):
    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        content_type, data = self.server.script.respond(request)
        body = data.encode()
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def workspace(root, port, mode):
    project = root / "project"
    for path in (
        "config/concerto",
        "data/concerto",
        "project/src",
        "project/tests",
        "scratch",
    ):
        (root / path).mkdir(parents=True)
    (project / "Cargo.toml").write_text(
        "[package]\nname='paired'\nversion='0.1.0'\nedition='2021'\n[workspace]\n"
    )
    (project / "src/lib.rs").write_text(SOURCE)
    (project / "tests/behavior.rs").write_text(
        "#[test] fn increments() { for n in [-2, 0, 9] { assert_eq!(paired::increment(n), n+1); } }\n"
    )
    config = f"""schema_version = 8
[model_settings]
global_default_model = "gpt-4o"
[[model_settings.providers]]
id = "local"
name = "Offline"
provider = "openai"
model = "gpt-4o"
api_base = "http://127.0.0.1:{port}/v1"
keyring_key = "concerto-offline-benchmark/api_key"
timeout_seconds = 10
[memory]
enabled = false
[project_context]
enabled = false
[retry]
max_attempts = 1
[agent]
strict_verification_gate = true
[multi_agent]
supervisor_enabled = {str(mode == "supervised").lower()}
"""
    (root / "config/concerto/config.toml").write_text(config)
    return project


def run(binary, mode, repair, *, fault=None):
    scratch = ROOT / "target/collaboration"
    scratch.mkdir(parents=True, exist_ok=True)
    with (
        tempfile.TemporaryDirectory(dir=scratch) as directory,
        ThreadingHTTPServer(("127.0.0.1", 0), Endpoint) as server,
    ):
        server.script = Script(repair, mode == "scheduled", fault == "review")
        root = Path(directory)
        project = workspace(root, server.server_port, mode)
        if fault == "tests":
            (project / "tests/failing.rs").write_text(
                '#[test] fn failing_control() { panic!("deliberate failure"); }\n'
            )
        env = {
            "HOME": str(root),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_DATA_HOME": str(root / "data"),
            "TMPDIR": str(root / "scratch"),
            "OPENAI_API_KEY": "offline-fixture",
            "CARGO_NET_OFFLINE": "true",
            "PATH": os.environ["PATH"],
            "CARGO_TARGET_DIR": str(root / "build"),
            "RUSTUP_HOME": os.getenv("RUSTUP_HOME", str(Path.home() / ".rustup")),
        }
        if shutil.which("rustup"):
            cargo = subprocess.check_output(
                ["rustup", "which", "cargo"], text=True
            ).strip()
            env["PATH"] = str(Path(cargo).parent) + os.pathsep + env["PATH"]
        subprocess.run(
            ["cargo", "generate-lockfile", "--offline"],
            cwd=project,
            env=env,
            check=True,
            timeout=15,
            capture_output=True,
        )
        cmd = [
            str(binary),
            "run",
            "--new",
            "--json",
            "--approvals",
            "auto",
            "--timeout",
            "60",
        ]
        if mode != "solo":
            cmd.append("--multi-agent")
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            start = time.monotonic()
            proc = subprocess.run(
                cmd + [PROMPT],
                check=False,
                cwd=project,
                env=env,
                capture_output=True,
                timeout=80,
            )
            elapsed = round((time.monotonic() - start) * 1000)
        finally:
            server.shutdown()
            thread.join()
        if not proc.stdout:
            raise RuntimeError(
                f"{mode} CLI failed with exit {proc.returncode} and no report"
            )
        data = json.loads(proc.stdout)
        oracle = subprocess.run(
            ["cargo", "test", "--offline", "--quiet"],
            check=False,
            cwd=project,
            env=env,
            capture_output=True,
            timeout=60,
        )
        trace = server.script.requests
        exact = (project / "src/lib.rs").read_text() == TARGET
        checks = [(c["verifier"], c["outcome"]) for c in data["verification"] or []]
        verified = (
            proc.returncode == 0
            and oracle.returncode == 0
            and exact
            and ("concerto-eval-harness", "passed") in checks
            and data["recording"]["status"] == "complete"
            and data["tokens_in"] == len(trace) * 10
            and data["tokens_out"] == len(trace) * 3
        )
        if mode != "solo":
            verified &= server.script.received and server.script.reviewed
            dispatch = (
                "declare_obligations" if mode == "scheduled" else "call_specialist"
            )
            verified &= trace.count(["coordinator", dispatch]) == 1
            verified &= trace.count(["reviewer", "submit_review_report"]) == 1
        verified &= server.script.rejected == repair
        verified &= server.script.child == (mode == "supervised")
        if fault:
            return check_blocker(
                mode, fault, data, server.script, checks, exact, oracle.returncode
            )
        return {
            "mode": mode,
            "child": server.script.child,
            "checks": checks,
            "peer_delivery": server.script.received,
            "rejection_seen": server.script.rejected,
            "review_read": server.script.reviewed,
            "case": "stale_edit" if repair else "clean_edit",
            "verified": verified,
            "elapsed_ms": elapsed,
            "requests": trace,
            "status": data["status"],
            "oracle_passed": oracle.returncode == 0,
            "exact_edit": exact,
            "tools": data["tool_call_count"],
            "tokens": data["tokens_in"] + data["tokens_out"],
            "estimated_usd": data["cost_usd"],
            "diagnostic": None if verified else data["final_message"][:2300],
        }


def check_blocker(mode, fault, data, script, checks, exact, oracle_exit):
    """A good edit must stay resumable when a separate check rejects it."""
    reason = data["final_message"]
    blocked = (
        data["status"] == "blocked"
        and exact
        and script.child == (mode == "supervised")
        and data["recording"]["status"] == "complete"
        and data["tokens_in"] == len(script.requests) * 10
        and data["tokens_out"] == len(script.requests) * 3
    )
    if fault == "review":
        blocked &= (
            oracle_exit == 0
            and script.reviewed
            and "Independent check by reviewer did not pass" in reason
            and ("concerto-eval-harness", "passed") in checks
        )
    elif mode == "supervised":
        # The writer stops before independent review. Its failure must reach
        # the parent without promoting a child result to trusted evidence.
        blocked &= (
            oracle_exit == 101
            and "runtime verification checks remain failed or incomplete" in reason
            and ("concerto-eval-harness", "passed") not in checks
        )
    else:
        blocked &= oracle_exit == 101 and ("concerto-eval-harness", "failed") in checks
    return {
        "mode": mode,
        "fault": fault,
        "status": data["status"],
        "blocked_as_expected": blocked,
        "diagnostic": None if blocked else reason[:2300],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "binary",
        type=Path,
        help="path to concerto-cli next to orchestrator-agent-process",
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    if not binary.with_name("orchestrator-agent-process").is_file() or not shutil.which(
        "cargo"
    ):
        parser.error(
            "build orchestrator-agent-process next to the CLI and make Cargo available"
        )
    results = [
        run(binary, mode, repair)
        for repair in (False, True)
        for mode in ("solo", "team", "scheduled", "supervised")
    ]
    controls = [
        run(binary, mode, False, fault=fault)
        for fault in ("review", "tests")
        for mode in ("team", "scheduled", "supervised")
    ]
    print(
        json.dumps(
            {"scripted_provider": True, "results": results, "controls": controls},
            indent=2,
        )
    )
    success = all(item["verified"] for item in results)
    return int(not success or not all(item["blocked_as_expected"] for item in controls))


if __name__ == "__main__":
    raise SystemExit(main())
