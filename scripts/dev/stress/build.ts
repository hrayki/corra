import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { execFileSync } from "node:child_process";

const REPO = path.resolve(import.meta.dirname, "../../..");

export function build(wanted: boolean): string {
  if (wanted) {
    console.log("building corra-hub and corra-runner");
    execFileSync(
      "cargo",
      ["build", "-q", "-p", "corra-hub", "-p", "corra-runner"],
      {
        cwd: REPO,
        stdio: "inherit",
      },
    );
  }
  const meta = JSON.parse(
    execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], {
      cwd: REPO,
      encoding: "utf8",
      maxBuffer: 1 << 28,
    }),
  );
  const bins = fs.mkdtempSync(path.join(os.tmpdir(), "corra-stress-bin."));
  for (const name of ["corra-hub", "corra-runner"])
    execFileSync("strip", [
      "--strip-debug",
      "-o",
      path.join(bins, name),
      path.join(meta.target_directory, "debug", name),
    ]);
  return bins;
}
