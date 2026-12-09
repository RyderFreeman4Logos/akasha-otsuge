"""Exercise the review PTY when the CLI exits before the parent resumes reading."""
import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import sys
import unittest
from unittest.mock import patch


class ReviewOperator(unittest.TestCase):
    def test_reads_final_response_from_exited_child(self):
        driver = Path(__file__).resolve().parents[1] / "tests/fixtures/review_operator.py"
        response = {"schema_version": 1, "error": {"code": "REVIEW_PREVIEW_CHANGED"}}
        cli = (
            "input('Type confirm ' + 'a' * 64 + ' to apply: '); "
            f"print({json.dumps(response)!r}); raise SystemExit(1)"
        )
        argv = [str(driver), json.dumps([sys.executable, "-c", cli]), "plan", "key", "confirm"]
        write = os.write

        def let_child_exit(fd, data):
            pid = os.tcgetpgrp(fd)
            count = write(fd, data)
            # Observe the real CLI exiting without collecting its status.
            os.waitid(os.P_PID, pid, os.WEXITED | os.WNOWAIT)
            return count

        out = io.StringIO()
        with patch.object(sys, "argv", argv), patch.object(os, "write", let_child_exit):
            with contextlib.redirect_stdout(out):
                runpy.run_path(str(driver), run_name="__main__")
        result = json.loads(out.getvalue())
        self.assertEqual(result["exit_code"], 1)
        self.assertEqual(result["response"], response)
