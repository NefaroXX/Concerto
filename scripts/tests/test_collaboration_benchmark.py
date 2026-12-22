"""The provider fixture must only rely on the tools an actual model sees."""

import runpy
import unittest
from pathlib import Path

SCRIPT = runpy.run_path(str(Path(__file__).parents[1] / "collaboration-benchmark.py"))


def tool(name, **properties):
    return {"function": {"name": name, "parameters": {"properties": properties}}}


def review(*tools):
    script = SCRIPT["Script"](False, False, False)
    script.respond({"messages": [], "tools": [tool("submit_review_report"), *tools]})
    return script.contract_errors


class ReviewerContractTests(unittest.TestCase):
    def test_missing_filesystem_cannot_pass_by_guessing_tool_name(self):
        self.assertEqual(review(), ["reviewer called unadvertised tool filesystem"])

    def test_reviewer_must_not_receive_writer_tools(self):
        self.assertTrue(review(tool("filesystem", content={})))
        self.assertTrue(review(tool("filesystem"), tool("write")))
        self.assertTrue(review(tool("filesystem"), tool("shell")))

    def test_reviewer_can_read_and_message_peers(self):
        self.assertEqual(
            review(tool("filesystem", operation={}, path={}), tool("read_agent_inbox")),
            [],
        )
