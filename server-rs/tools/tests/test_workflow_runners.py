"""Every workflow job runs on a runner of GitHub's own.

The repository is public: a machine of ours that takes its jobs would run whatever a stranger's
pull request says.
"""

import re
import unittest
from pathlib import Path

import yaml

WORKFLOWS = Path(__file__).resolve().parents[3] / ".github/workflows"
HOSTED = re.compile(r"(ubuntu|macos|windows)-(latest|\d+(\.\d+)?)(-arm)?")


def runners(job):
    said = job["runs-on"]
    if said == "${{ matrix.runner }}":
        return [row.get("runner") for row in job["strategy"]["matrix"]["include"]]
    return [said]


class WorkflowRunners(unittest.TestCase):
    def test_every_job_runs_on_githubs_own_runners(self):
        files = sorted([*WORKFLOWS.glob("*.yml"), *WORKFLOWS.glob("*.yaml")])
        self.assertTrue(files)
        for file in files:
            for name, job in yaml.safe_load(file.read_text())["jobs"].items():
                for runner in runners(job):
                    with self.subTest(workflow=file.name, job=name, runner=runner):
                        self.assertIsInstance(runner, str)
                        self.assertRegex(runner, f"^{HOSTED.pattern}$")


if __name__ == "__main__":
    unittest.main()
