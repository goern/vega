import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


class CheckMods(unittest.TestCase):
    def test_checks_every_mod_and_cleans_success_and_failure(self):
        with tempfile.TemporaryDirectory(prefix="vega mods ") as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            shutil.copy(Path(__file__).with_name("check-mods.sh"), root / "scripts/check-mods.sh")
            for name in ["a", "b", "c"]:
                mod = root / "config/herdr-app/mods" / name
                mod.mkdir(parents=True)
                (mod / "mod.json").write_text("{}")
            binary = root / "herdr-app"
            binary.write_text('''#!/bin/sh
touch "$2/gpui-kit.d.ts" "$2/jsconfig.json" "$2/checked"
case "$2" in */b) exit 7;; esac
''')
            binary.chmod(0o755)
            env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}")
            result = subprocess.run(["sh", str(root / "scripts/check-mods.sh")], env=env)
            self.assertEqual(result.returncode, 7)
            for mod in (root / "config/herdr-app/mods").iterdir():
                self.assertTrue((mod / "checked").exists())
                self.assertFalse((mod / "gpui-kit.d.ts").exists())
                self.assertFalse((mod / "jsconfig.json").exists())
            binary.write_text(binary.read_text().replace('case "$2" in */b) exit 7;; esac', 'exit 0'))
            self.assertEqual(subprocess.run(["sh", str(root / "scripts/check-mods.sh")], env=env).returncode, 0)

    def test_stages_shared_project_window_helper_for_vega(self):
        with tempfile.TemporaryDirectory(prefix="vega mods ") as tmp:
            root = Path(tmp)
            (root / "scripts").mkdir()
            shutil.copy(Path(__file__).with_name("check-mods.sh"), root / "scripts/check-mods.sh")
            mods = root / "config/herdr-app/mods"
            for name in ["vega", "vega-sidebar"]:
                mod = mods / name
                mod.mkdir(parents=True)
                (mod / "mod.json").write_text("{}")
            helper = mods / "vega-sidebar/project-window.js"
            helper.write_text("export const marker = true;")
            binary = root / "herdr-app"
            binary.write_text('''#!/bin/sh
cmp "$HELPER" "$2/project-window.js" || exit 1
case "$2" in */vega) printf '%s\\n' "$2" > "$CHECKED";; esac
''')
            binary.chmod(0o755)
            checked = root / "checked"
            env = dict(os.environ, PATH=f"{root}:{os.environ['PATH']}", HELPER=str(helper), CHECKED=str(checked))
            result = subprocess.run(["sh", str(root / "scripts/check-mods.sh")], env=env)
            self.assertEqual(result.returncode, 0)
            self.assertFalse(Path(checked.read_text().strip()).exists())
            self.assertFalse((mods / "vega/project-window.js").exists())


if __name__ == "__main__":
    unittest.main()
