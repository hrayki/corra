import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import type { OmarchyTheme } from "../src/shared/bridge.ts";
import {
  OmarchyWatcher,
  omarchyFolders,
  readOmarchyTheme,
  type RunCommand,
} from "../src/main/omarchy.ts";

type FakeHome = {
  home: string;
  stateHome: string;
  omarchy4: string;
  omarchy3: string;
};

function makeHome(): FakeHome {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "corra-omarchy-"));
  const stateHome = path.join(home, ".local", "state");
  return {
    home,
    stateHome,
    omarchy4: path.join(stateHome, "omarchy", "current"),
    omarchy3: path.join(home, ".config", "omarchy", "current"),
  };
}

async function withHome(fn: (h: FakeHome) => Promise<void>): Promise<void> {
  const h = makeHome();
  try {
    await fn(h);
  } finally {
    fs.rmSync(h.home, { recursive: true, force: true });
  }
}

function writeTheme(
  current: string,
  opts: {
    name?: string;
    colors: string;
    files?: Record<string, string>;
  },
): void {
  const theme = path.join(current, "theme");
  fs.mkdirSync(theme, { recursive: true });
  fs.writeFileSync(path.join(theme, "colors.toml"), opts.colors);
  if (opts.name !== undefined) {
    fs.writeFileSync(path.join(current, "theme.name"), opts.name);
  }
  for (const [file, content] of Object.entries(opts.files ?? {})) {
    fs.mkdirSync(path.dirname(path.join(theme, file)), { recursive: true });
    fs.writeFileSync(path.join(theme, file), content);
  }
}

function runWith(output: {
  font?: string | null;
  rounding?: string | null;
  calls?: string[];
}): RunCommand {
  return async (cmd, args) => {
    output.calls?.push(`${cmd} ${args.join(" ")}`);
    if (cmd === "fc-match") return output.font ?? null;
    if (cmd === "hyprctl") return output.rounding ?? null;
    return null;
  };
}

async function modeFor(
  colors: string,
  lightMode = false,
): Promise<OmarchyTheme["mode"] | null> {
  const h = makeHome();
  try {
    writeTheme(h.omarchy4, {
      colors,
      files: lightMode ? { "light.mode": "" } : {},
    });
    const theme = await readOmarchyTheme({
      home: h.home,
      stateHome: h.stateHome,
      platform: "linux",
      run: async () => null,
    });
    return theme?.mode ?? null;
  } finally {
    fs.rmSync(h.home, { recursive: true, force: true });
  }
}

test("an Omarchy 4 theme gives its name, mode, colours, font and rounding and beats Omarchy 3", async () => {
  await withHome(async (h) => {
    writeTheme(h.omarchy4, {
      name: "  Tokyo Night\n",
      colors: [
        'mode = "dark"',
        'accent = "#7aa2f7"',
        'background = "#1a1b26"',
        'foreground = "#a9b1d6"',
      ].join("\n"),
    });
    writeTheme(h.omarchy3, {
      name: "Old Theme\n",
      colors: 'mode = "light"\nbackground = "#ffffff"\n',
    });
    const calls: string[] = [];
    const theme = await readOmarchyTheme({
      home: h.home,
      stateHome: h.stateHome,
      platform: "linux",
      run: runWith({
        font: "  JetBrainsMono Nerd Font , JetBrainsMono\n",
        rounding: '{"option":"decoration:rounding","int":8,"set":true}',
        calls,
      }),
    });
    assert.deepEqual(theme, {
      name: "Tokyo Night",
      mode: "dark",
      colors: {
        accent: "#7aa2f7",
        background: "#1a1b26",
        foreground: "#a9b1d6",
      },
      font: "JetBrainsMono Nerd Font",
      rounding: 8,
    });
    assert.deepEqual(calls.sort(), [
      "fc-match monospace -f %{family}",
      "hyprctl getoption decoration:rounding -j",
    ]);
  });
});

test("an Omarchy 3 theme is read when Omarchy 4 has none", async () => {
  await withHome(async (h) => {
    writeTheme(h.omarchy3, {
      name: "Gruvbox\n",
      colors: 'mode = "light"\nbackground = "#fbf1c7"\n',
    });
    const theme = await readOmarchyTheme({
      home: h.home,
      stateHome: h.stateHome,
      platform: "linux",
      run: runWith({
        font: "Iosevka\n",
        rounding: '{"option":"decoration:rounding","int":0,"set":true}',
      }),
    });
    assert.deepEqual(theme, {
      name: "Gruvbox",
      mode: "light",
      colors: { background: "#fbf1c7" },
      font: "Iosevka",
      rounding: 0,
    });
  });
});

test("mode takes the mode key, then theme_type, then light.mode, then background brightness", async () => {
  assert.equal(
    await modeFor(
      'mode = "dark"\ntheme_type = "light"\nbackground = "#ffffff"\n',
      true,
    ),
    "dark",
  );
  assert.equal(
    await modeFor('theme_type = "dark"\nbackground = "#ffffff"\n', true),
    "dark",
  );
  assert.equal(await modeFor('background = "#000000"\n', true), "light");
  assert.equal(await modeFor('background = "#ffffff"\n'), "light");
  assert.equal(await modeFor('background = "#000000"\n'), "dark");
  assert.equal(await modeFor('background = "#7f7f7f"\n'), "dark");
  assert.equal(await modeFor('background = "#808080"\n'), "light");
});

