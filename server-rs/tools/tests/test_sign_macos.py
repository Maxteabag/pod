"""The Host's Mac programs are signed before their sums are written, or the release fails."""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import yaml

ROOT = Path(__file__).resolve().parents[3]
STEPS = yaml.safe_load((ROOT / ".github/workflows/host-release.yml").read_text())["jobs"]["build"]["steps"]
NAMES = [step.get("name") for step in STEPS]
SIGN = STEPS[NAMES.index("Sign the Mac programs")]


def sign_step(**env):
    """The workflow's own step, in an empty folder: it has nothing to sign."""
    with tempfile.TemporaryDirectory() as folder:
        given = {"PATH": os.environ["PATH"], "TARGET": "t", "UNSIGNED": "",
                 "MACOS_CERT_P12_BASE64": "", "MACOS_CERT_PASSWORD": "", **env}
        return subprocess.run(["bash", "-e", "-c", SIGN["run"]], env=given, cwd=folder,
                              text=True, capture_output=True, timeout=10)


class SignMacos(unittest.TestCase):
    def test_signing_comes_before_the_sums(self):
        package = NAMES.index("Package")
        self.assertIn("SHA256SUMS", STEPS[package]["run"])
        self.assertLess(NAMES.index("Sign the Mac programs"), package)

    def test_without_the_certificate_the_build_fails_and_names_the_secrets(self):
        for given in ({}, {"MACOS_CERT_P12_BASE64": "x"}, {"MACOS_CERT_PASSWORD": "x"}):
            result = sign_step(**given)
            self.assertEqual(result.returncode, 1)
            self.assertIn("::error::", result.stdout)
            self.assertIn("MACOS_CERT_P12_BASE64", result.stdout)

    def test_a_fork_says_that_it_releases_unsigned_programs(self):
        result = sign_step(UNSIGNED="yes")
        self.assertEqual(result.returncode, 0)
        self.assertIn("::warning::", result.stdout)

    def test_the_script_signs_nothing_without_the_certificate(self):
        with tempfile.TemporaryDirectory() as folder:
            for program in ("clarp-host", "clarp-shim"):
                (Path(folder) / program).write_text("as built")
            result = subprocess.run([ROOT / "server-rs/tools/sign-macos", folder], text=True,
                                    env={"PATH": os.environ["PATH"]}, capture_output=True, timeout=10)
            self.assertEqual(result.returncode, 1)
            self.assertIn("nothing was signed", result.stderr)
            self.assertEqual((Path(folder) / "clarp-host").read_text(), "as built")


if __name__ == "__main__":
    unittest.main()
