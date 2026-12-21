import importlib.machinery
import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
loader = importlib.machinery.SourceFileLoader("guard", str(REPO / "scripts" / "guard"))
guard = importlib.util.module_from_spec(importlib.util.spec_from_loader("guard", loader))
loader.exec_module(guard)


class Guard(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        for name, value in (("ROOT", self.root), ("RATCHETS", self.root / "ratchets.json")):
            self.addCleanup(setattr, guard, name, getattr(guard, name))
            setattr(guard, name, value)

    def write(self, name, source):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(source)
        return path

    def rust(self, source, name="crates/a/src/lib.rs"):
        found = guard.scan_rust([self.write(name, source)])
        return {rule: sorted(files[name]) for rule, files in found.items() if files[name]}

    def waits(self, source, **others):
        name = "crates/a/tests/all/one.rs"
        paths = [self.write(name, source)]
        paths += [self.write(f"crates/a/tests/{other}.rs", text) for other, text in others.items()]
        return sorted(guard.scan_rust(paths)["test-sleep"][name])

    def held(self, have, allowed, tighten=False):
        failures = []
        found = {"comment": {"crates/a.rs": list(range(have))}}
        ratchets = {"comment": {"crates/a.rs": allowed}}
        guard.RATCHETS.write_text(json.dumps(ratchets))
        guard.hold(found, ratchets, failures, set(), {"rust"}, {}, tighten)
        return "\n".join(failures), json.loads(guard.RATCHETS.read_text())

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

    def test_real_waits_are_counted_whatever_form_they_take(self):
        for source in (
            "async fn t() { tokio::time::sleep(Duration::from_secs(1)).await; }",
            "fn t() { std::thread::sleep(Duration::from_millis(5)); }",
            "async fn t() { let mut tick = tokio::time::interval(TICK); }",
            "async fn t() { assert!(tokio::time::timeout(Duration::from_millis(300), rx.recv()).await.is_err()); }",
        ):
            self.assertEqual(self.waits(source), [1], source)

    def test_a_long_timeout_that_only_stops_a_hang_is_not_a_wait(self):
        self.assertEqual(self.waits("async fn t() { timeout(Duration::from_secs(5), rx.recv()).await.unwrap(); }"), [])

    def test_waits_under_a_stopped_clock_are_not_counted(self):
        slept = "tokio::time::sleep(Duration::from_millis(5)).await;"
        self.assertEqual(self.waits("#[tokio::test(start_paused = true)]\nasync fn t() { " + slept + " }"), [])
        source = f"async fn t() {{\n{slept}\ntokio::time::pause();\n{slept}\ntokio::time::resume();\n{slept}\n}}"
        self.assertEqual(self.waits(source), [2, 6])

    def test_a_helper_that_waits_counts_where_it_is_used(self):
        polls = "pub async fn until() {\nsleep(TICK).await;\n}\n"
        self.assertEqual(self.waits(polls + "#[tokio::test]\nasync fn t() {\nuntil().await;\n}"), [2, 6])
        for call in ("super::two::until().await;", "use super::two::{other, until};\nuntil().await;"):
            line = 2 + call.count("\n")
            self.assertEqual(self.waits("async fn t() {\n" + call + "\n}", **{"all/two": polls}), [line], call)
        events = "pub async fn until() { news.recv().await; }"
        self.assertEqual(self.waits("async fn t() { crate::until().await; }", all=events, **{"all/two": polls}), [])
        told = "async fn quiet(wait: Duration) { timeout(wait, rx.recv()).await; }\n"
        self.assertEqual(self.waits(told + "async fn t() { quiet(Duration::from_millis(300)).await; }"), [2])

    def test_timers_in_typescript_tests_are_counted_and_mocked_ones_are_not(self):
        source = "mock.timers.enable({ apis: ['setTimeout'] })\nawait new Promise((r) => setTimeout(r, 20))\n"
        self.write("web/tests/a.test.ts", source)
        found = {"test-sleep": {"web/tests/a.test.ts": []}}
        guard.scan_ts_tests("web", found)
        self.assertEqual(found["test-sleep"]["web/tests/a.test.ts"], [2])

    def test_a_count_must_match_its_allowance_exactly(self):
        self.assertIn("crates/a.rs has 3, the ratchet in scripts/ratchets.json allows 2", self.held(3, 2)[0])
        self.assertEqual(self.held(2, 2)[0], "")
        for have in (1, 0):
            self.assertIn(f"crates/a.rs is down from 2 to {have}", self.held(have, 2)[0])

    def test_tighten_lowers_an_allowance_and_never_raises_one(self):
        self.assertEqual(self.held(1, 2, tighten=True), ("", {"comment": {"crates/a.rs": 1}}))
        failures, kept = self.held(3, 2, tighten=True)
        self.assertIn("scripts/ratchets.json is unchanged", failures)
        self.assertEqual(kept, {"comment": {"crates/a.rs": 2}})


if __name__ == "__main__":
    unittest.main()
