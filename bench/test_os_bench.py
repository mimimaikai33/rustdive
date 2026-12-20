import tempfile
import unittest
from unittest import mock

from bench import os_bench


class NotesCleanupTests(unittest.TestCase):
    def test_only_new_token_matching_note_is_read_and_deleted(self):
        task = {
            "ctx": {
                "before_note_ids": ["user-old"],
                "note_token": "run-token",
                "notes_started_by_harness": False,
            }
        }
        bodies = {
            "user-old": "run-token in a real user note",
            "new-own": "run-token in the harness note",
            "new-other": "unrelated concurrent note",
        }
        calls = []

        def fake_osascript(script, *args, **kwargs):
            calls.append((script, args))
            if script == os_bench.NOTES_IDS:
                return "user-old\nnew-own\nnew-other", ""
            if script == os_bench.NOTES_BODY:
                return bodies[args[0]], ""
            if script == os_bench.NOTES_DELETE:
                return "", ""
            raise AssertionError(f"unexpected script: {script}")

        with mock.patch.object(os_bench, "osascript", side_effect=fake_osascript):
            ok, _ = os_bench.notes_oracle(task["ctx"], {}, [])
            self.assertTrue(ok)
            result = os_bench.cleanup_notes(task, "")

        body_reads = [args[0] for script, args in calls if script == os_bench.NOTES_BODY]
        deletes = [args[0] for script, args in calls if script == os_bench.NOTES_DELETE]
        self.assertNotIn("user-old", body_reads)
        self.assertEqual(deletes, ["new-own"])
        self.assertEqual(result["notes_deleted"], 1)
        self.assertIsNone(result["notes_error"])

    def test_preexisting_token_note_does_not_pass_oracle(self):
        ctx = {"before_note_ids": ["user-old"], "note_token": "run-token"}
        body_calls = []

        def fake_osascript(script, *args, **kwargs):
            if script == os_bench.NOTES_IDS:
                return "user-old", ""
            if script == os_bench.NOTES_BODY:
                body_calls.append(args[0])
                return "run-token", ""
            raise AssertionError("no deletion or unexpected script is allowed")

        with mock.patch.object(os_bench, "osascript", side_effect=fake_osascript):
            ok, _ = os_bench.notes_oracle(ctx, {}, [])

        self.assertFalse(ok)
        self.assertEqual(body_calls, [])

    def test_cleanup_deletes_nothing_when_id_snapshot_fails(self):
        task = {
            "ctx": {
                "before_note_ids": ["user-old"],
                "note_token": "run-token",
                "created_note_ids": ["new-own"],
            }
        }
        calls = []

        def fake_osascript(script, *args, **kwargs):
            calls.append(script)
            if script == os_bench.NOTES_IDS:
                return None, "permission denied"
            return "", ""

        with mock.patch.object(os_bench, "osascript", side_effect=fake_osascript):
            result = os_bench.cleanup_notes(task, "")

        self.assertEqual(result["notes_deleted"], 0)
        self.assertIn("permission denied", result["notes_error"])
        self.assertNotIn(os_bench.NOTES_DELETE, calls)
        self.assertNotIn(os_bench.NOTES_BODY, calls)

    def test_setup_uses_unique_tokens_and_never_deletes(self):
        tasks = [{"ctx": {}}, {"ctx": {}}]
        calls = []

        def fake_osascript(script, *args, **kwargs):
            calls.append(script)
            if script == os_bench.NOTES_IDS:
                return "user-old", ""
            raise AssertionError("setup must not read bodies or delete notes")

        with (
            mock.patch.object(os_bench, "pids", return_value=[42]),
            mock.patch.object(os_bench.subprocess, "run"),
            mock.patch.object(os_bench.time, "sleep"),
            mock.patch.object(os_bench, "activate_pid"),
            mock.patch.object(os_bench, "osascript", side_effect=fake_osascript),
        ):
            for task in tasks:
                self.assertEqual(os_bench.setup_notes(task, ""), 42)

        first = tasks[0]["ctx"]["note_token"]
        second = tasks[1]["ctx"]["note_token"]
        self.assertNotEqual(first, second)
        self.assertTrue(first.startswith("Harbor Note "))
        self.assertIn(first, tasks[0]["goal"])
        self.assertEqual(tasks[0]["ctx"]["before_note_ids"], ["user-old"])
        self.assertNotIn(os_bench.NOTES_DELETE, calls)
        self.assertNotIn(os_bench.NOTES_BODY, calls)


class FinderCleanupTests(unittest.TestCase):
    def test_window_names_are_unique_per_bench_root(self):
        with (
            tempfile.TemporaryDirectory(prefix="rustdive-os-bench-a-") as first_root,
            tempfile.TemporaryDirectory(prefix="rustdive-os-bench-b-") as second_root,
            mock.patch.object(os_bench, "pids", return_value=[99]),
            mock.patch.object(os_bench.subprocess, "run"),
            mock.patch.object(os_bench.time, "sleep"),
            mock.patch.object(os_bench, "activate_pid"),
        ):
            first = {"ctx": {}}
            second = {"ctx": {}}
            os_bench.setup_finder(first, first_root)
            os_bench.setup_finder(second, second_root)

        self.assertNotEqual(first["ctx"]["window_name"], second["ctx"]["window_name"])
        self.assertIn("rustdive-os-bench-a-", first["ctx"]["window_name"])
        self.assertIn("rustdive-os-bench-b-", second["ctx"]["window_name"])


if __name__ == "__main__":
    unittest.main()
