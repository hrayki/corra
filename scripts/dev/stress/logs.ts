import fs from "node:fs";
import path from "node:path";

const EXPECTED: RegExp[] = [];

const read = new Map<string, number>();
export const warnings = new Map<string, number>();

const shape = (line: string) =>
  line
    .replace(/^\S+\s+/, "")
    .replace(/[0-9a-f]{8}-[0-9a-f-]{27}/g, "ID")
    .replace(/corra-\w+(-tmp)?-\w{6}/g, "MACHINE")
    .replace(/\d+/g, "N");

export function strange(dir: string): string[] {
  const out: string[] = [];
  for (const name of fs.readdirSync(dir)) {
    if (name === "steps.log") continue;
    const file = path.join(dir, name);
    const from = read.get(file) ?? 0;
    const text = fs.readFileSync(file).subarray(from).toString();
    const end = text.lastIndexOf("\n") + 1;
    read.set(file, from + Buffer.byteLength(text.slice(0, end)));
    for (const line of text.slice(0, end).split("\n")) {
      const clean = line.replace(/\x1b\[[\d;]*m/g, "");
      if (/panicked at|\bERROR\b|RUST_BACKTRACE/.test(clean))
        out.push(`${name}: ${clean.slice(0, 400)}`);
      else if (/\bWARN\b/.test(clean) && !EXPECTED.some((e) => e.test(clean))) {
        const s = `${name.replace(/^corra-.*/, "runner")}: ${shape(clean)}`;
        warnings.set(s, (warnings.get(s) ?? 0) + 1);
      }
    }
  }
  return out;
}
