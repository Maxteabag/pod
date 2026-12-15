"""Verify the Host release signs and exports the digest produced by its push step."""

from pathlib import Path
import re
import subprocess
import unittest

import yaml


WORKFLOW = Path(__file__).resolve().parents[3] / ".github/workflows/host-release.yml"


class HostImageSigning(unittest.TestCase):
    def test_signing_is_keyless_and_uses_pushed_digest(self):
        # BaseLoader preserves GitHub's 'on' key instead of resolving it as a YAML 1.1 boolean.
        workflow = yaml.load(WORKFLOW.read_text(), Loader=yaml.BaseLoader)
        self.assertIn("main", workflow["on"]["push"]["branches"])
        container = workflow["jobs"]["container"]
        self.assertEqual(container["if"], "github.ref == 'refs/heads/main'")
        self.assertEqual(container["permissions"]["id-token"], "write")
        self.assertEqual(container["permissions"]["packages"], "write")
        self.assertNotIn("id-token", workflow.get("permissions", {}))
        steps = {step.get("id"): step for step in container["steps"] if "id" in step}
        self.assertEqual(steps["container"]["with"]["push"], "true")
        signing = steps["sign"]
        self.assertEqual(signing["env"]["DIGEST"], "${{ steps.container.outputs.digest }}")
        self.assertIn(r"^sha256:[0-9a-f]{64}$", signing["run"])
        self.assertIn('ref="$IMAGE@$DIGEST"', signing["run"])
        self.assertIn('cosign sign --yes "$ref"', signing["run"])
        self.assertIn('cosign verify --certificate-identity ', signing["run"])
        self.assertIn("https://token.actions.githubusercontent.com", signing["run"])
        self.assertLess(signing["run"].index("cosign verify"), signing["run"].index("> host-image-digest.txt"))
        self.assertEqual(container["outputs"]["image"], "${{ steps.sign.outputs.image }}")
        self.assertEqual(container["steps"][-1]["with"]["path"], "host-image-digest.txt")
        for step in container["steps"]:
            if "uses" in step:
                self.assertRegex(step["uses"], re.compile(r"@[a-f0-9]{40}$"))
            if "run" in step:
                subprocess.run(["bash", "-n"], input=step["run"], text=True, check=True)


if __name__ == "__main__":
    unittest.main()
