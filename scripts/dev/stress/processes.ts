import fs from "node:fs";

export const why = (e: unknown) =>
  (e instanceof Error ? e.message : String(e)).slice(0, 300);

export const sleep = (ms: number) =>
  new Promise<void>((r) => setTimeout(r, ms));

export function pids(): number[] {
  return fs
    .readdirSync("/proc")
    .filter((n) => /^\d+$/.test(n))
    .map(Number);
}

function read(path: string): string {
  try {
    return fs.readFileSync(path, "utf8");
  } catch {
    return "";
  }
}

type Stat = { state: string; parent: number; started: string };

function stat(pid: number): Stat | null {
  const raw = read(`/proc/${pid}/stat`);
  const rest = raw.slice(raw.lastIndexOf(")") + 2).split(" ");
  if (rest.length < 20) return null;
  return { state: rest[0], parent: Number(rest[1]), started: rest[19] };
}

export const parentOf = (pid: number) => stat(pid)?.parent ?? 0;

export function withEnv(name: string, value: string): number[] {
  const want = `${name}=${value}`;
  const found = new Set<number>();
  const parents = new Map<number, number>();
  for (const pid of pids()) {
    const s = stat(pid);
    if (!s || s.state === "Z") continue;
    parents.set(pid, s.parent);
    if (read(`/proc/${pid}/environ`).split("\0").includes(want)) found.add(pid);
  }
  let grew = true;
  while (grew) {
    grew = false;
    for (const [pid, parent] of parents)
      if (!found.has(pid) && found.has(parent)) {
        found.add(pid);
        grew = true;
      }
  }
  found.delete(process.pid);
  return [...found].sort((a, b) => a - b);
}

export function signal(pid: number, sig: NodeJS.Signals): boolean {
  try {
    process.kill(pid, sig);
    return true;
  } catch {
    return false;
  }
}

export async function gone(find: () => number[], within = 10_000) {
  const until = Date.now() + within;
  for (;;) {
    const left = find();
    if (!left.length) return;
    if (Date.now() > until)
      throw new Error(
        `processes would not go: ${left.map((p) => `${p} ${commandOf(p)}`).join("; ")}`,
      );
    await sleep(20);
  }
}

export async function killAll(find: () => number[]) {
  await gone(() => {
    const found = find();
    for (const pid of found) signal(pid, "SIGKILL");
    return found;
  });
}

export function freezeAll(find: () => number[]) {
  for (let pass = 0; pass < 20; pass++) {
    const moving = find().filter((p) => stat(p)?.state !== "T");
    if (!moving.length) return;
    for (const pid of moving) signal(pid, "SIGSTOP");
  }
}

export function thawAll(find: () => number[]) {
  for (const pid of find()) signal(pid, "SIGCONT");
}

export const isFrozen = (pid: number) => stat(pid)?.state === "T";

export const commandOf = (pid: number, most = 160) =>
  read(`/proc/${pid}/cmdline`).split("\0").join(" ").trim().slice(0, most);

export const describe = (pid: number) =>
  `${pid} ${stat(pid)?.state ?? "gone"} ${commandOf(pid, 400)}`;

export type Measure = {
  pid: number;
  started: string;
  rss: number;
  files: number;
  tasks: number;
};

export function measure(pid: number): Measure | null {
  const s = stat(pid);
  if (!s) return null;
  const status = read(`/proc/${pid}/status`);
  const count = (dir: string) => {
    try {
      return fs.readdirSync(`/proc/${pid}/${dir}`).length;
    } catch {
      return 0;
    }
  };
  const anon = /^RssAnon:\s+(\d+)/m.exec(status);
  return {
    pid,
    started: s.started,
    rss: Math.round(Number(anon?.[1] ?? 0) / 1024),
    files: count("fd"),
    tasks: count("task"),
  };
}

export function freeMemory(): number {
  const found = /^MemAvailable:\s+(\d+)/m.exec(read("/proc/meminfo"));
  return Math.round(Number(found?.[1] ?? 0) / 1024);
}
