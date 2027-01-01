import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";
import type { AgentKind } from "../../../web/src/proto/AgentKind.ts";
import { ABILITIES, type Ability } from "./abilities.ts";
import { AGENTS, Lab } from "./lab.ts";

const REPO = path.resolve(import.meta.dirname, "../../..");
const USAGE = `usage: scripts/agents [--agent NAME]... [--only TEXT] [--no-build] [--keep] [--tools]

Runs every ability in scripts/dev/agents/abilities.ts with the real agents, through a
real hub and runner. The models are scripted, so it needs no account and spends nothing.
  --agent NAME  only this agent: ${AGENTS.join(", ")}
  --only TEXT   only abilities with this in their name
  --no-build    use what's built
  --keep        keep the state folder when all is well
  --tools       print the tools each agent gives its model, to update models.ts`;

function usage(): never {
  console.error(USAGE);
  process.exit(2);
}

const args = {
  agents: [] as AgentKind[],
  only: "",
  build: true,
  keep: false,
  tools: false,
};
const argv = process.argv.slice(2);
while (argv.length) {
  const a = argv.shift();
  if (a === "--agent") {
    const name = argv.shift() as AgentKind;
    if (!AGENTS.includes(name)) usage();
    args.agents.push(name);
  } else if (a === "--only") args.only = argv.shift() ?? usage();
  else if (a === "--no-build") args.build = false;
  else if (a === "--keep") args.keep = true;
  else if (a === "--tools") args.tools = true;
  else usage();
}
const agents = args.agents.length ? args.agents : AGENTS;

if (args.build)
  execFileSync(
    "cargo",
    ["build", "-q", "-p", "corra-hub", "-p", "corra-runner"],
    { cwd: REPO, stdio: "inherit" },
  );
const meta = JSON.parse(
  execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
    cwd: REPO,
    encoding: "utf8",
    maxBuffer: 1 << 28,
  }),
);
const built = (name: string) => path.join(meta.target_directory, "debug", name);

const state = fs.mkdtempSync(path.join(os.homedir(), ".corra-agents."));
const cache = process.env.XDG_CACHE_HOME ?? path.join(os.homedir(), ".cache");
const lab = await Lab.open({
  state,
  bins: { hub: built("corra-hub"), runner: built("corra-runner") },
  installs: path.join(cache, "corra-agents"),
});

const AT_ONCE = os.availableParallelism() < 8 ? 2 : 4;
const broken: string[] = [];

async function one(agent: AgentKind, a: Ability) {
  const why = a.without?.[agent];
  if (why) return console.log(`  -  ${agent}: ${a.name}: ${why}`);
  const began = Date.now();
  const took = () => `${((Date.now() - began) / 1000).toFixed(1)} s`;
  const own = lab.aside();
  try {
    await a.run(own, agent);
    console.log(`  ok ${agent}: ${a.name} (${took()})`);
  } catch (e) {
    const said = (e instanceof Error ? e.message : String(e))
      .replace(/\s+/g, " ")
      .slice(0, 300);
    broken.push(`${agent}: ${a.name}`);
    console.log(`  NO ${agent}: ${a.name} (${took()}): ${said}`);
  } finally {
    await own.done();
  }
}

const wanted = ABILITIES.filter((a) => a.name.includes(args.only));

async function check(agent: AgentKind) {
  const left = wanted.filter((a) => !a.alone);
  const lane = async () => {
    for (let a = left.shift(); a; a = left.shift()) await one(agent, a);
  };
  await Promise.all(Array.from({ length: AT_ONCE }, lane));
}

for (const sig of ["SIGINT", "SIGTERM"] as const)
  process.once(sig, () => void lab.close().finally(() => process.exit(1)));

try {
  await Promise.all(agents.map(check));
  for (const a of wanted.filter((x) => x.alone))
    for (const agent of agents) await one(agent, a);
  if (args.tools)
    for (const [name, takes] of lab.models.tools)
      console.log(`${name}(${takes})`);
} finally {
  await lab.close();
}
if (broken.length || args.keep) console.log(`state kept in ${state}`);
else fs.rmSync(state, { recursive: true, force: true });
console.log(
  broken.length ? `\n${broken.length} broken` : "\nevery ability works",
);
process.exit(broken.length ? 1 : 0);
