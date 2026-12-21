import importlib.machinery
import importlib.util
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader("guard", str(REPO / "scripts" / "guard"))
guard = importlib.util.module_from_spec(importlib.util.spec_from_loader("guard", loader))
loader.exec_module(guard)


class Guard(unittest.TestCase):
    def rust(self, source, name="crates/a/src/lib.rs"):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        real, guard.ROOT = guard.ROOT, Path(tmp.name).resolve()
        self.addCleanup(setattr, guard, "ROOT", real)
        path = guard.ROOT / name
        path.parent.mkdir(parents=True)
        path.write_text(source)
        return {rule: sorted(files[name]) for rule, files in guard.scan_rust([path]).items() if files[name]}

    def test_every_way_to_write_a_doc_test_is_refused(self):
        for source in (
            '#[doc = "```\\nassert!(false);\\n```"]\npub fn a() {}',
            '#[cfg_attr(all(), doc = "```\\nassert!(false);\\n```")]\npub fn a() {}',
            '#![doc = include_str!("../README.md")]',
        ):
            self.assertEqual(self.rust(source), {"doc-attribute": [1]}, source)
        for source in ("/// ```\npub fn a() {}", "/** ``` */\npub fn a() {}", "//! ```"):
            self.assertEqual(self.rust(source), {"comment": [1]}, source)

    def test_other_attributes_and_names_are_not_taken_for_docs(self):
        self.assertEqual(self.rust('#[serde(rename = "doc")]\npub struct A;\npub fn b(doc: u8) -> u8 { let x = doc; x }'), {})


if __name__ == "__main__":
    unittest.main()
