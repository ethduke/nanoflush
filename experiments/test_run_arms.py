"""No network, credentials, model calls or built binaries required."""
import argparse
from dataclasses import replace
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import run_arms as runner


class PilotTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        cfg = runner.load_config(Path(__file__).with_name("arms.vliw.toml"))
        self.cfg = replace(cfg, out=Path(temp.name), workspace=Path(temp.name))
        self.runs = runner.all_runs(self.cfg)

    def test_pilot_design(self):
        self.assertEqual(len(self.runs), 18)
        self.assertEqual(sum(r.tier.budget_usd for r in self.runs), 36)
        self.assertEqual(len({r.arm for r in self.runs[:9:3]}), 3)
        for run in self.runs:
            cmd = runner.run_command(self.cfg, run, Path("runner"), Path("ws"))
            self.assertIn("--code-mode", cmd)
            self.assertIn("--no-tempo-tools", cmd)
            self.assertNotIn("{kit}", " ".join(cmd))
        self.assertEqual(self.cfg.arms[1].flags, self.cfg.arms[2].flags)

    def test_isolated_critic_config_and_patch_drift(self):
        cfg = runner.load_config(Path(__file__).with_name("arms.critic.toml"))
        self.assertEqual(len(runner.all_runs(cfg)), 12)
        strict, advisory = cfg.arms
        self.assertEqual(strict.flags, advisory.flags)
        self.assertEqual(strict.commit, advisory.commit)
        self.assertNotEqual(strict.patch_id(), advisory.patch_id())
        for arm in (strict, advisory):
            self.assertIn("Base your recommendation on the supplied evidence.", arm.patch.read_text())
        patch_file = self.cfg.out / "fixture.patch"
        patch_file.write_text("revision A")
        arm = replace(advisory, patch=patch_file)
        marker = self.cfg.out / "build" / arm.name / "binary.json"
        marker.parent.mkdir(parents=True)
        marker.write_text(json.dumps(dict(commit="abc", binary=__file__, patch_sha256=arm.patch_id())))
        with patch.object(runner, "git", return_value="abc"):
            self.assertEqual(runner.arm_binary(self.cfg, arm), Path(__file__))
            patch_file.write_text("revision B")
            with self.assertRaisesRegex(SystemExit, "stale"):
                runner.arm_binary(self.cfg, arm)

    def test_four_arms_split_the_same_work(self):
        cfg = runner.load_config(Path(__file__).with_name("arms.fourway.toml"))
        self.assertEqual([a.name for a in cfg.arms], ["single", "flush", "fork", "both"])
        self.assertEqual(len({a.commit for a in cfg.arms}), 1)
        tier, = cfg.tiers
        self.assertEqual(tier.workers, 1)
        for arm in cfg.arms:
            cmd = runner.run_command(cfg, runner.Run(arm, tier, 1), Path("runner"), Path("ws"))
            value = lambda flag: int(cmd[cmd.index(flag) + 1]) if flag in cmd else 0
            self.assertEqual(cmd.count("--legs"), 1)
            self.assertNotIn("{kit}", " ".join(cmd))
            units = value("--legs")
            if value("--fork"):
                cycle = value("--fork") + 1
                self.assertEqual(units % cycle, 0)
                units = units // cycle * (value("--fork") + value("--fork-solo"))
            self.assertEqual(units * value("--evals-per-leg"), 144, arm.name)
            self.assertEqual(units * value("--leg-minutes"), 36, arm.name)
        fork, both = cfg.arms[2:]
        self.assertEqual([f for f in fork.flags if f != "--fork-keep-context"], list(both.flags))
        self.assertIn("--fork-keep-context", fork.flags)

    def test_arm_session_count_overrides_the_tier(self):
        run = self.runs[0]
        self.assertEqual(run.legs, run.tier.legs)
        own = replace(run, arm=replace(run.arm, legs=7))
        cmd = runner.run_command(self.cfg, own, Path("runner"), Path("ws"))
        self.assertEqual(cmd[cmd.index("--legs") + 1], "7")
        own.directory(self.cfg).mkdir(parents=True)
        row = {"exit_code": 0, "legs": 7, "spent_usd": 1, "patch_sha256": None, "commit": "abc",
               "model": self.cfg.model, "extra_flags": list(self.cfg.extra),
               "flags": list(own.arm.flags), "workers": 1, "budget_usd": own.tier.budget_usd,
               "leg_limit": 7}
        (own.directory(self.cfg) / "result.json").write_text(json.dumps(row))
        with patch.object(runner, "git", return_value="abc"):
            self.assertEqual(runner.saved_result(self.cfg, own), row)
            with self.assertRaisesRegex(SystemExit, "leg_limit"):
                runner.saved_result(self.cfg, run)

    def test_refuse_insufficient_and_nonfinite_budget_before_launch(self):
        for limit in (None, 0, 35, float("nan"), float("inf")):
            args = argparse.Namespace(dry_run=False, max_spend=limit, parallel=1)
            with self.assertRaisesRegex(SystemExit, "planned budget"):
                runner.cmd_run(self.cfg, args)

    def test_interrupted_run_is_not_rescored(self):
        run = self.runs[0]
        (run.directory(self.cfg) / "ws").mkdir(parents=True)
        runner.cmd_score(self.cfg, None)
        self.assertEqual(runner.pending_runs(self.cfg)[1], [run])
        self.assertEqual(runner.collect(self.cfg), [])

    def test_invalid_status_never_creates_results(self):
        for legs, spent in [([], "1"), ([{}], "0")]:
            status = {"completed_legs": legs, "total_spent_usd": spent}
            with patch.object(runner, "read_status", return_value=status):
                with self.assertRaises(ValueError):
                    runner.write_result(self.cfg, self.runs[0], Path("runner"), 0, 1)
        self.assertEqual(runner.collect(self.cfg), [])

    def test_diagnostics_and_model_mismatch(self):
        run = self.runs[1]
        state = run.directory(self.cfg) / "ws/.nanoflush"
        state.mkdir(parents=True)
        event = {"event": "paired_gate", "verifier": {"verdict": "kill", "cost_usd": "0.12"}}
        (state / "history.jsonl").write_text(json.dumps(event) + "\n")
        build = self.cfg.out / "build" / run.arm.name
        build.mkdir(parents=True)
        (build / "binary.json").write_text(json.dumps({"commit": "abc"}))
        status = {"completed_legs": [{"merge_parent": "xyz"}], "total_spent_usd": "1",
                  "incumbent_score": 1000}
        with patch.object(runner, "read_status", return_value=status), \
             patch.object(runner, "final_reads", return_value=[1024]), \
             patch.object(runner, "git", return_value="abc"):
            runner.write_result(self.cfg, run, Path("runner"), 0, 5)
            row, = runner.collect(self.cfg)
            self.assertEqual(row["final_score"], 1024)
            self.assertEqual(row["merge_legs"], 1)
            self.assertEqual(row["verifier_kills"], 1)
            self.assertEqual(row["verifier_usd"], 0.12)
            with self.assertRaisesRegex(SystemExit, "saved model"):
                runner.collect(replace(self.cfg, model="different"))


if __name__ == "__main__":
    unittest.main()
