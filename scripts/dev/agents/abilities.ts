import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import type { AgentKind } from "../../../web/src/proto/AgentKind.ts";
import type { Access } from "../../../web/src/proto/Access.ts";
import type { BackgroundWork } from "../../../web/src/proto/BackgroundWork.ts";
import { toolSummary } from "../../../web/src/lib/steps.ts";
import { DEVICE_CODE } from "./issuer.ts";
import {
  type Lab,
  COMPACTS_AT,
  SKILL,
  STRIPES,
  type Talk,
  running,
  until,
} from "./lab.ts";

export type Ability = {
  name: string;
  alone?: true;
  without?: Partial<Record<AgentKind, string>>;
  run: (lab: Lab, agent: AgentKind) => Promise<void>;
};

const RED =
  "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR42mM4YSOCFTEMLQkAh11GAShFWoUAAAAASUVORK5CYII=";

let seconds = 100_000 + process.pid * 100;
const nap = () => `sleep ${++seconds}`;

const mode = (lab: Lab, agent: AgentKind, ...wanted: Access[]): string => {
  const { modes, default_mode } = lab.harness(agent);
  const fits = modes.filter(
    (m) => m.access && wanted.includes(m.access) && m.id !== "plan",
  );
  const pick = fits.find((m) => m.id === default_mode) ?? fits[0];
  assert.ok(pick, `${agent} has no mode with ${wanted.join(" or ")} access`);
  return pick.id;
};

const free = (lab: Lab, agent: AgentKind) => ({
  permission_mode: mode(lab, agent, "full"),
});

const rows = (t: Talk, name: string) =>
  t.events.flatMap((e) =>
    (e.kind === "item_started" || e.kind === "item_completed") &&
    e.item.type === "tool_call" &&
    e.item.name === name
      ? [{ ...e.item, ended: e.kind === "item_completed", turn: e.turn }]
      : [],
  );

const commandOf = (t: Talk, w: BackgroundWork) =>
  until("its row is there", () => {
    const row = rows(t, "Bash").find((r) => r.id === w.id);
    return (row?.input as { command: string } | undefined)?.command;
  });

const working = (t: Talk, kind: "agent" | "command", n: number) =>
  until(
    `${n} ${kind}s run in the background`,
    () => {
      const now = t.work.filter((w) => w.kind === kind);
      return now.length === n && now;
    },
    () => `, now ${JSON.stringify(t.work)}`,
  );
const given = (request: string) =>
  request.includes(STRIPES) ||
  request.includes(`/${SKILL} is a [Slash Command]`);

const row = (t: Talk, name: string) =>
  until(`a ${name} step ends`, () =>
    rows(t, name).findLast((r) => r.ended && !r.parent),
  );

const picturesIn = async (lab: Lab, t: Talk, step: string) => {
  const seq = t.events.findLast(
    (e) => e.kind === "item_completed" && e.item.id === step,
  )?.seq;
  assert.ok(seq, "the step ended");
  const opened = await lab.app.call({ op: "event_detail", thread: t.id, seq });
  assert.ok(opened.kind === "item_completed");
  assert.ok(opened.item.type === "tool_call");
  return (opened.item.output?.images ?? []).map((i) => i.type);
};

const ready = async (lab: Lab, agent: AgentKind) => {
  const t = await lab.talk(agent, {}, "say Ready.");
  await t.over();
  return t;
};

const kidDone = (t: Talk) =>
  until("the subagent reports", () =>
    t.events.find(
      (e) => e.kind === "item_completed" && e.item.type === "task_result",
    ),
  );

const compactions = (t: Talk) => {
  const shown = t.events.flatMap((e) =>
    e.kind === "item_completed" && e.item.type === "compaction" ? [e.item] : [],
  );
  return [...new Map(shown.map((c) => [c.id, c])).values()];
};

