import importlib.machinery
import importlib.util
import json
import tempfile
import unittest
from collections import defaultdict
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
        return failures, json.loads(guard.RATCHETS.read_text())

    def test_real_waits_are_counted_whatever_form_they_take(self):
        for source in (
            "async fn t() { tokio::time::sleep(Duration::from_secs(1)).await; }",
            "fn t() { std::thread::sleep(Duration::from_millis(5)); }",
            "async fn t() { let mut tick = tokio::time::interval(TICK); }",
            "async fn t() { assert!(tokio::time::timeout(Duration::from_millis(300), rx.recv()).await.is_err()); }",
        ):
            self.assertEqual(self.waits(source), [1], source)

    def test_waits_under_a_stopped_clock_and_long_hang_stops_are_not_counted(self):
        self.assertEqual(self.waits("async fn t() { timeout(Duration::from_secs(5), rx.recv()).await.unwrap(); }"), [])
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

    def test_a_comparison_with_our_own_sentence_is_found_and_one_with_a_vendors_is_not(self):
        self.write("crates/a/src/lib.rs", 'fn f() { bail!("the machine was removed from Corra"); }\n')
        self.write(
            "crates/a/tests/all.rs",
            'fn t() {\n    assert!(e.contains("machine was removed"));\n    assert_eq!(e, "Overloaded, try again later");\n}\n',
        )
        files = [self.root / "crates/a/src/lib.rs", self.root / "crates/a/tests/all.rs"]
        self.assertEqual(guard.scan_rust(files)["own-words"], {"crates/a/tests/all.rs": [2]})

    def test_timers_in_typescript_tests_are_counted_and_mocked_ones_are_not(self):
        source = "mock.timers.enable({ apis: ['setTimeout'] })\nawait new Promise((r) => setTimeout(r, 20))\n"
        self.write("web/tests/a.test.ts", source)
        found = {"test-sleep": {"web/tests/a.test.ts": []}}
        guard.scan_ts_tests("web", found)
        self.assertEqual(found["test-sleep"]["web/tests/a.test.ts"], [2])

    def test_work_awaited_inside_an_optional_call_is_found(self):
        source = "onSaved?.(await save(a))\nonSaved?.(saved)\nonSaved?.(async () => { await save(a) })\n(await load())?.(a)\n"
        self.assertEqual([hit for hit in guard.ts_hits(guard.lex_ts(source, "a.ts"))], [("skipped-await", 1)])

    def untested(self, test, **others):
        self.write("web/src/ui/Trash.tsx", "const op = away ? undefined : { op: 'wake' as const }\ncall({ op: 'empty_trash' })\n")
        self.write("web/src/lib/auth.ts", "export const auth = (op: 'sign_in' | 'sign_out') => call({ op })\n")
        self.write("web/tests/trash.test.ts", test)
        for name, source in others.items():
            self.write(f"web/tests/trash/{name}.ts", source)
        found = defaultdict(lambda: defaultdict(list))
        guard.scan_ops(found)
        return sorted(hit.split()[-1] for hits in found["untested-op"].values() for hit in hits)

    def test_an_operation_no_test_expects_is_found(self):
        every = ["empty_trash", "sign_in", "sign_out", "wake"]
        self.assertEqual(self.untested("test('the bin opens', () => {})"), every)
        for expects in (
            "assert.deepEqual(await sent(page, 'empty_trash'), {})",
            "await refusing(page, 'empty_trash', async (why) => {})",
            "assert.deepEqual(calls, [{ op: 'empty_trash', all: true }])",
            "await page.waitForFunction(() => window.heard.some((c) => c.op === 'empty_trash' && c.all))",
        ):
            self.assertEqual(self.untested(expects), ["sign_in", "sign_out", "wake"], expects)

    def test_a_test_that_plays_the_hub_or_the_app_expects_nothing(self):
        every = ["empty_trash", "sign_in", "sign_out", "wake"]
        for plays in (
            "if (m.op === 'empty_trash' || m.op === 'wake') reply(m)",
            "reply(m.op === 'empty_trash' || m.op === 'wake' ? {} : null)",
            "switch (m.op) { case 'empty_trash': reply(m) }",
            "await conn.call({ op: 'empty_trash' })",
            "await answers(page, 'empty_trash', null)",
            "assert.ok(await unsent(page, 'empty_trash'))",
        ):
            self.assertEqual(self.untested(plays), every, plays)
        mocked = "export const call = (c) => (c.op === 'empty_trash' ? {} : null)\nexport const seen = [{ op: 'wake' }]"
        self.assertEqual(self.untested("test('the bin opens', () => {})", transport=mocked), every)

    def test_a_count_may_not_go_over_its_allowance(self):
        self.assertEqual(len(self.held(3, 2)[0]), 1)
        self.assertEqual(self.held(1, 2)[0], [])

    def test_tighten_lowers_an_allowance_and_never_raises_one(self):
        self.assertEqual(self.held(1, 2, tighten=True), ([], {"comment": {"crates/a.rs": 1}}))
        failures, kept = self.held(3, 2, tighten=True)
        self.assertTrue(failures)
        self.assertEqual(kept, {"comment": {"crates/a.rs": 2}})


if __name__ == "__main__":
    unittest.main()
