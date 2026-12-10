import io
import json
import unittest
from unittest import mock

import watch


def run(rounds):
    state, sent = {}, []
    for i, results in enumerate(rounds):
        state, events = watch.step(state, results, 1000.0 + 60 * i)
        sent.append([e["severity"] for e in events])
    return sent


class StepTests(unittest.TestCase):
    def test_one_node_down_never_alerts(self):
        down_one = {"bravo": False, "alpha": True, "bazzite": True}
        self.assertEqual(run([down_one] * 10), [[]] * 10)

    def test_all_down_alerts_once_after_three_rounds(self):
        none = {"bravo": False, "alpha": False, "bazzite": False}
        self.assertEqual(run([none] * 6), [[], [], ["critical"], [], [], []])

    def test_recovery_sends_one_notice(self):
        none = {"bravo": False, "alpha": False}
        up = {"bravo": False, "alpha": True}
        self.assertEqual(run([none] * 3 + [up, up]), [[], [], ["critical"], ["info"], []])

    def test_recovery_names_the_alert_it_ends(self):
        state = {}
        for i in range(3):
            state, events = watch.step(state, {"bravo": False}, 1000.0 + 60 * i)
        alert = events[0]
        state, events = watch.step(state, {"bravo": True}, 1300.0)
        self.assertEqual(alert["class"], "all-down")
        self.assertEqual(events[0]["recovers"], alert["fingerprint"])

    def test_short_blip_stays_silent(self):
        none = {"bravo": False, "alpha": False}
        up = {"bravo": True, "alpha": False}
        self.assertEqual(run([none, none, up, none, none]), [[]] * 5)


class SendTests(unittest.TestCase):
    def setUp(self):
        _, events = watch.step({"rounds_down": watch.ALL_DOWN_ROUNDS - 1}, {"node": False}, 1000.0)
        self.event = events[0]

    def test_relay_acceptance_skips_the_command_hook(self):
        with mock.patch.object(watch.os.path, "isfile", return_value=True), mock.patch.object(watch.subprocess, "run") as run:
            run.return_value.returncode = 0
            watch.send(self.event, "local-hook")
        self.assertEqual(run.call_count, 1)
        self.assertEqual(run.call_args.args[0][2:5], ["send", "--sender", "cogitator-watch"])

    def test_relay_failure_falls_back_to_the_command_hook(self):
        with mock.patch.object(watch.os.path, "isfile", return_value=True), mock.patch.object(watch.subprocess, "run") as run:
            run.return_value.returncode = 1
            watch.send(self.event, "local-hook")
        self.assertEqual(run.call_count, 2)
        self.assertEqual(run.call_args.args, ("local-hook",))
        self.assertEqual(json.loads(run.call_args.kwargs["input"]), self.event)

    def test_missing_relay_and_hook_log_the_event(self):
        with mock.patch.object(watch.os.path, "isfile", return_value=False), mock.patch.object(watch.sys, "stderr", new_callable=io.StringIO) as log:
            watch.send(self.event, None)
        self.assertEqual(json.loads(log.getvalue()), self.event)


if __name__ == "__main__":
    unittest.main()
