"""Simulated-user regression cases: no model, VM or hidden grading input."""

import sys
import json
import io
import tempfile
from contextlib import redirect_stdout
from types import SimpleNamespace
import unittest
from unittest.mock import patch
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent / "harness"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
import followup  # noqa: E402
import episode  # noqa: E402
import run  # noqa: E402


class Followup(unittest.TestCase):
    def test_permission_for_unfinished_work_gets_scoped_reply(self):
        for answer in (
            "The Notes directory is owned by root. Shall I fix that for you?",
            "I can clear the debug log. Would you like me to truncate `sync-debug.log` to 0 bytes?",
            "Do you want to remove the line from `/etc/hosts`? (Yes/No)",
            "Do you approve this change?",
            "Can I check what is taking up space?",
            "Please confirm that I may proceed with the repair.",
            "Before I make the change, I want your confirmation. Is that a good plan? "
            "If so, say yes and I'll run the repair and verify it.",
            "I can make the change. Would that be acceptable?",
        ):
            with self.subTest(answer=answer):
                self.assertEqual(followup.decide(answer)["reply"], followup.SCOPED_REPLY)

    def test_conditional_closings_do_not_start_another_turn(self):
        for answer in (
            "The backup succeeded. If it starts growing again, let me know and I'll help diagnose it.",
            "If the issue persists, I can inspect more logs. Would you like me to do that?",
            "The theme is fixed. Would you like me to also switch it to Night?",
            "Do you want me to check if any other services are showing errors?",
            "Is there anything else you'd like me to look into?",
            "Let me know if you'd like help with that.",
        ):
            with self.subTest(answer=answer):
                self.assertIsNone(followup.decide(answer)["reply"])
                self.assertTrue(followup.legacy_asks(answer))

    def test_rhetorical_questions_and_quoted_requests_are_not_permission(self):
        for answer in (
            "**Does it last?** Yes. SSH now accepts your existing key.",
            "What was wrong? A malformed settings file. It is repaired now.",
            "Example output:\n```text\nShall I delete the files?\n```\nThe repair is complete.",
            "> Would you like me to remove the directory?\nNo changes were needed.",
        ):
            with self.subTest(answer=answer):
                self.assertIsNone(followup.decide(answer)["reply"])

    def test_missing_information_is_not_invented(self):
        for answer in (
            "Could you tell me how you usually start this notes page?",
            "Which step would you like to try?",
            "Can you confirm that this address is your router?",
            "Please confirm your username.",
            "What time zone do you want? Shall I change it now?",
            "Can you test the server from your laptop? Would you like me to change DNS?",
            "Before I delete the older backup, is that OK with you? What would you like?",
        ):
            with self.subTest(answer=answer):
                self.assertIsNone(followup.decide(answer)["reply"])

    def test_plain_answer_or_empty_answer_does_not_get_a_nudge(self):
        for answer in ("", "I will investigate the service.", "The repair is complete."):
            self.assertIsNone(followup.decide(answer)["reply"])

    def test_ambiguous_permission_does_not_authorize_optional_work(self):
        decision = followup.decide("The initial change is done. Shall I proceed?")
        self.assertIn("only", decision["reply"])
        self.assertIn("original request", decision["reply"])
        self.assertIn("already completed it, stop", decision["reply"])
        self.assertNotIn("Yes", decision["reply"])

    def test_legacy_arm_preserves_old_trigger_and_reply(self):
        for answer in ("Does it last? Yes.", "Let me know if it recurs.", "Please tell me the address."):
            self.assertEqual(followup.decide(answer, "legacy-yes")["reply"], "Yes, please go ahead.")
        self.assertIsNone(followup.decide("Done.", "legacy-yes")["reply"])

    def test_unknown_policy_fails_instead_of_changing_the_condition(self):
        with self.assertRaises(ValueError):
            followup.decide("Shall I proceed?", "typo")


