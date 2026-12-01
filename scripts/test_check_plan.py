import copy
import json
from pathlib import Path
import shutil
import tempfile
import unittest

from check_plan import validate_index, validate_snapshot

ROOT = Path(__file__).resolve().parents[1]


class PlanValidationTests(unittest.TestCase):
    def setUp(self):
        self.data = json.loads((ROOT / "docs/plan/issues-index.json").read_text())

    def test_current_snapshot_and_mapping(self):
        validate_snapshot(ROOT)
        validate_index(ROOT, self.data)

    def test_duplicate_id_is_rejected(self):
        self.data["issues"][-1] = copy.deepcopy(self.data["issues"][0])
        with self.assertRaisesRegex(ValueError, "unique plan IDs"):
            validate_index(ROOT, self.data)

    def test_dependency_cannot_be_erased_or_cyclic(self):
        for deps in ([], ["MVP-002"], ["MVP-029"]):
            self.data["issues"][1]["dependencies"] = deps
            with self.assertRaisesRegex(ValueError, "dependency"):
                validate_index(ROOT, self.data)

    def test_requirements_cannot_only_be_covered_by_final_acceptance(self):
        self.data["issues"][0]["requirements"] = []
        with self.assertRaisesRegex(ValueError, "requirement"):
            validate_index(ROOT, self.data)

    def remote_issues(self):
        by_id = {i["plan_id"]: i for i in self.data["issues"]}
        return [
            {"number": i["number"], "html_url": i["url"], "title": i["title"],
             "milestone": {"number": self.data["milestone"]},
             "body": "## Blocked by\n" + "\n".join(by_id[d]["url"] for d in i["dependencies"])}
            for i in self.data["issues"]
        ]

    def test_remote_dependency_headings_after_completion(self):
        remote = self.remote_issues()
        headings = ("Blocked by (completed)", "Dependencies", "Dependencies — all completed", "已满足的依赖")
        for i, heading in enumerate(headings, start=1):
            remote[i]["body"] = remote[i]["body"].replace("## Blocked by", f"## {heading}")
        validate_index(ROOT, self.data, remote)

    def test_remote_missing_dependency_is_rejected(self):
        remote = self.remote_issues()
        required = remote[0]["html_url"]
        for body in ("## Blocked by\n", f"## Dependencies\n{required}1", f"## Dependencies\n{required}/invalid",
                     f"## Dependencies\n\n## History\n{required}"):
            with self.subTest(body=body), self.assertRaisesRegex(ValueError, "dependency link: MVP-002"):
                remote[1]["body"] = body
                validate_index(ROOT, self.data, remote)

    def test_modified_snapshot_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            shutil.copytree(ROOT / "docs/spec", root / "docs/spec")
            (root / "docs/spec/00.md").write_text("altered requirement\n")
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                validate_snapshot(root)


if __name__ == "__main__":
    unittest.main()
