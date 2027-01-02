# Working on Corra

`mise install` sets up Rust, Zig, cargo-zigbuild, cargo-nextest, Go, Node, pnpm, shellcheck and actionlint, at the
versions CI uses. You also need Python 3.11 or newer for `scripts/guard`. Turn on the git hooks once per clone with
`git config core.hooksPath .githooks`. pre-commit formats what's staged and checks its types and lint; pre-push runs the
quick checks. GitHub runs the tests ([Checks](#checks)).

    scripts/build                                       # the hub, runner and Modal helper as static binaries
    scripts/release all DIR [desktop]                   # a release's files, built and sealed as CI does it
    cargo run -p corra-hub -- serve                     # a hub on 127.0.0.1:7810
    cd web && pnpm dev                                  # the app on :7820, against the hub at CORRA_HUB
    cargo nextest run --workspace                       # the Rust tests, as scripts/check runs them
    rm -rf web/src/proto && cargo test -p corra-proto --features ts   # the app's types, after changing the protocol

The hooks and CI run the checks; these run them by hand:

    scripts/check quick                                 # all but the tests, stopped at the first failure
    scripts/check                                       # everything CI checks, its parts side by side
    scripts/check web desktop                           # some of it: rust-lint, rust-test, modal, web, desktop, scripts

The app's tests drive Chromium through Playwright; install it once with `cd web && pnpm exec playwright install chromium`.

For a local hub:

- `CORRA_DEV_NO_AUTH` skips signing in. It only works on a loopback address.
- `CORRA_RUNNER_BIN`, `CORRA_MODAL_HELPER` and `CORRA_LITESTREAM` point at the helper binaries when they aren't beside
  the hub's.
- Without a bucket, the hub keeps its blobs (images, their thumbnails and session file chunks) in `blobs/` beside
  `corra.db` in the data folder. Litestream runs only with a bucket; `scripts/release build DIR litestream` fetches the
  version releases pin.
- Dictation needs its speech program, which `helpers/speech/build` makes in about 3 minutes; it needs Zig and CMake. `scripts/release` runs it again only when its source changed.
  `CORRA_SPEECH_BIN` points at another one. `scripts/dev-hub` has no speech model unless `CORRA_SPEECH_MODELS` is the
  address of a folder with one, so a throwaway hub doesn't download it each time. Chromium speaks a recording with
  `--use-fake-device-for-media-stream --use-file-for-fake-audio-capture=FILE.wav`.

## Trying a change

    scripts/dev-hub up            # a throwaway hub, the app in front of it, and a runner with a scripted Claude
    scripts/dev-hub seed          # sample projects in every machine state, threads in every status, threads nested under another, six weeks of usage, the current limits of every agent, and MCP servers in every state with their questions and pages
    scripts/shots '#/' settings   # screenshots of app routes at 1440 and 390 wide, light and dark
    scripts/dev-hub down          # stops what up started

`CORRA_CHATGPT_ISSUER` and `CORRA_CHATGPT_BACKEND` point the hub's ChatGPT sign-in and Codex usage polling at
stand-ins for `https://auth.openai.com` and `https://chatgpt.com/backend-api`; `scripts/dev-hub up` passes them on to
its hub. `CORRA_GROK_ISSUER` and `CORRA_GROK_BACKEND` do the same for the Grok sign-in and its usage, which are at
`https://auth.x.ai` and `https://cli-chat-proxy.grok.com/v1`. `CORRA_ADVIN_API`, `CORRA_DIGITALOCEAN_API` and
`CORRA_HETZNER_API` do the same for the companies Corra rents servers from.

`up` builds what's out of date and starts everything in a new temporary folder, with the app talking only to that hub
whatever `CORRA_HUB` says. Its Claude is `scripts/dev/fake-claude.ts`, which speaks Claude Code's stream-json, titles
threads through `--output-format json`, refuses flags Claude Code doesn't know, and answers by the keywords in
`scripts/dev/keywords.ts`; `quick` lists them. `up --no-runner` leaves the runner out, `--no-build` uses what's built,
`--seed` seeds it, and `--port PORT` puts the hub on PORT and the app on the next one. `send TEXT` sends to the runner's
thread and `call OP [JSON]` makes any app call. The scripts in `scripts/dev` are TypeScript that Node runs as is, typed
against `web/src/proto` and checked with the app's build.

`scripts/shots` saves into a new folder, prints it, and flags page errors and anything wider than the screen. It takes
routes like `'#/'`, `settings` or `t/ID` (`scripts/dev-hub routes` lists the seeded ones), and `--app URL` with
`--key-file FILE` for another hub. Since the page itself never scrolls, `--full` makes the window as tall as the longest
pane, so one shot holds every pane whole. `--wait MS` sets how long each page settles first (default 2000), and
`--no-reset` leaves the seeded machines as they are; otherwise they're put back before each page. `--theme ID` shows
the pages in the theme with that id. `scripts/theme DIR OUT` checks a theme and packs it, as [themes.md](themes.md)
describes. `scripts/dev-hub status` shows what runs, and `reset-machines` puts the seeded machines back.

## The agents check

    scripts/agents                          # every ability with every agent
    scripts/agents --agent codex --only stop
    scripts/agents --tools                  # the tools each agent gives its model

`scripts/agents` starts a real hub and a real runner in a new folder in your home, lets the runner install the newest
Claude Code, Codex, OpenCode, Antigravity and Grok Build (kept in `~/.cache/corra-agents`), and has each one do
everything in `scripts/dev/agents/abilities.ts`: stop one background command or subagent and leave the others, rewind,
fork from an earlier message, compact by hand and at a chosen size, ask before a command, take edits without asking,
follow a skill, ask a question, also one of an MCP server of the user's own (`shots.ts`), use an MCP server the thread
was given (`desk.ts`, and `wrong.ts` in the agent's own settings under the same name), show pictures, a subagent's
thinking and what it spent, mark what failed, say how a crash ended it, sign in, run on a plan the hub signed in to.
Only the models are scripted. `models.ts` speaks the APIs the agents call and does what the `do:` lines of a message
say, like `do: leave sleep 60` or `do: agent Kid | run ls`, and `do: both mcp … || mcp …` makes two calls at once. So it
needs no account and costs nothing. `issuer.ts` stands in for OpenAI's and xAI's sign-in. An ability an agent can't have
says why in `without`. What the agents and the runner said to each other is in the kept folder, under
`bench/home/.corra/recordings`. A check deletes its threads when it ends, so their agents' processes don't fill the
memory.

`.github/workflows/agents.yml` runs it when the runner changes on `next`, and every morning, because an agent's own
update can break Corra too. It isn't part of the `ci` workflow, so a company's outage can't hold up a release.

When an agent gives its tools new names or arguments, `--tools` lists them and `models.ts` is where to change them.

## Trying MCP servers

`probe` lists what a server offers, and calls a tool when you name one. `MCP_TOKEN` is sent as a bearer token.

```sh
cargo run -p corra-mcp --example probe -- https://mcp.deepwiki.com/mcp read_wiki_structure '{"repoName":"tokio-rs/tokio"}'
```

`conformance` is the client for the [official conformance suite](https://github.com/modelcontextprotocol/conformance).
Run the suite after changing `crates/corra-mcp` or updating `rmcp`, for each of `2025-11-25` and `2026-07-28`:

```sh
cargo build -p corra-mcp --example conformance
npx @modelcontextprotocol/conformance client --suite all --spec-version 2026-07-28 \
  --command "$PWD/target/debug/examples/conformance"
```

Without `--spec-version` it also runs the extensions. Of those, DPoP, workload identity and enterprise-managed sign-in
fail, since Corra doesn't do them.
`crates/corra-mcp/tests/all/recorded/` holds answers from public servers, recorded without an account.

## The older runners check

    scripts/older-runners                    # the runners of the last two releases
    scripts/older-runners --version v0.29.0

After a hub updates, a computer's runner can stay on the old version for hours, and Desktop talks to the hub through it.
`scripts/older-runners` downloads the runners of the last two releases and gives each a new hub, a computer whose update
fails, and Desktop's own code connected through it. Desktop must hear the hub and run threads in the cloud and on the
computer, and the older runner must drop no message. Then the update works, and the same threads must go on. It takes
about 20 seconds once the hub is built, and the `ci` workflow runs it after the Rust tests, so before every release. Its
code is `scripts/dev/stress/older.ts`, on the parts of the stress test.

## The stress test

    scripts/stress                          # one new seed, three rounds
    scripts/stress --seed abc --rounds 5    # a given seed, longer
    scripts/stress --minutes 120 --jobs 4   # new seeds for two hours, four at a time
    scripts/stress --minutes 120 --until-failure  # the same, but stop everything once a seed fails
    scripts/stress --hub-stays --rounds 12  # one hub that never restarts, to see what grows

`scripts/stress` runs the real hub and real runners with the scripted Claude, and acts like several people at once while
things go wrong around them. Its parts are in `scripts/dev/stress`. Machines come from a stand-in for Daytona's API
(`cloud.ts`) whose sandboxes are local processes with a home folder each: asleep they are stopped or frozen, deleted
they are gone. It can answer late, fail, do what it was asked and still fail, or have no room. A paired computer goes
offline and comes back with its own threads. The apps run the app's own `web/src/lib`, each with its own copy of the
modules and its own connection, one of them through the computer's runner as Desktop does. Every connection goes
through a link (`link.ts`) that can be cut on both sides or one, stalled without closing, slowed or refused.

Each round does `--steps` random things (`actions.ts` and `trouble.ts`), then ends the trouble, answers what still
asks, waits until nothing moves, and checks (`checks.ts`):

- every message the hub took is in its thread once, in order, with its whole answer, or was given back, unless a settle
  or a delete whose own answer was lost may have taken it;
- no thread works, waits or starts with nothing behind it, and every machine is what the hub says it is;
- every app, a fresh app and the computer's copy show the same threads and events as the database;
- a message taken back while its app was without the hub never reaches an agent;
- every note the hub owes an agent was read;
- the database is sound, usage matches the turns, and every waiting thread and reminder was heard;
- no panic or error line, and memory, open files and temporary files don't grow from round to round.

Then it restarts the hub while two agents, one of them on the computer, have waited an hour for an answer by the hub's
books: both questions must still be open, and answering them must finish their turns (`survives.ts`).

At the end it deletes everything and checks that nothing is left. A check that fails prints the seed and the step, and
keeps the seed's folder: `logs/steps.log` holds every action with its result, beside each process's log, and
`hub/data/corra.db` is the database; `logs/broken.db` is how it was when the first check failed, and
`logs/processes.txt` what ran then. Run the printed command to replay the seed. The same seed makes the same choices at
the same pace, but the processes still race, so a rare failure can take several replays. A passing seed's folder is
deleted unless you pass `--keep`.

A round takes two to four minutes, mostly waiting for what the hub does on its own time. A seed uses one to two GB of
memory.

## Scrolling and HTTP clients

The page never scrolls: `#root` clips, and each pane scrolls inside its own container. Give a scrolling container
`relative`, so absolutely positioned children such as `sr-only` labels stay inside it.

iPhones zoom into a field whose text is smaller than 16 px and stay zoomed, so `index.css` makes every field 16 px there.

The runner makes its HTTP clients in crates/corra-runner/src/tls.rs: hub_http_client for the hub,
third_party_http_builder for anything else. Clippy refuses reqwest::Client::new and its relatives anywhere else in the
runner.

## Checks

The full tests run once per commit, on GitHub. Committing formats the staged files and lowers the counts in
`scripts/ratchets.json` that went down (`scripts/fix-staged`; a file staged only in part is left alone), then checks
types and lint for what's staged. Pushing runs `scripts/check quick` on the suites the change reaches: everything below
except the tests, stopped at the first suite that fails. It checks only what's in the folder, so with uncommitted work
there it leaves the commit to GitHub. After a push, wait for the result:

    gh run watch --exit-status $(gh run list -c $(git rev-parse HEAD) -w ci -L 1 --json databaseId -q '.[0].databaseId')

There, `scripts/ci-plan` picks the suites with `scripts/affected`, from what changed since the newest commit in the
history that passed, so a push that cancels or follows a failed one still covers its changes. A commit that passed
isn't checked again. Release files are built (`build.yml`) only for a release and when what they're built from changes,
like `Cargo.lock` or `scripts/release`. A test that fails runs once more; one that then passes shows as a flaky test
warning on the run, and needs fixing.

`scripts/check rust-lint` runs `cargo fmt --check` and `scripts/guard rust`. The guard fails on any compiler or Clippy
warning and holds old debt to per-file counts in `scripts/ratchets.json`: four Clippy lints, code comments, `"existing"`
literals outside `providers/`, checks of which agent a thread runs outside that agent's own files, `~/.corra` path
literals outside a `src/paths.rs`, real waits (a sleep, a polling tick, a short timeout, or a helper that does one) and
`elapsed()` in tests, `#[cfg(test)]` on anything but a module, doc attributes, and one dependency at two incompatible
versions. It holds the Modal helper's Go to the same count for comments. A count can only go down; lower the Rust ones
with `scripts/check tighten` when the guard says yours did.

`scripts/check rust-test` runs the Rust tests and fails when `web/src/proto` doesn't match the protocol. The few
dependencies the tests spend their time in (SQLite, crypto, certificates, JSON, pictures) are built with `opt-level = 1`
in dev builds too, and `Cargo.toml` names them. Optimising every dependency makes a cold build half as long again and the
tests only a few seconds faster. A change to `web/` alone doesn't run the Rust tests, unless it touches what the hub
reads from there: the protocol types, `index.html`, `public/` and the policy files.

`scripts/check web` and `scripts/check desktop` run the Prettier check, `scripts/guard web` or `desktop`, the build
(which typechecks, in web `tests/` too) and the tests; web then holds `web/dist` to the gzipped budgets in
`scripts/bundle-budget`. The build keeps everything the first page needs in one `app` file (`codeSplitting` in
`web/vite.config.ts`); left to itself it cuts that up again with each lazily loaded screen. Those guard modes run oxlint
with `@interfere/landmines` over each app's `src` and `tests` (and web's `vite.config.ts`), and hold `web/src` and
`desktop/src` to the counts in `scripts/ratchets.json`: `localStorage` outside `web/src/lib/prefs.ts`, `'#/'` literals
outside `web/src/lib/route.ts`, `keydown` listeners outside `web/src/lib/keymap.ts`, `as any`, `as never` and `as
unknown as`, empty catch blocks, comparisons with an agent's name, and import cycles. `web/src/lib` never imports
`web/src/ui`. `scripts/check tighten` lowers all of them, Rust and TypeScript, at once.

`scripts/check scripts` runs `bash -n` and shellcheck over the shell scripts in `scripts/` and `.githooks/`, actionlint
over `.github/workflows/`, and the tests of the guard, the pre-push hook and what CI runs in `scripts/tests/`. A
new top-level folder reaches every check until `scripts/affected` says otherwise. CI installs the tools `mise.toml` pins
with `scripts/ci-tools`, so a version bump there needs the new release's sha256 in that script.

Under nextest, a test that runs past 10 seconds fails, except the one that migrates every old database, which gets 30
(`.config/nextest.toml`). The runner's `EnvGuard` takes the folders that hold an agent's program out of `PATH`, so a test
starts only the agents it brings.

A test of the app's buttons mounts the real screen on a stand-in for the hub (`web/tests/heard.ts`) and drives it with
`web/tests/hub.ts`: `sent(page, 'the_op')` waits for a request and returns it, `refusing` has the hub say no while it
runs, and `says` and `becomes` bring news from the hub. `scripts/guard web` fails when the app can send a request that no
test expects, by one of the first two or by an `op: 'the_op'` it compares with.

Write a test for a failure that would hurt: lost or misdelivered messages, access that goes too far, old data that no
longer opens, a machine left running, an agent's or provider's real output misread. A test that repeats a constant, a
label or a table, or that another test would fail beside, goes. Compare text only when it comes from outside.

Stop the clock (`start_paused = true`) only when everything the test waits for stays inside the process. With a real
socket or child process, the clock runs ahead of data still on its way. To show that a message never came over a socket,
use `heard_once_quiet` in `crates/corra-hub/tests/all.rs`. Runner unit tests that start an agent or a runner call
`testing::no_home()`, so they never touch the real `~/.corra`.

A new hub database starts at schema version 18 (`SCHEMA` in `crates/corra-hub/src/schema.rs`), and each later version
is a function in `MIGRATIONS` there that moves the stored data forward and stays. Write a migration with SQL and code of
its own in `schema.rs`, never the hub's live code, so a later change to the hub can't break a database that hasn't
reached it yet; work that needs the hub's own code, like pricing old turns, runs at each start after the migrations and
is safe to repeat. A migration runs while the launcher waits for the hub to answer, on a database that can be gigabytes
on a one-CPU box, so it reaches rows through an index and never reads every event's body; one that must look at every
event marks the threads instead, and the hub rewrites each thread after it starts, with that migration's own code,
before anything reads the thread (`Hub::thread_ready`). Each migration logs how long it took. The runner's stores follow
the same rule: the copy in `crates/corra-runner/src/copy/schema.rs`, and the queue in `events.db` in
`crates/corra-runner/src/local/queue.rs`. The copy's thread and event tables come from `corra_core::schema`, which
must match the hub's newest tables; `copy_schema.rs` fails until it does. A schema bump needs
`crates/corra-hub/tests/old/corra-v{N}.db` and its `corra-v{N}.blobs` folder: make them with
`cargo test -p corra-hub --test all make_the_schema_fixture -- --ignored`, after adding rows for what the new version
stores.

What a thread keeps (its events, files, queue, messages on their way, reminders and approvals) references the
thread's row with `ON DELETE CASCADE`, so deleting the row deletes all of it; a new table of per-thread records does the
same, as a push subscription does with its sign-in. Each kind of hub state has its own table with typed columns; there
is no key-value table. Migrations run with foreign keys off, and the hub checks every reference before it commits them.

A change to how `crates/corra-hub/src/search/words.rs` splits text needs a migration that empties `search_words` and
`search_threads`. The hub then reads every message again in the background.

The hub and the Modal helper share `helpers/modal/testdata/contract.json`; a request or reply change updates it and both
sides together.

| Rule | Enforced by |
| --- | --- |
| No code comments in Rust, Go or TypeScript | `scripts/guard` (comment, landmines/no-comments) |
| Provider-kind checks live in `crates/corra-hub/src/providers/` | `scripts/guard` (existing-literal) |
| Only an agent's own files (named after it) and its `HarnessInfo` tell agents apart | `scripts/guard` (agent-check) |
| Tests wait on events, not the clock | `scripts/guard` (test-sleep, test-elapsed, landmines/no-fixed-sleep, landmines/no-unsignaled-poll), nextest 10 s kill |
| Tests check what happened, never the words Corra says it in | `scripts/guard` (own-words) |
| No test-only hooks in production code | `scripts/guard` (cfg-test-hook) |
| No doc attributes, so no doc test that never runs | `scripts/guard` (doc-attribute) |
| Every commit on `next` and `main` passes the tests once, and a release only from one that did | `scripts/ci-plan`, `.github/workflows/release.yml` |
| One version of each dependency | `scripts/guard` (dependency-split) |
| Search never slices, indexes or unwraps, so no message can bring the hub down | `deny` in `crates/corra-hub/src/search/mod.rs` |
| The hub never sleeps on a tokio thread | `crates/corra-hub/clippy.toml` |
| The runner makes HTTP clients only in `tls.rs` | `crates/corra-runner/clippy.toml` |
| Every schema version keeps a database fixture | `schema.rs` tests |
| Hub and Modal helper agree on the wire format | `helpers/modal/testdata/contract.json` |
| Stored settings go through `web/src/lib/prefs.ts` | `scripts/guard` (local-storage) |
| App links are built in `web/src/lib/route.ts` | `scripts/guard` (hash-route) |
| Keyboard shortcuts go through `web/src/lib/keymap.ts` | `scripts/guard` (keydown-listener) |
| No casts that switch off the type checker | `scripts/guard` (unsafe-cast) |
| Failures aren't swallowed | `scripts/guard` (empty-catch, landmines/no-silent-catch) |
| Work isn't awaited inside an optional call, which skips it when the function is missing | `scripts/guard` (skipped-await) |
| Every request the app sends the hub is expected by a test in `web/tests` | `scripts/guard` (untested-op) |
| `web/src/lib` never imports `web/src/ui`, and no new import cycles | `scripts/guard` (lib-imports-ui, import-cycle) |
| Tests use real code, not doubles | `scripts/guard` (landmines/no-test-doubles) |
| The app's first load and hub wire payloads stay within budget | `scripts/bundle-budget`, `crates/corra-hub/tests/all/speed_budget.rs` |
| Shell scripts and workflows are sound | `scripts/check scripts` |
| CI and `mise install` use the same tool versions | `mise.toml`, read by `scripts/ci-tools` and `scripts/check scripts`; Rust's version is also in `rust-toolchain.toml` and the workflows |

## Branches and releases

Work lands on `next`, and CI runs on every push to it. `main` is the last release plus what is about to ship, so a
release starts by moving `main` to `next`: `git push origin origin/next:main`, which only works as a fast-forward. A fix
that can't wait goes on `main`, and `next` merges it. Pull requests from others target `next`.

Then run the Release workflow from the Actions tab, or `gh workflow run release.yml -f bump=minor`, with `patch`, `minor`,
`major` or an exact version like `v0.14.0-rc.1`. `scripts/release-version next` picks the version and refuses one that
already exists or isn't newer than the newest SemVer tag. The workflow builds the files, runs CI only when the commit
hasn't passed it yet, signs the files with the `release` environment's keys and leaves a draft whose notes cover the
changes since the previous tag. Read the notes, then publish the draft: publishing creates the tag, and the Release
published workflow moves `latest` to it when it is the newest final version. Hubs see a release only once it is
published.

## Recordings

While `~/.corra/recordings/` exists on a machine, the runner records each Claude Code process it starts there: the app's
commands, what the runner wrote and what Claude Code printed. The runner's tests replay the recordings in
`crates/corra-runner/tests/replays/`. To record them again, run `cargo test -p corra-runner record_ -- --ignored` with
`CORRA_RECORD_TOKEN_FILE` pointing at a Claude token and `HOME` at an empty folder, so your own settings stay out. With
`ANTHROPIC_BASE_URL` at a stand-in for the API that plays each test's part, any text will do as the token.
