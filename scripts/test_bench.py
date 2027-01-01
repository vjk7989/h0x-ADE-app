"""Run with python -m unittest discover -s scripts -p test_bench.py."""

import argparse
import os
import sys
import time
import tempfile
import unittest
from unittest.mock import patch

import bench


class BenchmarkTest(unittest.TestCase):
    def test_elapsed_per_draw_uses_unrounded_draw_totals(self):
        with tempfile.TemporaryDirectory(prefix="h0x-bench-test-") as root:
            with open(os.path.join(root, "frames.jsonl"), "w") as f:
                f.write('{"window":100,"frame_ms":800}\n')
                f.write('{"window":1,"frame_ms":0.02}\n')
            with patch.object(bench, "ROOT", root):
                result = bench.frames_since(1)
        self.assertEqual(result["window"], 1)
        self.assertEqual(result["render_to_paint_ms"], 0.02)

    @unittest.skipUnless(sys.platform == "win32", "native Windows process accounting")
    def test_native_cpu_and_memory_account_for_real_work(self):
        before, rss = bench.windows_process(os.getpid())
        until = time.monotonic() + 0.15
        while time.monotonic() < until:
            pass
        after, _ = bench.windows_process(os.getpid())
        self.assertGreater(after, before)
        self.assertGreater(rss, 0)
        self.assertEqual(bench.windows_process(0xFFFFFFFF), (None, None))

    def test_count_is_a_whole_number_from_1_to_100(self):
        self.assertEqual([bench.count_arg(t) for t in ("1", "10", "100")], [1, 10, 100])
        for text in ("0", "-1", "101", "", "ten", "2.5"):
            with self.assertRaisesRegex(argparse.ArgumentTypeError, "from 1 to 100", msg=text):
                bench.count_arg(text)

    def test_mixes_are_none_a_tenth_rounded_up_and_all_busy(self):
        for count, tenth in ((1, 1), (9, 1), (10, 1), (11, 2), (25, 3), (100, 10)):
            self.assertEqual([busy for _, busy in bench.mixes(count)], [0, tenth, count])

    def test_stops_only_below_the_memory_floor(self):
        with patch.object(bench, "free_mb", return_value=bench.FLOOR_MB):
            bench.check_memory(7)
        with patch.object(bench, "free_mb", return_value=bench.FLOOR_MB - 1):
            with self.assertRaisesRegex(SystemExit, "7 stand-ins were running"):
                bench.check_memory(7)

    def test_available_memory_from_vm_stat(self):
        text = ("Mach Virtual Memory Statistics: (page size of 16384 bytes)\n"
                "Pages free: 64.\nPages active: 6400.\nPages inactive: 128.\n"
                "Pages speculative: 32.\nPages purgeable: 32.\n")
        self.assertEqual(bench.vm_stat_mb(text), 4)

    def test_only_the_programs_started_here_are_ours(self):
        now = {1: "a", 2: "later"}
        with patch.object(bench, "process_start", side_effect=now.get):
            self.assertEqual(bench.still_ours({1: "a", 2: "b", 3: "c", 4: None}), [1])
            self.assertEqual(bench.still_ours({}), [])

    def test_this_process_has_a_start_and_threads(self):
        self.assertEqual(bench.still_ours({os.getpid(): bench.process_start(os.getpid())}), [os.getpid()])
        self.assertGreaterEqual(bench.threads(os.getpid()), 1)
        self.assertGreater(bench.free_mb(), 0)

    def mix_row(self, **changed):
        seen = {"visibility": "visible"}
        row = {"scenario": "all-idle", "standins": 10, "busy": 0, "standins_running": 10, "shown": 10,
               "working_shown": 0, "unread": [], "blocked_s": 0.2, "app_threads": 30,
               "window_start": seen, "window_end": seen}
        for i, group in enumerate(("app", "core", "holder", "standin")):
            row[group + "_mb"], row[group + "_cpu"] = 100 + i, i
        row.update(changed)
        row["problems"] = bench.problems(row)
        return row

    def test_summary_keeps_programs_apart_and_names_the_memory_number(self):
        text = bench.summary(self.mix_row())
        self.assertIn(f"10 of 10 stand-ins, 0 busy | MB {bench.MEMORY}: app 100 core 101 holder 102 standin 103", text)
        self.assertIn("CPU %: app 0 core 1 holder 2 standin 3", text)
        self.assertIn("blocked to app 0.2 s", text)
        self.assertNotIn("NOT VALID", text)

    def test_a_mix_with_a_missing_part_is_named_not_valid(self):
        for changed, words in (
            ({"standins_running": 9}, "only 9 of 10 stand-ins ran to the end"),
            ({"shown": 9}, "the app showed 9 of 10"),
            ({"working_shown": 1}, "the app showed 1 working, not 0"),
            ({"unread": ["core", "holder"]}, "no full reading for core, holder"),
            ({"blocked_s": None}, "never reached the app"),
            ({"window_end": {"visibility": "minimized"}}, "the window was minimized"),
        ):
            self.assertIn(words, bench.summary(self.mix_row(**changed)).split("NOT VALID: ")[1])

    def test_verdict_says_which_mixes_were_not_measured(self):
        rows = [self.mix_row(scenario=name) for name, _ in bench.mixes(10)]
        self.assertEqual(bench.verdict(rows, 10), ("bench: all three mixes measured", True))
        text, ok = bench.verdict(rows[:1] + [self.mix_row(scenario="tenth-busy", standins_running=9)], 10)
        self.assertFalse(ok)
        self.assertIn("NOT all three", text)
        self.assertIn("tenth-busy (only 9 of 10", text)
        self.assertIn("all-busy (not measured)", text)
        self.assertNotIn("all-idle", text)
        self.assertFalse(bench.verdict([], 10)[1])
        text, ok = bench.verdict(rows, 10, ["process 5 still runs"])
        self.assertFalse(ok)
        self.assertIn("cleanup: process 5 still runs", text)

    def test_leftovers_name_a_stand_in_whose_id_was_never_noted(self):
        with tempfile.TemporaryDirectory(prefix="h0x-bench-test-") as root:
            for i, text in enumerate(("11\n", "12\n", "1")):
                with open(os.path.join(root, f"pid-{i}"), "w") as f:
                    f.write(text)
            with patch.object(bench, "ROOT", root), patch.object(bench, "process_start", return_value="x"):
                self.assertEqual(bench.leftovers({11: "gone"}, 4), ["stand-in 1 (pid 12) may still run"])

    def test_a_failed_teardown_step_is_named(self):
        left = []
        bench.attempt("stopping the core", lambda: 1 / 0, left)
        bench.attempt("fine", lambda: None, left)
        self.assertEqual(left, ["stopping the core failed: division by zero"])

    def test_linux_cpu_seconds_past_a_name_with_spaces(self):
        text = "7 (a ) b) S 1 2 3 4 5 6 7 8 9 10 250 50 0 0"
        self.assertEqual(bench.stat_seconds(text, 100), 3.0)


if __name__ == "__main__":
    unittest.main()