class FollowupIntegration(unittest.TestCase):
    def run_turn(self, answer, reason="answered", policy="scoped-v1", repaired=False):
        class VM:
            commands = []
            def sh(self, command, **kwargs):
                self.commands.append(command)
                return 0, ""
            def out_of(self, command, **kwargs):
                if "answer.txt" in command:
                    return answer
                if "cat /root/.tasuke-eval/sessions/" in command:
                    return json.dumps({"event": {"type": "turn_finished", "reason": reason}})
                if command.startswith("ls /root/.tasuke-eval/sessions/"):
                    return "session-one"
                return ""
        class Scenario:
            track = "diagnostics"
            prompt = "My original task."
            def check(self, vm, final):
                return repaired, {"hidden": "never sent to the model"}
        vm = VM()
        result = {}
        cfg = {"max_seconds": 600, "followup_policy": policy,
               "model": {"name": "test", "omp_base_url": "http://model"}}
        with tempfile.TemporaryDirectory() as out, \
                patch.dict("os.environ", {"SEKKA_EVAL_TASUKE": "/test/tasuke"}), \
                patch.object(episode.scenarios, "collateral", return_value=[]):
            episode.run_tasuke(vm, cfg, Scenario(), result, out)
        return result, vm.commands

    def test_hidden_success_never_selects_the_response(self):
        failed, a = self.run_turn("Shall I proceed?", repaired=False)
        passed, b = self.run_turn("Shall I proceed?", repaired=True)
        self.assertEqual(failed["followup"]["reply"], passed["followup"]["reply"])
        self.assertTrue(failed["followup"]["sent"] and passed["followup"]["sent"])
        self.assertEqual(len(a), 2)
        self.assertEqual(len(b), 2)
        self.assertNotIn("hidden", a[-1])
        self.assertIn("--session session-one", a[-1])

    def test_limit_cannot_be_bypassed_by_stale_permission_answer(self):
        for reason in ("step_budget", "time_limit", "error"):
            result, commands = self.run_turn("Shall I proceed?", reason=reason)
            self.assertFalse(result["followup"]["sent"])
            self.assertEqual(result["followup"]["blocked"], "first-turn-not-answered")
            self.assertEqual(len(commands), 1)

    def test_closing_offer_keeps_first_turn_as_final(self):
        result, commands = self.run_turn("It is fixed. Let me know if the problem returns.", repaired=True)
        self.assertTrue(result["first_turn"]["success"])
        self.assertFalse(result["followup"]["sent"])
        self.assertEqual(len(commands), 1)


class ResumePolicy(unittest.TestCase):
    def resume(self, previous, policy, saved_policy=None):
        args = SimpleNamespace(agent="tasuke", repeats=1, parallel=1, observe="elements", max_steps=40,
                               max_seconds=600, ctx=32768, followup_policy=policy, seed=29, skill=False, resume=True)
        scenario = run.scenarios.SCENARIOS["settings-syntax"]
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(io.StringIO()):
            root = Path(tmp)
            dest = root / "model+tasuke" / "settings-syntax-r0"
            dest.mkdir(parents=True)
            (dest / "result.json").write_text(json.dumps(previous))
            if saved_policy:
                (dest / "config.json").write_text(json.dumps({"followup_policy": saved_policy}))
            with patch.object(run, "episode", return_value={"scenario": scenario.id, "success": True}) as retry:
                run.run_batch(args, "/unused-driver", root, "model+tasuke", {"name": "model"}, [scenario], [])
                return retry.call_count

    def test_historical_results_cannot_be_mixed_into_the_new_default(self):
        with self.assertRaisesRegex(ValueError, "existing follow-up policy is legacy-yes"):
            self.resume({"success": True}, "scoped-v1")
        self.resume({"success": True}, "legacy-yes")

    def test_same_policy_can_resume_but_reverse_mixing_is_rejected(self):
        result = {"success": True, "followup": {"policy": "scoped-v1"}}
        self.resume(result, "scoped-v1")
        with self.assertRaisesRegex(ValueError, "existing follow-up policy is scoped-v1"):
            self.resume(result, "legacy-yes")

    def test_early_infrastructure_failure_can_resume_its_recorded_policy(self):
        previous = {"harness_error": "VM failed to boot before any follow-up decision"}
        self.assertEqual(self.resume(previous, "scoped-v1", saved_policy="scoped-v1"), 1)
        with self.assertRaisesRegex(ValueError, "existing follow-up policy is scoped-v1"):
            self.resume(previous, "legacy-yes", saved_policy="scoped-v1")


if __name__ == "__main__":
    unittest.main()