export const ABILITIES: Ability[] = [
  {
    name: "answers and remembers",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "remember APPLE",
        "say Hello.",
      );
      await t.over();
      assert.equal(t.said(), "Hello.");
      assert.match(await t.say("recall"), /APPLE/);
    },
  },
  {
    name: "shows a command left running, and stops just that one",
    run: async (lab, agent) => {
      const [one, two] = [nap(), nap()];
      const t = await lab.talk(
        agent,
        free(lab, agent),
        `leave ${one}`,
        `leave ${two}`,
        "say Left them.",
      );
      const both = await working(t, "command", 2);
      assert.deepEqual([running(one), running(two)], [1, 1]);
      const commands = await Promise.all(both.map((w) => commandOf(t, w)));
      const first = both[commands.findIndex((c) => c.includes(one))];
      assert.ok(first, `one of them is ${one}: ${JSON.stringify(both)}`);
      await t.stopTask(first.id);
      await until("the first one ends", () => running(one) === 0);
      const left = await working(t, "command", 1);
      assert.ok((await commandOf(t, left[0])).includes(two));
      assert.equal(running(two), 1);
      await until("its row ends", () =>
        rows(t, "Bash").some((r) => r.id === first.id && r.ended),
      );
      await t.stopTask(left[0].id);
      await working(t, "command", 0);
      await until("the second one ends", () => running(two) === 0);
    },
  },
  {
    name: "ends the command it waits for when you stop it",
    run: async (lab, agent) => {
      const cmd = nap();
      const t = await lab.talk(
        agent,
        free(lab, agent),
        `run ${cmd}`,
        "say Waited.",
      );
      await until("it runs", () => running(cmd) === 1);
      await lab.app.stop(t.id);
      const end = await t.over();
      assert.equal(end.outcome, "interrupted");
      await until("the command ends", () => running(cmd) === 0);
      assert.equal(await t.say("say Still here."), "Still here.");
    },
  },
  {
    name: "shows a command a subagent left running, and stops it",
    run: async (lab, agent) => {
      const cmd = nap();
      const t = await lab.talk(
        agent,
        free(lab, agent),
        `agent Kid | leave ${cmd} ; say Kid left it.`,
        "say Sent the kid.",
      );
      const [w] = await working(t, "command", 1);
      assert.ok((await commandOf(t, w)).includes(cmd));
      await t.stopTask(w.id);
      await until("it ends", () => running(cmd) === 0);
      await working(t, "command", 0);
    },
  },
  {
    name: "stops one subagent and leaves the other",
    run: async (lab, agent) => {
      const [one, two] = [nap(), nap()];
      const t = await lab.talk(
        agent,
        free(lab, agent),
        `agent First | run ${one}`,
        `agent Second | run ${two}`,
        "say Sent both.",
      );
      await until("both work", () => running(one) && running(two));
      const kids = await working(t, "agent", 2);
      const sent = rows(t, "Agent");
      const first = kids.find((k) => {
        const row = sent.find((r) => r.id === k.id);
        return (
          JSON.stringify(row?.input ?? {}).includes(one) || k.label === "First"
        );
      });
      await t.stopTask((first ?? kids[0]).id);
      await until("one stops", () => running(one) + running(two) === 1);
      await working(t, "agent", 1);
      await lab.app.stop(t.id);
      for (const k of t.work) await t.stopTask(k.id);
      await until("the other stops", () => running(one) + running(two) === 0);
    },
  },
  {
    name: "rewinds the conversation and the files",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "remember APPLE",
        "say One.",
      );
      await t.over();
      const file = path.join(lab.notes(agent), "two.txt");
      await t.say("remember BANANA", `write ${file} two`, "say Two.");
      assert.ok(fs.existsSync(file), "the file was written");
      await t.say("remember CHERRY", "say Three.");
      await lab.app.call({
        op: "rewind_thread",
        thread: t.id,
        turn: t.turns[1],
      });
      const said = await t.say("recall");
      assert.match(said, /APPLE/);
      assert.doesNotMatch(said, /BANANA|CHERRY/);
      assert.ok(!fs.existsSync(file), "the file is gone again");
      await t.say("remember DATE", "say Four.");
      const later = await t.say("recall");
      assert.match(later, /APPLE DATE/);
    },
  },
  {
    name: "forks from an earlier message",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "remember APPLE",
        "say One.",
      );
      await t.over();
      await t.say("remember BANANA", "say Two.");
      await t.say("remember CHERRY", "say Three.");
      const fork = await lab.fork(t, t.turns[1]);
      const said = await fork.say("recall");
      assert.match(said, /APPLE BANANA/);
      assert.doesNotMatch(said, /CHERRY/);
      assert.match(await t.say("recall"), /APPLE BANANA CHERRY/);
    },
  },
  {
    name: "compacts when asked, and shows it",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "remember APPLE",
        "say One.",
      );
      await t.over();
      await t.say("remember BANANA", "say Two.");
      const { command } = lab.harness(agent).compaction;
      assert.ok(command, "it has a command to compact");
      await t.send(command);
      await t.over();
      assert.match(await t.say("remember CHERRY", "recall"), /CHERRY/);
      const [asked, ...more] = compactions(t);
      assert.equal(more.length, 0);
      assert.equal(asked.error, undefined);
      assert.ok(asked.pre_tokens, "it says how full it was");
      assert.ok(asked.duration_ms, "it says how long it took");
    },
  },
  {
    name: "compacts by itself at the size you picked, and shows it",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "remember APPLE",
        `fill ${COMPACTS_AT / 2}`,
      );
      await t.over();
      await t.say("remember BANANA", "say Two.");
      assert.equal(compactions(t).length, 0);
      await t.say("remember CHERRY", `fill ${COMPACTS_AT + 1000}`);
      await t.say("remember DATE", "say Four.");
      await until("it compacts", () => compactions(t).length);
      const [auto, ...more] = compactions(t);
      assert.equal(auto.trigger, "auto");
      assert.equal(more.length, 0);
      assert.equal(auto.error, undefined);
      assert.ok(auto.pre_tokens && auto.post_tokens, "it says both sizes");
      assert.ok(auto.post_tokens < auto.pre_tokens);
    },
  },
  {
    name: "asks before a command, and takes no for an answer",
    run: async (lab, agent) => {
      const file = path.join(lab.home, `${agent}-asked.txt`);
      const t = await lab.talk(
        agent,
        { permission_mode: mode(lab, agent, "read") },
        "say Ready.",
      );
      await t.over();
      await t.send(`do: ask echo ran > ${file}\ndo: say Tried.`);
      const ask = await until("it asks", () => t.asks()[0]);
      assert.equal(ask.request.type, "tool_approval");
      await t.answer(ask.id, { type: "deny" });
      await t.over();
      assert.ok(!fs.existsSync(file), "it didn't run");
      assert.equal((await row(t, "Bash")).status, "denied");
      await t.send(`do: ask echo ran > ${file}\ndo: say Tried again.`);
      const again = await until("it asks again", () => t.asks()[0]);
      await t.answer(again.id, { type: "allow", always: false });
      await t.over();
      assert.ok(fs.existsSync(file), "it ran once allowed");
    },
  },
  {
    name: "shows the picture it reads",
    run: async (lab, agent) => {
      const file = path.join(lab.notes(agent), "red.png");
      fs.writeFileSync(file, Buffer.from(RED, "base64"));
      const t = await lab.talk(agent, {}, "say Ready.");
      await t.over();
      await t.say(`look ${file}`, "say Seen.");
      const read = await row(t, "Read");
      assert.deepEqual(await picturesIn(lab, t, read.id), ["stored_image"]);
    },
  },
  {
    name: "shows the picture another tool gives back",
    run: async (lab, agent) => {
      const t = await ready(lab, agent);
      await t.say("shots take_screenshot", "say Seen.");
      const shot = t.events.findLast(
        (e) =>
          e.kind === "item_completed" &&
          e.item.type === "tool_call" &&
          ["shots.take_screenshot", "Script"].includes(e.item.name) &&
          !e.item.parent,
      );
      assert.ok(shot?.kind === "item_completed");
      const seen = await picturesIn(lab, t, shot.item.id);
      assert.deepEqual(seen, ["stored_image"]);
    },
  },
  {
    name: "shows what a subagent sees, thinks and spends",
    run: async (lab, agent) => {
      const file = path.join(lab.notes(agent), "kid.png");
      fs.writeFileSync(file, Buffer.from(RED, "base64"));
      const t = await ready(lab, agent);
      await t.say(
        `agent Kid | look ${file} ; think I ponder. ~ Kid is done.`,
        "say Sent the kid.",
      );
      await kidDone(t);
      const kid = await until("its picture shows", () =>
        rows(t, "Read").find((r) => r.ended && r.parent),
      );
      assert.deepEqual(await picturesIn(lab, t, kid.id), ["stored_image"]);
      const under = t.events.flatMap((e) =>
        e.kind === "item_completed" && e.item.parent ? [e.item] : [],
      );
      assert.ok(
        under.some((i) => i.type === "reasoning" && i.text === "I ponder."),
        "its thinking shows",
      );
      const info = await until("it says what it spent", () =>
        t.events
          .flatMap((e) =>
            e.kind === "item_completed" && e.item.type === "agent_info"
              ? [e.item]
              : [],
          )
          .findLast((i) => i.tokens),
      );
      assert.ok(info.model, "it says which model it ran");
    },
  },
  {
    name: "marks the command that fails, and only that",
    run: async (lab, agent) => {
      const t = await ready(lab, agent);
      await t.say("run echo fine", "say Ran.");
      assert.equal((await row(t, "Bash")).status, "completed");
      await t.say("run echo broken; exit 3", "say Failed.");
      const failed = await row(t, "Bash");
      assert.equal(failed.status, "failed");
      assert.match(JSON.stringify(failed.output), /broken/);
      assert.match(JSON.stringify(failed.output), /\b3\b/);
    },
  },
  {
    name: "says which file it wrote and which it edited",
    run: async (lab, agent) => {
      const file = path.join(lab.notes(agent), "words.txt");
      const t = await ready(lab, agent);
      await t.say(`write ${file} one`, "say Wrote it.");
      const file_path = (r: { input: unknown }) =>
        (r.input as { file_path: string }).file_path;
      assert.equal(file_path(await row(t, "Write")), file);
      await t.say(`look ${file}`, `edit ${file} one two`, "say Edited it.");
      assert.equal(file_path(await row(t, "Edit")), file);
      assert.equal(fs.readFileSync(file, "utf8").trim(), "two");
    },
  },
  {
    name: "fails the turn when its model does, not when it says so",
    run: async (lab, agent) => {
      const t = await lab.talk(agent, {}, "refuse The request is broken.");
      const fails = async (nth: number) => {
        const end = await until("the turn ends", () => t.ends[nth]);
        assert.equal(end.outcome, "failed");
        assert.match(end.error ?? "", /The request is broken/);
        await until("the thread shows it", () => t.status() === "error");
        t.known();
      };
      await fails(0);
      assert.equal(await t.say("say ⚠ Mind the gap."), "⚠ Mind the gap.");
      await t.send("do: run echo fine\ndo: refuse The request is broken.");
      await fails(2);
      assert.equal(await t.say("say Back."), "Back.");
    },
  },
  {
    name: "says when an OpenCode Go limit resets",
    alone: true,
    without: {
      antigravity: "can't run on OpenCode Go",
      claude: "can't run on OpenCode Go",
      codex: "can't run on OpenCode Go",
      grok: "can't run on OpenCode Go",
    },
    run: async (lab, agent) => {
      const resets = "2099-01-05T00:00:00.000Z";
      const t = await lab.talk(agent, {}, `go limit ${resets}`);
      const end = await until("the turn ends", () => t.ends[0]);
      assert.equal(end.outcome, "failed");
      assert.match(end.error ?? "", /OpenCode Go weekly usage limit reached/);
      assert.equal(Number(end.resets_at), Date.parse(resets));
    },
  },
  {
    name: "asks you what a tool of yours wants to know",
    without: { antigravity: "answers it with no by itself, without a word" },
    run: async (lab, agent) => {
      const t = await lab.talk(agent, {}, "shots ask_person", "say Asked.");
      const ask = await until("it asks", () => t.asks()[0]);
      assert.ok(ask.request.type === "question");
      const [q] = ask.request.questions;
      assert.match(`${q.header} ${q.question}`, /Which city.*look up/);
      const before = lab.models.asked.length;
      await t.answer(ask.id, { type: "answers", answers: [["Paris"]] });
      await t.over();
      assert.ok(
        lab.models.asked
          .slice(before)
          .some((a) => /They said .*Paris/.test(a.seen.whole)),
        "the tool got the answer",
      );
    },
  },
  {
    name: "stops asking once you pick the mode that never asks",
    run: async (lab, agent) => {
      const file = path.join(lab.home, `${agent}-switched.txt`);
      const t = await lab.talk(
        agent,
        { permission_mode: mode(lab, agent, "read") },
        `ask echo ran > ${file}`,
        "say Did it.",
      );
      await until("it asks", () => t.asks()[0]);
      await lab.app.call({
        op: "update_thread",
        thread: t.id,
        settings: { permission_mode: lab.harness(agent).default_mode },
      });
      await t.over();
      assert.ok(fs.existsSync(file), "it ran without an answer");
      assert.equal(t.asks().length, 0);
    },
  },
  {
    name: "says how a crash ended it, and goes on after",
    run: async (lab, agent) => {
      const cmd = nap();
      const t = await lab.talk(agent, {}, "remember APPLE", "say One.");
      await t.over();
      await t.send(`do: run ${cmd}`);
      await until("its step shows", () =>
        rows(t, "Bash").some((r) => JSON.stringify(r.input).includes(cmd)),
      );
      await until("it runs", () => running(cmd) === 1);
      lab.killAgentOf(cmd);
      const end = await until("the turn ends", () => t.ends[1]);
      assert.equal(end.outcome, "failed");
      assert.match(end.error ?? "", /ended with/);
      assert.equal((await row(t, "Bash")).status, "failed");
      await until("the thread shows it", () => t.status() === "error");
      t.known();
      assert.match(await t.say("recall"), /APPLE/);
    },
  },
  {
    name: "knows Corra's tools by name, and looks one up to use it",
    run: async (lab, agent) => {
      const before = lab.models.asked.length;
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "find usage_limits",
        "corra usage_limits",
        `say ${agent} used it.`,
      );
      await t.over();
      const [started, found, used] = lab.models.asked
        .slice(before)
        .map((a) => a.seen.whole)
        .filter((w) => w.includes(`do: say ${agent} used it.`))
        .filter((w) => w.includes("Corra's tools, all of them by name"));
      const definition = /Read the usage limits of this thread's agent/;
      assert.match(started, /: usage_limits/);
      assert.doesNotMatch(started, definition);
      assert.match(found, definition);
      assert.match(used, /Corra has no reading of its limits/);
    },
  },
  {
    name: "says how full the context is from the first reply on",
    run: async (lab, agent) => {
      const t = await lab.talk(agent, {}, "say Hello.");
      await t.over();
      await until("the meter shows both", () => {
        const now = t.context();
        return now?.used_tokens && now.window_tokens;
      });
    },
  },
  {
    name: "shows that it waits",
    without: { opencode: "has no tool to wait with" },
    run: async (lab, agent) => {
      const t = await lab.talk(agent, {}, "wait 60", "say Waiting.");
      const wait = await until("the wait shows", () =>
        t.work.find((w) => w.kind === "wait"),
      );
      assert.ok((wait.until ?? 0) > Date.now(), "it says until when");
      await lab.app.stop(t.id);
    },
  },
  {
    name: "never asks in a new thread",
    run: async (lab, agent) => {
      const t = await lab.talk(agent, {}, "say Ready.");
      await t.over();
      const [gone, hook] = ["gone", ".git/hooks/pre-commit"].map((f) =>
        path.join(lab.notes(agent), f),
      );
      fs.mkdirSync(gone);
      await t.say(
        `run D=${gone}; for i in 1 2; do rm -rf "$D"; done; (cd / && bash -c "rm -rf $D/$NOTHING") ; echo hi > ${hook}`,
        "say Done.",
      );
      const asked = t.events.filter((e) => e.kind === "request");
      assert.deepEqual(asked, []);
      assert.ok(!fs.existsSync(gone), "it deleted");
      assert.ok(fs.existsSync(hook), "it wrote where others would ask");
    },
  },
  {
    name: "edits files without asking, and asks for commands",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        { permission_mode: mode(lab, agent, "edits") },
        "say Ready.",
      );
      await t.over();
      const wrote = path.join(lab.notes(agent), "wrote.txt");
      const ran = path.join(lab.home, `${agent}-ran.txt`);
      await t.say(`write ${wrote} hi`, "say Wrote it.");
      assert.ok(fs.existsSync(wrote), "it wrote without asking");
      await t.send(`do: ask echo ran > ${ran}\ndo: say Ran it.`);
      const ask = await until("it asks for the command", () => t.asks()[0]);
      await t.answer(ask.id, { type: "deny" });
      await t.over();
      assert.ok(!fs.existsSync(ran), "the command didn't run");
    },
  },
  {
    name: "offers your skills as commands, and follows them",
    run: async (lab, agent) => {
      const t = await lab.talk(agent, free(lab, agent), "say Ready.");
      await t.over();
      await until("the skill is offered", () =>
        t.events.some(
          (e) => e.kind === "session" && e.slash_commands.includes(SKILL),
        ),
      );
      const before = lab.models.asked.length;
      await t.send(`/${SKILL} please`);
      await t.over();
      assert.ok(
        lab.models.asked.slice(before).some((a) => given(a.seen.whole)),
        "the model got the skill's text",
      );
    },
  },
  {
    name: "asks you a question and hears your answer",
    run: async (lab, agent) => {
      const t = await lab.talk(
        agent,
        free(lab, agent),
        "wonder Which colour? | Red | Blue",
        "say Asked.",
      );
      const ask = await until("it asks", () => t.asks()[0]);
      assert.ok(ask.request.type === "question");
      const [q] = ask.request.questions;
      assert.equal(q.question, "Which colour?");
      assert.deepEqual(
        q.options.map((o) => o.label),
        ["Red", "Blue"],
      );
      const before = lab.models.asked.length;
      await t.answer(ask.id, { type: "answers", answers: [["Blue"]] });
      await t.over();
      await until("the model hears the answer", () =>
        lab.models.asked
          .slice(before)
          .some((a) => /Which colour\?[^]*Blue/.test(a.seen.whole)),
      );
      assert.equal(t.asks().length, 0);
    },
  },
  {
    name: "runs on the plan you signed in to on the hub, never on a key",
    alone: true,
    without: {
      antigravity: "signs in to Google on each machine",
      claude: "takes its plan's token in Settings",
      opencode: "has no plan to sign in to on the hub",
    },
    run: async (lab, agent) => {
      const asks = await lab.signInToPlan(agent);
      assert.equal(asks.code, DEVICE_CODE);
      const before = lab.models.asked.length;
      const t = await lab.talk(agent, {}, "remember APPLE", "say Hello.");
      await t.over();
      assert.match(await t.say("recall"), /APPLE/);
      const bearers = lab.models.asked.slice(before).map((a) => a.bearer);
      assert.ok(bearers.length, "the model was asked");
      assert.ok(
        bearers.every((b) => b.split(".").length === 3),
        `every request carries the plan's token: ${bearers}`,
      );
      await lab.app.call({ op: "plan_sign_out", agent });
    },
  },
  {
    name: "names every step it took in words",
    alone: true,
    run: async (lab, agent) => {
      const raw = lab
        .stepsOf(agent)
        .map(({ name, input }) => toolSummary(name, input).verb)
        .filter((verb) => !/^[A-Z][a-z]+( |$)|^shots: /.test(verb));
      assert.deepEqual([...new Set(raw)], []);
    },
  },
  {
    name: "signs in from a thread on a computer of your own",
    alone: true,
    without: {
      antigravity: "Google's sign-in page can't be scripted",
      claude: "Anthropic's sign-in page can't be scripted",
      grok: "signs in on the hub",
      opencode: "runs its free models without a sign-in",
    },
    run: async (lab, agent) => {
      await lab.useHubLogins(false);
      const t = await lab.talk(agent, {}, "remember APPLE", "say Hello.");
      const ask = await until("it asks to sign in", () => t.asks()[0]);
      assert.ok(ask.request.type === "hub_action");
      const asks = ask.request.input as Record<string, unknown>;
      assert.equal(asks.code, DEVICE_CODE);
      assert.ok(String(asks.url).startsWith(lab.issuer.url));
      lab.issuer.allowed = true;
      await t.over();
      assert.equal(t.said(), "Hello.");
      assert.equal(t.asks().length, 0);
      assert.match(await t.say("recall"), /APPLE/);
    },
  },
];
