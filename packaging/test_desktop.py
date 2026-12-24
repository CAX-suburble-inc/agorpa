import pathlib
import re
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent


def read(path):
    return (ROOT / path).read_text(encoding="utf-8")


class DesktopIdentity(unittest.TestCase):
    """What the desktop matches the window by, so it shows AGORPA's name and icon."""

    def test_startup_wm_class_is_the_windows_app_id(self):
        main = read("crates/agorpa-window/src/main.rs")
        app_id = re.search(r'const APP_ID: &str = "([^"]+)";', main).group(1)
        self.assertIn("slint::set_xdg_app_id(APP_ID)", main)
        desktop = read("packaging/org.cax.Agorpa.desktop")
        self.assertIn(f"\nStartupWMClass={app_id}\n", desktop)
        # Wayland matches the ID to the launcher's file name.
        self.assertTrue((ROOT / f"packaging/{app_id}.desktop").is_file())

    def test_windows_calls_the_window_by_the_product_name(self):
        self.assertIn('embed_windows_resources("AGORPA by CAX"', read("crates/agorpa-window/build.rs"))


if __name__ == "__main__":
    unittest.main()