test("colours use canonical legacy names, expand short hex, drop alpha and skip non-colours", async () => {
  await withHome(async (h) => {
    writeTheme(h.omarchy4, {
      colors: [
        "# leading comment",
        'mode = "dark"',
        'bg = "#ff0000"',
        'background = "#112233"',
        'foreground = "#445566"',
        'fg = "#778899"',
        'accent = "#7AA2F7" # accent # comment',
        'selection = "#292e42"',
        'dark_bg = "#11223344"',
        'lighter_bg = "#def"',
        'darker_bg = "#AbC"',
        'not_a_color = "tomato"',
        'border = "#1234"',
        "",
      ].join("\n"),
    });
    const theme = await readOmarchyTheme({
      home: h.home,
      stateHome: h.stateHome,
      platform: "linux",
      run: async () => null,
    });
    assert.deepEqual(theme?.colors, {
      background: "#112233",
      foreground: "#445566",
      accent: "#7aa2f7",
      selection: "#292e42",
      dark_background: "#112233",
      lighter_background: "#ddeeff",
      darker_background: "#aabbcc",
    });
  });
});

test("no Omarchy theme, or a platform other than Linux, gives null without running commands", async () => {
  await withHome(async (h) => {
    let calls = 0;
    const run: RunCommand = async () => {
      calls++;
      return null;
    };
    assert.equal(
      await readOmarchyTheme({
        home: h.home,
        stateHome: h.stateHome,
        platform: "linux",
        run,
      }),
      null,
    );
    writeTheme(h.omarchy4, { colors: 'background = "#000000"\n' });
    assert.equal(
      await readOmarchyTheme({
        home: h.home,
        stateHome: h.stateHome,
        platform: "darwin",
        run,
      }),
      null,
    );
    assert.equal(calls, 0);
  });
});

test("a theme still reads without font or rounding when the commands fail or give nothing usable", async () => {
  await withHome(async (h) => {
    writeTheme(h.omarchy4, { colors: 'background = "#000000"\n' });
    const missing = await readOmarchyTheme({
      home: h.home,
      stateHome: h.stateHome,
      platform: "linux",
      run: async () => null,
    });
    assert.deepEqual(missing, {
      name: "Omarchy",
      mode: "dark",
      colors: { background: "#000000" },
    });
    assert.equal(missing && "font" in missing, false);
    assert.equal(missing && "rounding" in missing, false);

    const unusable = await readOmarchyTheme({
      home: h.home,
      stateHome: h.stateHome,
      platform: "linux",
      run: runWith({
        font: "  , fallback",
        rounding: '{"option":"decoration:rounding","int":-1,"set":true}',
      }),
    });
    assert.deepEqual(unusable, {
      name: "Omarchy",
      mode: "dark",
      colors: { background: "#000000" },
    });
  });
});

test("the watcher sends one update for a theme switch and nothing for an unrelated file", async () => {
  const h = makeHome();
  try {
    writeTheme(h.omarchy4, {
      name: "Old\n",
      colors: 'mode = "dark"\nbackground = "#101010"\n',
    });
    const nextTheme = path.join(h.omarchy4, "next-theme");
    fs.mkdirSync(nextTheme, { recursive: true });
    fs.writeFileSync(
      path.join(nextTheme, "colors.toml"),
      'mode = "light"\nbackground = "#f0f0f0"\n',
    );
    const updates: (OmarchyTheme | null)[] = [];
    const readWaiters: (() => void)[] = [];
    let reads = 0;
    const nextRead = () =>
      new Promise<void>((resolve) => {
        readWaiters.push(resolve);
      });
    const recordRead = () => {
      reads++;
      for (const wake of readWaiters.splice(0)) wake();
    };
    let wakeUpdate: (() => void) | null = null;
    const nextUpdate = () =>
      new Promise<void>((resolve) => {
        wakeUpdate = resolve;
      });
    const watcher = new OmarchyWatcher({
      folders: omarchyFolders(h.home, h.stateHome),
      delayMs: 60,
      read: () => {
        recordRead();
        return readOmarchyTheme({
          home: h.home,
          stateHome: h.stateHome,
          platform: "linux",
          run: async () => null,
        });
      },
      onTheme: (theme) => {
        updates.push(theme);
        wakeUpdate?.();
        wakeUpdate = null;
      },
    });
    try {
      const initial = await watcher.start();
      assert.equal(initial?.name, "Old");
      assert.equal(watcher.latest()?.name, "Old");
      assert.equal(reads, 1);

      const firstUpdate = nextUpdate();
      fs.rmSync(path.join(h.omarchy4, "theme"), {
        recursive: true,
        force: true,
      });
      fs.renameSync(nextTheme, path.join(h.omarchy4, "theme"));
      fs.writeFileSync(path.join(h.omarchy4, "theme.name"), "New\n");

      await firstUpdate;
      assert.equal(updates.length, 1);
      assert.deepEqual(updates[0], {
        name: "New",
        mode: "light",
        colors: { background: "#f0f0f0" },
      });
      assert.equal(watcher.latest()?.name, "New");

      const touchRead = nextRead();
      fs.writeFileSync(path.join(h.omarchy4, "unrelated.txt"), "hello");
      await touchRead;
      await watcher.refresh();
      assert.equal(updates.length, 1);
    } finally {
      watcher.stop();
    }
  } finally {
    fs.rmSync(h.home, { recursive: true, force: true });
  }
});
