#!/usr/bin/env python3
"""Maintenance generator behavior, without a live app."""
import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).with_name("herdr-app-layout.py")
spec = importlib.util.spec_from_file_location("layout_generator", SCRIPT)
generator = importlib.util.module_from_spec(spec)
spec.loader.exec_module(generator)


class GeneratorTest(unittest.TestCase):
    def test_anchor_hash_and_unrelated_structure_survive(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            (home / "layouts").mkdir()
            main = {"type": "column", "custom": {"keep": True}, "children": [
                {"id": "status", "type": "block", "content": {"mod": "workspace-status"}},
                {"id": "agents", "type": "block", "content": {"mod": "agents"}},
                {"id": "spaces", "type": "block", "content": {"mod": "spaces"}},
                {"id": "sidebar-footer", "type": "block", "content": {"mod": "workspace-chrome"}}]}
            (home / "layouts/main.json").write_text(json.dumps(main))
            (home / "installed.json").write_text('{"layout:main":{"json":"recorded-hash"}}')
            result = json.loads(generator.generate(home, "0.1.13"))
            self.assertEqual(result["children"][0]["content"], {"mod": "vega"}, "vega draws the status line")
            self.assertEqual(result["children"][1]["content"]["mod"], "vega-sidebar")
            self.assertEqual(len(result["children"]), 2, "spaces list and sidebar footer are removed")
            self.assertNotIn("spaces", json.dumps(result))
            self.assertNotIn("workspace-", json.dumps(result))
            self.assertEqual(result["custom"], main["custom"])
            self.assertEqual(result["link_handlers"], ["vega-sidebar"])
            self.assertEqual(result["vega_source"]["installed_hash"], "recorded-hash")
            # A changed upstream anchor refuses and keeps the previously reviewed output.
            output = home / "vega.json"
            output.write_text("previous reviewed output")
            main["children"][0]["id"] = "renamed"
            (home / "layouts/main.json").write_text(json.dumps(main))
            reply = subprocess.run([sys.executable, str(SCRIPT), "--app-home", str(home),
                "--app-version", "0.1.14", "--output", str(output), "--write"], capture_output=True, text=True)
            self.assertEqual(reply.returncode, 1)
            self.assertIn("anchor", reply.stdout)
            self.assertEqual(output.read_text(), "previous reviewed output")

    def test_tab_and_nested_pane_header_use_static_forks(self):
        with tempfile.TemporaryDirectory() as directory:
            home = Path(directory)
            (home / "layouts").mkdir()
            main = {"type": "column", "children": [
                {"id": "status", "content": {"mod": "workspace-status"}},
                {"id": "agents", "content": {"mod": "agents"}},
                {"id": "spaces", "content": {"mod": "spaces"}},
                {"id": "sidebar-footer"},
                {"id": "tabs", "content": {"mod": "tabs"}},
                {"id": "work-body", "type": "row", "children": [
                    {"id": "panel", "type": "column", "children": [{"id": "panel-body", "type": "stack", "children": []}]}]},
                {"content": {"tab": "active", "pane": {"header": {"content": {"mod": "pane"}}}}}]}
            (home / "layouts/main.json").write_text(json.dumps(main))
            (home / "installed.json").write_text('{"layout:main":{"json":"hash"}}')
            result = json.loads(generator.generate(home, "0.1.15"))
            self.assertEqual(result["children"][2]["content"]["mod"], "vega-tabs")
            dock = result["children"][3]["children"][1]
            self.assertEqual(dock["id"], "services-dock", "services sits beside the panel, always open")
            self.assertEqual(dock["children"][0]["content"]["mod"], "vega-services")
            self.assertEqual(result["children"][3]["children"][0]["children"][0]["children"], [], "not in the panel stack")
            self.assertEqual(result["link_handlers"], ["vega-services", "vega-sidebar"])
            self.assertEqual(result["children"][4]["content"]["pane"]["header"]["content"]["mod"], "vega-pane")


if __name__ == "__main__":
    unittest.main()
