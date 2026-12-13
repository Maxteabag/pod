"""Exercise release stamping in a small repository without any release credentials."""
import json
import shutil
import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

DESKTOP = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(DESKTOP / "tools"))
import generate_changelog as notes
import i18n_catalog as catalog


class DesktopChangelog(unittest.TestCase):
    def test_locales(self):
        for pattern, text in [*notes.TOPICS, ("maintenance", notes.MAINTENANCE)]:
            with self.subTest(pattern=pattern):
                translations = text.split("|")
                self.assertEqual(len(translations), len(notes.LANGUAGES))
                self.assertTrue(all(value.strip() for value in translations))
        for lang in catalog.LANGUAGES:
            with self.subTest(lang=lang):
                labels = {"What’s New", "Current build"}
                matches = [e for e in catalog.read_po(catalog.po_path(lang)) if e.key in labels]
                self.assertCountEqual([entry.key for entry in matches], labels)
                self.assertTrue(all(entry.msgstr.strip() and not entry.fuzzy for entry in matches))

    def test_only_latest_desktop_change_is_stamped(self):
        with TemporaryDirectory() as temp:
            root = Path(temp)
            app = root / "desktop-rs"

            def git(*args):
                return subprocess.check_output(["git", *args], cwd=root, text=True).strip()

            def commit(message):
                git("add", ".")
                git("commit", "-qm", message)
                return git("rev-parse", "HEAD")

            git("init", "-q")
            git("config", "user.name", "Release fixture")
            git("config", "user.email", "test@example.invalid")
            script = app / "tools/generate_changelog.py"
            history = app / "CHANGELOG.json"
            for path in (script, history, app / "slint-app/Cargo.toml"):
                path.parent.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(DESKTOP / path.relative_to(app), path)
            (app / "portrait.rs").write_text("a")
            commit("Earlier release")
            (app / "chat.rs").write_text("b")
            (app / "theme_tests.rs").write_text("c")
            build = commit("Private fixture metadata")
            (root / "host.rs").write_text("d")
            commit("Host only")
            original = history.read_bytes()
            command = [sys.executable, str(script)]
            preview = subprocess.check_output([*command, "--dry-run"])
            self.assertEqual(history.read_bytes(), original)
            subprocess.run(command, check=True)
            self.assertEqual(history.read_bytes(), preview)
            subprocess.run(command, check=True)
            self.assertEqual(history.read_bytes(), preview)
            entries = json.loads(preview)["entries"]
            self.assertEqual(entries[1:], json.loads(original)["entries"])
            self.assertEqual(entries[0]["build"], build[:12])
            self.assertEqual(len(entries[0]["highlights"]), 1)
            self.assertIn("chat", entries[0]["highlights"][0]["en"])
            self.assertNotIn(b"Private fixture", preview)


if __name__ == "__main__":
    unittest.main()
