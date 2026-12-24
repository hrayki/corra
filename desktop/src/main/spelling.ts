import fs from "node:fs";
import path from "node:path";
import type { Session } from "electron";

const FILE = /^(.+?)-\d+-\d+\.bdic$/;

function dictionaries(dir: string): string[] {
  try {
    return fs.readdirSync(dir).filter((f) => FILE.test(f));
  } catch {
    return [];
  }
}

export function placeDictionaries(from: string, userData: string): void {
  const to = path.join(userData, "Dictionaries");
  for (const file of dictionaries(from)) {
    const target = path.join(to, file);
    if (fs.existsSync(target)) continue;
    fs.mkdirSync(to, { recursive: true });
    fs.copyFileSync(path.join(from, file), `${target}.part`);
    fs.renameSync(`${target}.part`, target);
  }
}

export function checkSpellingOffline(
  ses: Pick<
    Session,
    | "getSpellCheckerLanguages"
    | "setSpellCheckerLanguages"
    | "setSpellCheckerEnabled"
  >,
  userData: string,
): void {
  const here = new Set(
    dictionaries(path.join(userData, "Dictionaries")).map((f) =>
      f.replace(FILE, "$1"),
    ),
  );
  const languages = ses.getSpellCheckerLanguages().filter((l) => here.has(l));
  ses.setSpellCheckerLanguages(languages);
  ses.setSpellCheckerEnabled(languages.length > 0);
}
