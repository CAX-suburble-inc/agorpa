"""Run: python3 -I -m unittest discover -s packaging -p 'test_*.py'  (from the repo root)."""
import importlib.util
import shutil
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("check_version", HERE / "check-version.py")
cv = importlib.util.module_from_spec(spec)
spec.loader.exec_module(cv)
REPO = HERE.parent


def fixture():
    """A small copy of the real repo: just the files the checker reads."""
    root = Path(tempfile.mkdtemp())
    for rel in ("Cargo.toml", "Cargo.lock", "chrome-helper/manifest.json", "gnome-helper/metadata.json",
                "packaging/build-deb.sh", "docs/release/versioning.md", "docs/itch-page.md"):
        (root / rel).parent.mkdir(parents=True, exist_ok=True)
        shutil.copy(REPO / rel, root / rel)
    for toml in (REPO / "crates").glob("*/Cargo.toml"):
        (root / "crates" / toml.parent.name).mkdir(parents=True, exist_ok=True)
        shutil.copy(toml, root / "crates" / toml.parent.name / "Cargo.toml")
    return root


class Check(unittest.TestCase):
    def setUp(self):
        self.root = fixture()
        self.addCleanup(shutil.rmtree, self.root)

    def test_the_real_repo_agrees(self):
        self.assertEqual(cv.problems(REPO), [])

    def test_mappings(self):
        self.assertEqual(cv.chrome("0.1.0"), "0.1.0")
        self.assertEqual(cv.chrome("0.1.0-rc.1"), "0.1.0.1")
        self.assertEqual(cv.deb("0.1.0-rc.1"), "0.1.0~rc.1")
        with self.assertRaises(SystemExit):
            cv.parse("0.1")
        with self.assertRaises(SystemExit):
            cv.parse("0.1.0-beta")

    def test_a_disagreeing_manifest_is_caught(self):
        m = self.root / "chrome-helper/manifest.json"
        m.write_text(m.read_text().replace(f'"version": "{cv.cargo_version(self.root)}"', '"version": "9.9.9"'))
        self.assertTrue(any("chrome-helper/manifest.json" in p for p in cv.problems(self.root)))

    def test_a_wrong_tag_is_caught_and_the_right_one_is_not(self):
        v = cv.cargo_version(self.root)
        self.assertEqual(cv.problems(self.root, f"v{v}"), [])
        self.assertTrue(any("git tag" in p for p in cv.problems(self.root, "v9.9.9")))

    def test_a_release_candidate_tag_is_accepted(self):
        v = cv.cargo_version(self.root)
        for tag in (f"v{v}-rc1", f"v{v}-rc.12"):
            self.assertEqual(cv.problems(self.root, tag), [], tag)
        for tag in (f"v{v}-rc", f"v{v}-beta1", f"v{v}rc1", f"v{v}-rc1x", "v9.9.9-rc1"):
            self.assertTrue(cv.problems(self.root, tag), tag)

    def test_a_crate_with_its_own_version_is_caught(self):
        toml = next((self.root / "crates").glob("*/Cargo.toml"))
        toml.write_text(toml.read_text().replace("version.workspace = true", 'version = "0.0.1"'))
        self.assertTrue(any("version.workspace" in p for p in cv.problems(self.root)))

    def test_set_changes_everything_once_and_is_idempotent(self):
        cv.set_version(self.root, "0.2.0-rc.1")
        self.assertEqual(cv.problems(self.root), [])
        self.assertIn('"version": "0.2.0.1"', (self.root / "chrome-helper/manifest.json").read_text())
        self.assertIn("agorpa_0.2.0~rc.1_amd64.deb", (self.root / "docs/itch-page.md").read_text())
        before = {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()}
        cv.set_version(self.root, "0.2.0-rc.1")
        self.assertEqual(before, {p: p.read_bytes() for p in self.root.rglob("*") if p.is_file()})


if __name__ == "__main__":
    unittest.main()
