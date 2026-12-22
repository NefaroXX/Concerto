#!/usr/bin/env python3
"""Compare real headless workflows on identical offline Rust projects (Linux).

The local HTTP fixture scripts provider decisions and meters synthetic tokens.
The CLI, tool policy, file edits, spawned workers and Cargo tests are real.
No user project, credentials or external model service are needed.
"""

import argparse
import json
import math
import os
import shutil
import sqlite3
import subprocess
import tempfile
import threading
import time
from contextlib import closing
from dataclasses import dataclass
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PROMPT = "Fix increment to add one, preserve unrelated code and test it."
SOURCE = "pub fn increment(n: i32) -> i32 { n }\n// keep this\n"
TARGET = SOURCE.replace("{ n }", "{ n + 1 }")
FIXED = TARGET.replace("n + 1", "n.saturating_add(1)")


@dataclass(frozen=True)
class Repair:
    prompt: str = PROMPT
    before: str = "{ n }"
    after: str = "{ n + 1 }"
    test_path: str = "tests/behavior.rs"
    test_marker: str = "fn increments()"
    topic: str = "increment"
    note: str = "check negative inputs too"


class Script:
    def __init__(self, repair, scheduled, reject_review, task=Repair()):
        self.task = task
        self.reject_review = reject_review
        self.scheduled = scheduled
        self.requests = []
        self.request_bytes = 0
        self.tool_bytes = 0
        self.contract_errors = []
        self.steps = [
            ("filesystem", {"path": "src/lib.rs", "operation": "read"}),
            (
                "filesystem",
                {
                    "path": "src/lib.rs",
                    "operation": "write",
                    "old_string": task.before,
                    "new_string": task.after,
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
                        "new_string": task.after,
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
        self.inspected_tests = False
        self.resume_fault = None
        self.resumed_id = None

    @classmethod
    def continuation(cls, fault):
        script = cls(False, False, False)
        script.resume_fault = fault
        script.sent = True
        if fault == "tests":
            script.steps[1][1].update(
                old_string="{ n + 1 }", new_string="{ n.saturating_add(1) }"
            )
        else:
            # A rejected review gets a new inspection without replaying the write.
            script.steps.pop()
        return script

    def delegation(self, request):
        if self.resume_fault:
            # Use only the task advertised to the model. The database serves
            # as an independent oracle after the second process exits.
            system = request["messages"][0]["content"]
            packet = system.partition("<specialist_continuations>")[2].lstrip()
            if not packet:
                return None
            held = json.loads(packet.splitlines()[0])["tasks"][0]
            self.resumed_id = held["task_id"]
            return "call_specialist", {
                key: held[key] for key in ("agent_id", "task", "task_id")
            }

        item = {
            "agent_id": "coder",
            "task": self.task.prompt,
            "expected_artifacts": ["src/lib.rs"],
        }
        if self.scheduled:
            return "declare_obligations", {"obligations": [item], "schedule": True}
        return "call_specialist", item

    def respond(self, request):
        history = json.dumps(request["messages"])
        self.child |= "Work only on this assignment." in history
        self.rejected |= any(
            message.get("role") == "tool"
            and "old_string was not found" in str(message.get("content"))
            for message in request["messages"]
        )
        tools = request.get("tools", [])
        encoded = json.dumps(tools, ensure_ascii=False, separators=(",", ":"))
        self.tool_bytes += len(encoded.encode())
        names = {tool["function"]["name"] for tool in tools}
        role = "writer"
        action = None
        if "call_specialist" in names:
            role = "coordinator"
            if not self.requests and not self.resume_fault:
                action = (
                    "filesystem",
                    {"operation": "read", "path": self.task.test_path},
                )
            elif not self.delegated:
                self.inspected_tests = any(
                    msg.get("role") == "tool"
                    and self.task.test_marker in str(msg.get("content"))
                    for msg in request["messages"]
                )
                self.delegated = True
                action = self.delegation(request)
        elif "submit_review_report" in names:
            role = "reviewer"
            allowed = {
                "filesystem", "send_agent_message", "read_agent_inbox", "submit_review_report"
            }
            if names - allowed:
                self.contract_errors.append(f"unexpected reviewer tools {sorted(names - allowed)}")
            for tool in tools:
                function = tool["function"]
                if function["name"] == "filesystem":
                    properties = function["parameters"]["properties"]
                    if {"content", "content_b64", "destination", "old_string"} & properties.keys():
                        self.contract_errors.append("reviewer received writable filesystem schema")
            self.received |= self.task.note in history and "peer_inbox" in history
            if not self.requested_read:
                self.requested_read = True
                action = ("filesystem", {"path": "src/lib.rs", "operation": "read"})
            else:
                expected = (
                    "n.saturating_add(1)" if self.resume_fault == "tests" else self.task.after
                )
                self.reviewed = any(
                    msg.get("role") == "tool" and expected in str(msg.get("content"))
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
                    "topic": self.task.topic,
                    "position": "note",
                    "body": self.task.note,
                },
            )
        self.requests.append([role, action[0] if action else "answer"])
        message = {"role": "assistant", "content": "Finished the assigned work."}
        if action:
            name, args = action
            if name not in names:
                self.contract_errors.append(f"{role} called unadvertised tool {name}")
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


class CommandRepair(Script):
    """Retry only after the provider actually receives actionable feedback."""

    def __init__(self):
        super().__init__(False, False, False)
        self.steps.append(("shell", {"command": "cargo test --offline"}))
        self.retried = False
        self.tested = False
        self.passed = False

    def respond(self, request):
        latest = request["messages"][-1]
        if latest.get("role") == "tool" and not self.steps:
            result = json.loads(latest["content"])
            corrected = {"command": "cargo", "args": ["test", "--offline"]}
            example = json.dumps(corrected, separators=(",", ":"))
            if not self.retried and example in result.get("message", ""):
                self.steps.append(("shell", corrected))
                self.retried = True
            elif self.tested:
                # Inspect the tool result itself. A later automatic sweep can
                # pass even if the explicitly requested verifier timed out.
                records = result.get("data", {}).get("records", [])
                self.passed = any(
                    record.get("verifier") == "concerto-eval-harness"
                    and record.get("passed") is True
                    for record in records
                )
            elif self.retried:
                data = result.get("data", {})
                self.tested = (
                    data.get("exit_code") == 0
                    and data.get("complete") is True
                    and "test increments ... ok" in data.get("stdout", "")
                )
                if self.tested:
                    self.steps.append(
                        (
                            "verify_run",
                            {"verifier": "project-tests", "timeout_ms": 15000},
                        )
                    )
        return super().respond(request)


class Endpoint(BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.script.request_bytes += len(body)
        request = json.loads(body)
        content_type, data = self.server.script.respond(request)
        body = data.encode()
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def workspace(root, port, mode, *, synthetic=True):
    project = root / "project"
    for path in (
        "config/concerto",
        "data/concerto",
        "project/src",
        "project/tests",
        "scratch",
    ):
        (root / path).mkdir(parents=True)
    if synthetic:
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
[shell_security]
environment_allowlist = ["PATH", "LANG", "TMPDIR", "CARGO_NET_OFFLINE", "CARGO_TARGET_DIR", "CARGO_BUILD_JOBS", "RUST_TEST_THREADS"]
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


def invoke(binary, project, env, mode, server, session=None):
    cmd = [str(binary), "run", "--json", "--approvals", "auto", "--timeout", "60"]
    if session:
        # A new client with its default single-agent setting must restore
        # the team graph when explicitly continuing the saved session.
        cmd.extend(["--resume", session, "Continue"])
    else:
        cmd.append("--new")
        if mode != "solo":
            cmd.append("--multi-agent")
        cmd.append(server.script.task.prompt)
    thread = threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True)
    thread.start()
    try:
        start = time.monotonic()
        proc = subprocess.run(
            cmd, check=False, cwd=project, env=env, capture_output=True, timeout=80
        )
        elapsed = round((time.monotonic() - start) * 1000)
    finally:
        server.shutdown()
        thread.join()
    if server.script.contract_errors:
        raise RuntimeError(f"{mode} provider contract failed: {server.script.contract_errors}")
    if not proc.stdout:
        raise RuntimeError(
            f"{mode} CLI failed with exit {proc.returncode} and no report"
        )
    return proc.returncode, json.loads(proc.stdout), elapsed


def project_tests(project, env):
    return subprocess.run(
        ["cargo", "test", "--offline", "--quiet"],
        check=False,
        cwd=project,
        env=env,
        capture_output=True,
        timeout=60,
    ).returncode


def checkpoint(db, session):
    row = db.execute(
        "SELECT state_json FROM orchestration_checkpoints WHERE session_id=?",
        (session,),
    ).fetchone()
    return json.loads(row[0]) if row else None


def accounting_matches(db, session, requests, cost):
    for table in ("provider_metrics", "spend_records"):
        actual = db.execute(
            f"SELECT SUM(tokens_in),SUM(tokens_out),SUM(cost_usd) FROM {table} WHERE session_id=?",
            (session,),
        ).fetchone()
        if actual[:2] != (requests * 10, requests * 3) or not math.isclose(
            actual[2], cost
        ):
            return False
    return True


def held_writers(saved):
    return [
        node["id"]
        for node in saved["subtasks"]
        if node["role"] == "coder" and node["status"] == "NeedsRevision"
    ]


def still_held(uri, session, previous, requests, cost):
    """A second rejected review must preserve cumulative work without rebilling it."""
    with closing(sqlite3.connect(uri, uri=True)) as db:
        saved = checkpoint(db, session)
        if not saved or not accounting_matches(db, session, requests, cost):
            return False
    return (
        saved["run_id"] == previous["run_id"]
        and saved["sequence_num"] > previous["sequence_num"]
        and held_writers(saved) == held_writers(previous)
        and sum(row["tokens_in"] for row in saved["provider_metrics"]) == requests * 10
        and sum(row["tokens_out"] for row in saved["provider_metrics"]) == requests * 3
    )


def recover(binary, project, env, mode, server, first, fault):
    session = first["session_id"]
    path = project.parent / "data/concerto/sessions.db"
    uri = path.as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        saved = checkpoint(db, session)
    if not saved:
        return {"recovered": False, "diagnostic": "Blocked run lost its checkpoint"}
    held = held_writers(saved)
    original_requests = len(server.script.requests)
    cost = first["cost_usd"]
    if fault == "review":
        server.script = Script.continuation(fault)
        server.script.reject_review = True
        _, paused, _ = invoke(binary, project, env, mode, server, session)
        original_requests += len(server.script.requests)
        cost += paused["cost_usd"]
        if not (
            paused["status"] == "blocked"
            and server.script.reviewed
            and held == [server.script.resumed_id]
            and still_held(uri, session, saved, original_requests, cost)
        ):
            return {
                "recovered": False,
                "diagnostic": "Second rejection lost progress or duplicated usage",
            }
    server.script = Script.continuation(fault)
    code, data, _ = invoke(binary, project, env, mode, server, session)
    script = server.script
    attempts = len(script.requests)
    with closing(sqlite3.connect(uri, uri=True)) as db:
        cleared = checkpoint(db, session) is None
        accounted = accounting_matches(
            db,
            session,
            original_requests + attempts,
            cost + data["cost_usd"],
        )
    expected = FIXED if fault == "tests" else TARGET
    checks = [(row["verifier"], row["outcome"]) for row in data["verification"] or []]
    recovered = (
        code == 0
        and data["status"] == "done"
        and data["session_id"] == session
        and held == [script.resumed_id]
        and script.reviewed
        and not script.rejected
        and script.child == (mode == "supervised")
        and data["files_modified"] == ["src/lib.rs"]
        and data["tokens_in"] == attempts * 10
        and data["tokens_out"] == attempts * 3
        and data["recording"]["status"] == "complete"
        and ("concerto-eval-harness", "passed") in checks
        and (project / "src/lib.rs").read_text() == expected
        and project_tests(project, env) == 0
        and cleared
        and accounted
    )
    return {
        "recovered": recovered,
        "checkpoint_cleared": cleared,
        "accounting_matches": accounted,
        "resumed_requests": attempts,
        "diagnostic": None if recovered else data["final_message"][:1600],
    }


def run(binary, mode, repair, *, fault=None, command_repair=False, heck=False):
    scratch = ROOT / "target/collaboration"
    scratch.mkdir(parents=True, exist_ok=True)
    with (
        tempfile.TemporaryDirectory(dir=scratch) as directory,
        ThreadingHTTPServer(("127.0.0.1", 0), Endpoint) as server,
    ):
        task = Repair()
        if heck:
            import heck_fixture

            task = Repair(
                prompt=heck_fixture.PROMPT,
                before=heck_fixture.REGRESSION,
                after=heck_fixture.ORIGINAL,
                test_path="src/snake.rs",
                test_marker="XΣXΣ",
                topic="Unicode",
                note="check word boundaries with non-ASCII letters too",
            )
        server.script = (
            CommandRepair()
            if command_repair
            else Script(repair, mode == "scheduled", fault == "review", task)
        )
        root = Path(directory)
        project = workspace(root, server.server_port, mode, synthetic=not heck)
        if fault == "tests":
            (project / "tests/failing.rs").write_text(
                "#[test] fn at_limit() { assert_eq!(paired::increment(i32::MAX), i32::MAX); }\n"
            )
        env = {
            "HOME": str(root),
            "XDG_CONFIG_HOME": str(root / "config"),
            "XDG_DATA_HOME": str(root / "data"),
            "TMPDIR": str(root / "scratch"),
            "OPENAI_API_KEY": "offline-fixture",
            "CARGO_NET_OFFLINE": "true",
            "CARGO_BUILD_JOBS": "2",
            "RUST_TEST_THREADS": "2",
            "PATH": os.environ["PATH"],
            "CARGO_TARGET_DIR": str(root / "build"),
            "RUSTUP_HOME": os.getenv("RUSTUP_HOME", str(Path.home() / ".rustup")),
        }
        if shutil.which("rustup"):
            cargo = subprocess.check_output(
                ["rustup", "which", "cargo"], text=True
            ).strip()
            env["PATH"] = str(Path(cargo).parent) + os.pathsep + env["PATH"]
        target = heck_fixture.prepare(project, env) if heck else TARGET
        subprocess.run(
            ["cargo", "generate-lockfile", "--offline"],
            cwd=project,
            env=env,
            check=True,
            timeout=15,
            capture_output=True,
        )
        code, data, elapsed = invoke(binary, project, env, mode, server)
        oracle = project_tests(project, env)
        trace = server.script.requests
        exact = (project / "src/lib.rs").read_text() == target
        checks = [(c["verifier"], c["outcome"]) for c in data["verification"] or []]
        verified = (
            code == 0
            and oracle == 0
            and exact
            and ("concerto-eval-harness", "passed") in checks
            and data["recording"]["status"] == "complete"
            and data["tokens_in"] == len(trace) * 10
            and data["tokens_out"] == len(trace) * 3
        )
        if mode != "solo":
            verified &= server.script.inspected_tests
            verified &= data["files_modified"] == ["src/lib.rs"]
            verified &= server.script.received and server.script.reviewed
            dispatch = (
                "declare_obligations" if mode == "scheduled" else "call_specialist"
            )
            verified &= trace.count(["coordinator", dispatch]) == 1
            verified &= trace.count(["reviewer", "submit_review_report"]) == 1
        case = "stale_edit" if repair else "clean_edit"
        additional = {}
        if heck:
            case = "heck_unicode"
            if exact:
                additional["clean_build"] = heck_fixture.grade(project, env)
        if command_repair:
            case = "command_repair"
            verified &= server.script.passed and trace.count(["writer", "shell"]) == 2
        verified &= server.script.rejected == repair
        verified &= server.script.child == (mode == "supervised")
        if fault:
            control = check_blocker(
                mode, fault, data, server.script, checks, exact, oracle
            )
            control["recovered"] = False
            if control["blocked_as_expected"]:
                control.update(recover(binary, project, env, mode, server, data, fault))
            return control
        return {
            "mode": mode,
            "child": server.script.child,
            "checks": checks,
            "peer_delivery": server.script.received,
            "rejection_seen": server.script.rejected,
            "review_read": server.script.reviewed,
            "case": case,
            **additional,
            "verified": verified,
            "elapsed_ms": elapsed,
            "requests": trace,
            "request_bytes": server.script.request_bytes,
            "tool_definition_bytes": server.script.tool_bytes,
            "status": data["status"],
            "oracle_passed": oracle == 0,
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
    parser.add_argument(
        "--include-heck",
        action="store_true",
        help="also exercise Unicode repair on the cached heck 0.5.0 release",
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
    results.append(run(binary, "solo", False, command_repair=True))
    if args.include_heck:
        results.extend(run(binary, mode, False, heck=True) for mode in ("solo", "team"))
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
    return int(
        not success
        or not all(
            item["blocked_as_expected"] and item["recovered"] for item in controls
        )
    )


if __name__ == "__main__":
    raise SystemExit(main())
