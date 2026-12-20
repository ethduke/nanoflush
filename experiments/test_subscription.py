import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import subscription_nanocode as launcher


class SubscriptionTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.login = Path(tmp.name) / "auth.json"
        self.login.write_text(json.dumps({"auth_mode": "chatgpt", "tokens": {"access_token": "fixture"}}))
        env = patch.dict(os.environ, NANOCODE_HOME=tmp.name, OPENAI_API_KEY="fixture",
                         NANOCODE_GATEWAY="openrouter", OPENROUTER_API_KEY="fixture")
        env.start()
        self.addCleanup(env.stop)
        self.args = ["launcher", "exec", "--json", "--no-subagents", "-C", tmp.name,
                     "--model", "gpt-6-luna", "--thinking", "medium", "--no-codesign"]

    def invoke(self, args):
        with patch("sys.argv", args), patch.object(Path, "is_file", return_value=True), \
                patch("os.execve") as launch:
            launcher.main()
            return launch.call_args.args

    def test_environment_and_route(self):
        _, args, env = self.invoke(self.args)
        self.assertEqual(args[-4:], ["--harness", "codex", "--tier", "standard"])
        self.assertIn("--no-tempo-tools", args)
        self.assertNotIn("--json", args)
        self.assertEqual(env["NANOFLUSH_JSON_EVENTS"], "1")
        for k in ("OPENAI_API_KEY", "NANOCODE_GATEWAY", "OPENROUTER_API_KEY"):
            self.assertNotIn(k, env)

    def test_reject_overrides(self):
        for extra in (["--gateway", "openrouter"], ["--model", "tempo/anything"],
                      ["--tier", "fast"], ["--home", "/tmp"]):
            with self.assertRaises(SystemExit):
                self.invoke(self.args + extra)

    def test_reject_missing_or_api_login(self):
        self.login.unlink()
        with self.assertRaises(SystemExit):
            self.invoke(self.args)
        self.login.write_text(json.dumps({"auth_mode": "apikey", "OPENAI_API_KEY": "fixture"}))
        with self.assertRaises(SystemExit):
            self.invoke(self.args)


if __name__ == "__main__":
    unittest.main()
