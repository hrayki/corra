# How corra works

The README says what corra is. This is how it fits together.

## The parts

- **Hub** (`crates/corra-hub`): one always-on service with an SQLite database. It keeps every thread and every event,
  holds the keys encrypted with the master key, makes machines and puts them to sleep, hands them the setup kit, carries
  out the agents' tools, serves the app, and relays everything between the apps and the machines. It never runs agent
  code. With a storage bucket set, it runs under Litestream: an empty disk is restored from the bucket and every change
  streams back to it, so the hub needs no volume. A new hub waits until the running one has copied its last changes and
  handed over a lease in the bucket, so two never write at once. Session files live in the database too. Its schema
  starts at version 13 and migrates to 14; a database older than 13 is refused, and so is one a newer hub has changed.
- **Launcher** (`crates/corra-launcher`): the hub image's entry point. It runs the hub version it's been told to, from
  corra's releases, and goes back to the version before when a new one doesn't come up.
- **Runner** (`crates/corra-runner`): on each machine. It connects out to the hub over one WebSocket, runs Claude Code
  through its stream-json interface, or Antigravity through `agy`'s Agent Client Protocol server, and serves the
  thread's panel: changes, files, terminal. When the hub serves a newer runner, connected machines still on an older
  build are flagged as having a runner update pending and can be updated on demand from Settings or the project page
  when idle, after a confirm if a thread there still has background commands or agents running, since the switch stops
  them; otherwise a runner switches on its own once nothing has needed it for two minutes: no turn running, no terminal
  open and nothing running in the background. On Linux it starts as a small parent that takes in and reaps the
  processes orphaned below it, since a machine's PID 1 may not (Modal's doesn't).
- **App** (`web`, SolidJS): served by the hub as an installable PWA. The hub tells the app which build it serves; an app
  on another build saves its drafts and reloads, and so does one that can't load a part after a deploy.
- `crates/corra-proto` holds the types everything shares (the app's are generated from them), `helpers/modal` a small
  Go helper for Modal, whose SDK has no Rust version, and `machines` the base image Dockerfile.

## Machines

A project has one machine, with its repos in `~/projects/<project>/<repo>`. Each provider describes itself in code: what
it is, its keys, and the kinds of machine it makes, each with its sizes or CPU and memory limits, how it sleeps and any
time limit. The app and the manager's tools read those descriptions, so nothing outside a provider's own file names it.
A project runs on:

- **Modal**: a VM (full Linux: Docker, FUSE, systemd) or a lighter gVisor container, the project's kind. It asks for a
  quarter of a core and 1 GB and grows on demand up to the project's limit, CPUs and memory picked separately, so it's
  billed per second on what it uses. Asleep, it's a snapshot of its disk with no expiry. A snapshot starts as either
  kind, so a change to the kind or limit applies at the next wake, on the same disk. A machine lives 24 hours at most,
  so one still awake is put to sleep before then, even mid-turn. Modal writes a machine's DNS servers into
  `/etc/resolv.conf` on every boot and can't write through a link, so before a Modal machine sleeps its helper turns
  that file back into a plain one.
- **A machine paired by hand**: any Linux computer running the runner. The hub never starts or stops it. Removing it in
  Settings revokes its token and disconnects its runner; its threads keep their history.

The first thread (or Wake on the project's page) makes the machine: the runner downloads itself from the hub, clones the
repos through it and applies the setup kit, streaming each boot and setup stage live to open apps. After 15 idle
minutes, or an hour while an app shows the thread or a question waits, the hub puts it to sleep, and the project's page
can also wake or sleep it on demand. While it goes to sleep, the app says so, and a message that comes in then waits for
it and wakes it again. The next message wakes it as it was: dependencies, caches, files outside git; running programs
aren't kept. A machine that dies comes back with the next message: from its last sleep on Modal, or fresh if it never
slept. A message for a machine that has lost its connection waits for its runner to come back; once its provider says
it's gone, or after ten minutes, the machine counts as dead. Resetting from the project's page deletes the machine and
its disk, and deleting the project removes the project, its machine and its threads. Every ten minutes the hub deletes
any machine on its providers that it doesn't know.

Once a day, when the runner starts or later while no turn runs, it checks the newest Claude Code and Antigravity. It
updates only what corra installed: on a machine the hub made, Claude Code in its installer's own layout
(`~/.local/bin/claude` linked into `~/.local/share/claude/versions/`), and on any machine, Antigravity in
`~/.corra/agy/`. A download must match its release's checksum and run before one rename puts it in place, so a turn that
starts meanwhile uses whichever is there. One the user installed is left alone and only shown as behind. The project's
page shows each agent's version and whether an update is running or failed.

## The setup kit

The hub downloads the setup repo from GitHub, keeps its `corra/` folder and serves it to machines at `/runner/kit`. The
runner copies `shared/AGENTS.md` to `~/.claude/CLAUDE.md`, links the skills, merges the settings, then runs
`shared/setup` and the project's setup with its env vars, `CORRA_PROJECT` and `CORRA_PROJECT_DIR`. At a wake it runs
them again only if the kit or the project's setup changed, or immediately when Re-run setup is pressed on the project's
page. A message that wakes the machine reaches the agent only after that's done. The hub saves the last setup result and
output so the project's page can show the setup log, and if setup fails, threads and the project page surface the
failure. Each machine gets `shared/` and only the setups of the projects it serves, so one project's `AGENTS.md` stays
off other projects' machines.

The project's folder gets an `AGENTS.md` of corra's: the list of its repos if there's more than one, then the setup's
own `AGENTS.md`.

## Keys and permissions

Signing in is one access key, for browsers and phones, and changing it signs them all out. A phone can also sign in
without the key: Add a device in Settings shows a QR code with the hub's address and a one-time code. Settings lists
every signed-in browser and device by the browser and system the hub reads from its User-Agent, how it signed in (the
key, a pairing code, or `corra-hub device add`) and when it was last used. Signing one out ends it at once: its open
apps close and show the sign-in page.

The hub keeps the keys: GitHub, Modal and the env vars. A machine holds only the Claude token, its own hub token and
the project's env vars, so those should be test keys with spending caps.

An env var is saved once in Settings with a label, the variable it sets and its value, which is never read back. A
project gets the ones attached to it, one per variable, so two projects can each get their own `RAILWAY_TOKEN` and one
saved env var can serve several projects. Settings shows which projects use each, and removing one takes it off them
all. A setup can name the variables it needs; the new-project page asks for a saved env var or a new value for each, and
the project's page shows a named variable nothing sets yet. Env vars saved before labels keep their name as label and
variable.

Antigravity signs in on each machine with Google through `agy`'s own login, whose code a card in the thread takes, or
uses the Gemini API key in Settings. Its threads work like Claude Code's: agents can send to, start and follow them, and
the hub continues them after a usage limit. Google's terms (section 6, changed November 30, 2026) allow running the
unmodified `agy` behind a third-party UI over ACP and calling it from another harness. They forbid using its OAuth tokens
outside `agy` and turning it into a raw model proxy, so corra only talks ACP to `agy` and never reads its credentials.

A machine's token lets it connect as a runner, download the runner and its setup kit (`shared/` and its own projects'
setups only), read and write the session files of its own threads and its project's, and use git through the hub for its
project's repos. It can't reach another project's threads, repos or setups.

A manager project is trusted with everything. Its machine gets the hub's own keys as the usual variables (`GH_TOKEN`,
`MODAL_TOKEN_ID` and `MODAL_TOKEN_SECRET`, for the ones set), reaches any repo through the hub with no push guard, merges
without asking, and gets the tools that manage corra. Only the app can turn it on. Any other key it needs, like
Railway's or Cloudflare's, is a saved env var attached to it. A hub that still holds the old `railway.token`,
`cloudflare.token` or `cloudflare.account_id` moves each into a saved env var when it starts (`RAILWAY_API_TOKEN`,
`CLOUDFLARE_API_TOKEN`, `CLOUDFLARE_ACCOUNT_ID`) and attaches it to its manager projects.

The hub sends a Content-Security-Policy with the app: scripts only from the app itself, plus WebAssembly for the
terminal; no frames; and connections only to its own address. The markdown sanitizer is no longer the only guard against
a script injected into a thread.

An agent can ask me for a secret with `secret.request`: a card in the thread takes it, and the hub passes it straight to
the thread's machine, which keeps it for a day in `~/.corra/secrets/`, readable only by the agent. The hub never stores
it, and it isn't in the thread's events.

Machines reach GitHub only through the hub. Their git remotes point at it, and it passes fetches and pushes on with its
own token, for the project's repos only. Machines push any branch and may delete any but the default one. A push to the
default branch or a tag waits for my yes in the machine's latest thread, like merging, unless the project allows them;
it waits four minutes, and after a later yes the same push (the same refs, from the same commits to the same commits)
goes through for an hour. A push that unpacks to more than 256 MB is refused. A merge shows me the pull request's title,
branches and head commit, and merges only that commit; if the branch has moved since, GitHub refuses and the agent is
told to ask again. The hub keeps each approval in its database with exactly what it allows, so a restart doesn't lose
it. A runner keeps an agent's call that waits on a yes through a lost connection and names it when it reconnects; the
hub picks the card up again, and a yes then does what the card showed, once, with the result going back to the agent. A
push waits again as soon as the hub is up, and the same push run again joins it. A card whose call doesn't come back,
because the runner restarted or is too old to keep it, is cancelled with a notice when its machine reconnects; an answer
given before the machine is back waits up to 15 seconds for it. An answer goes only to a request that still waits, and
only once, so a second device or a double click is refused. When a turn ends, the hub requests it left waiting are
cancelled, except a push. Pull requests, checks, issues and merging are hub tools. A workflow that runs on any branch
still runs that branch's code with the repo's secrets, so secrets belong in workflows that run on the default branch or
tags.

What an agent may do is its own permission mode, Claude Code's or Antigravity's, picked per thread, plus for Claude Code
the rules in the kit's `claude-settings.json`. Corra adds no approvals of its own: every request the agent makes comes
to me.

A thread's keys, env vars and tools are fixed when its Claude Code process starts. When they've changed, the next
message to an idle thread restarts the process on the same session; a thread that's mid-turn keeps the old ones until
its next message.

Beside Claude Code's own tools, agents get corra's: GitHub, secret requests, and project-scoped thread tools (`list`,
`read`, `start`, `send`, `stop`, `follow`). A manager project widens those across projects and adds `threads.move`,
`projects.*`, `machines.*`, and `credentials.*`.

## The storage lease

The lease is `lease.json` in the bucket, and it's only ever written conditionally (`If-Match` on its ETag, or
`If-None-Match` when there is none), so two hubs can't both take it. A starting hub waits until the lease is released
or 30 seconds old, takes it, and reads it back. The running hub renews it every 5 seconds, checking first that it still
holds it. If another hub holds it, or it hasn't renewed for 15 seconds, it exits rather than keep writing. On SIGTERM
it stops renewing, has Litestream copy its last changes, then marks the lease released.

## Updating the hub

Each push to main that passes CI publishes a GitHub release named for its commit: the commit time in UTC, then the
short hash, like `2026.11.26-143205-6793d3e`, so versions sort by time. It holds `corra-hub` with the app built in,
`corra-runner`, `corra-modal`, `VERSION` and `SHA256SUMS`.

The launcher keeps its state in `launcher/state.json` under the storage prefix, or in the data folder's `launcher/`
without a bucket. The state holds the version to run, the one before it, whether the current one is on trial, the last
failure, and the database schema each of those two versions runs with. With a bucket, the file is written conditionally,
like the lease. Each version's files are kept in `launcher/releases/<version>/` beside it and checked against
`SHA256SUMS` at every start, so only a version that has never run is fetched from GitHub. Once a new version is kept,
every copy except it and the one before is deleted.

The hub checks the newest release hourly and when Settings opens. It tells every open app when a newer release is out,
and an app that connects gets the last answer, so the sidebar shows an update button that opens the same confirm as
Settings, and otherwise a button that checks for one now. Update asks the launcher to switch, over a Unix socket that
only the launcher and the hub can open. The launcher fetches and checks the new version while the old hub runs, and
records it as on trial. It then sends the old hub SIGTERM, so the old hub hands over the lease as on a deploy, and
starts the new one. If the download takes more than 10 minutes, it doesn't switch. On trial, a version must answer
`/healthz` with its own version in `x-corra-version` within 3 minutes, then stay up a minute. Otherwise the launcher
records why, with the hub's last 40 log lines, and goes back to the version before. A hub won't open a database whose
schema is newer than its own: it exits with status 65 before Litestream starts, and with a bucket it restores the
database itself first so it can check. The launcher then goes back to the newer version it came from and records why.
Each hub reports its schema in `x-corra-schema` beside its version, so the launcher refuses a rollback to a version with
an older schema, and Settings doesn't offer one. Outside a trial, a hub that exits is started again after 2 seconds,
doubling up to a minute, so a bad version never takes the container down with it. The launcher is the container's PID 1:
it reaps orphaned processes, passes SIGTERM on once (Litestream gives up its last copy on a second one), and kills
what's left of the hub's process group.

## Threads

A thread is a Claude Code session. The hub keeps its events and session files, so it survives a reset. An idle unpinned
thread settles after 3 days, or the number of days set in Settings, where it can also be turned off; sending a message to
a settled thread unsettles it. A thread in the trash is deleted 30 days after it was trashed, or after the number of days
set in Settings, where that can also be turned off: once a day, each one that old goes with its events, session files,
saved work and settings, as when it's deleted by hand, unless it's pinned or a fork that hasn't started yet still needs
it.
A thread can move between machines with its uncommitted work, fork from any turn, or rewind to before one, which puts
back the files it changed since. Any Claude Code session on a machine can come in as a thread, with its history; the
next message resumes the same session. A new thread is named after its first message by Claude Haiku, run on its
machine, whichever agent the thread uses. Until then, or without Claude credentials, it carries the message's first
line, and a rename made meanwhile wins.

The model, effort and mode pickers show each agent's own ids and names: Claude Code's models and efforts from its
`initialize` reply, Antigravity's from its session. Claude Code reports only its current mode, so corra lists its mode
ids with Claude Code's own titles. The new-thread page uses the last list it saw for each agent. A new thread starts
with the model and effort last set in any thread of its project for that agent, or the agent's own default if none was
set.

A message sent while the agent is mid-turn goes one of two ways. Sent now, it reaches the agent at once: Claude Code
reads it at its next step, and Antigravity takes it as a second prompt into the running turn; one Antigravity refuses is
marked Not read. Queued, the hub holds it and sends it when the turn ends, one queued message per turn, in order. After
a failed turn the queue is held, and shown as held, until another turn completes; a usage limit is the exception below.
The hub keeps the queue, so it survives a restart and shows on every device, in a tray above the composer, outside the
scrolling thread, where each queued message can be sent now, edited or removed.

Stop works like Claude Code's own: nothing runs after it. What's still queued, and any message the agent hadn't read,
goes back into the composer of the device that pressed Stop. A message the agent never read is marked Not read in the
thread, with Send again.

A background agent that keeps working after a turn ends doesn't open a new turn: its steps join the turn that started it
and the thread stays idle, but the app shows it as working until its background agents finish. A thread whose turn
ended while background commands still run shows as waiting, with how long since the turn ended (40s, 5m, 2h, 1d); a
command that never ends, like a dev server, keeps it waiting until it's stopped. Its finish notification, and the note
to a following thread, wait for the agents only: the turn Claude Code starts when they're done sends them, or the hub
sends the held one if no turn starts within 15 seconds. Each subagent is a
step in its turn that opens its run, read-only and laid out like a turn: what it was asked, its steps and its result.
Its row shows its type, model, tool count, tokens and time, as Claude Code reports them. Background agents and commands
still running are listed at the end of the thread, each with a Stop; a command a subagent started shows only in its run.
A compaction shows as a divider in the thread: while it runs, then with the context's size before and after and how
long it took. The size after is what the next request sends, since Claude Code's own figure leaves out the system
prompt and tools. A bare `/compact` turn shows only the divider. A
message sent mid-turn is placed in the thread where it was sent. The hub tracks usage limits per agent and expires
windows past their reset time. For Claude Code, the runner proxies API requests to read `anthropic-ratelimit-unified-*`
headers during turns, and Claude Code's `rate_limit_event`s add the per-model weekly windows. A response carries only
the windows that request touched: a Sonnet request has no Fable bucket (`7d_oi` in the headers, which Claude Code calls
`seven_day_overage_included`). So each reading updates the windows it names and leaves the rest, and a per-model window
goes once its reset passes, which keeps windows a plan doesn't have from showing. Claude Code's own usage lookup
(`get_usage`) can't fill the gaps: a `claude setup-token` token lacks the profile scope it needs, so it answers with no
plan limits. For Antigravity, one machine runs `agy --print /usage --output-format json` every five minutes
while an Antigravity thread works, and when the meter opens, at most once a minute. It doesn't with a Gemini API key,
which has no plan quota. Drafts and read marks are kept per device, in the browser. A
thread opens on its last four turns with large tool inputs and outputs slimmed and loaded on demand when expanded;
earlier ones load as you scroll up. Find (Ctrl+F) searches every message in the thread, mine and the agent's, including
those folded into its work, but not tool calls, their output or thoughts. The hub reads the whole log for it, a chunk at
a time and with no index, and returns the newest thousand matches. Going to a match loads the earlier turns down to it
and opens whatever folds or shortens it. Matches are marked with the CSS Custom Highlight API, so the messages' HTML
isn't touched.

The sidebar lists pinned threads, then each project with the newest message I sent in any of its threads first; the hub
times only messages sent from the app, not ones an agent or the hub sends. Ctrl+Shift+1–9 opens the first nine threads
in the sidebar. Holding Ctrl and Shift shows their numbers, as does holding Ctrl alone for a moment.

A command or agent that finishes in the background can wake Claude Code, which answers in a turn of its own that says
what woke it.

A turn that hits a usage limit fails once, with the time the limit resets, and the thread shows as limited. A minute
after the reset the hub sends it "Your usage limit has reset. Continue where you left off.", unless it's in the trash,
waits on me, has started another turn since, or I switched its Resume chip off; the queue then drains as usual. After
two of those in a row hit the limit again, it stops.

Antigravity's question forms show as question cards and its `update_steps` checklist as the todo list. It reports a spent
quota only as a warning in its reply, so the runner reads the reset time from that text and fails the turn as a usage
limit.

Claude's prompt cache lasts about an hour on a subscription and five minutes with an API key, and a thread used after
that reads its whole history again at full price. When enabled in Settings (on by default), the hub sends `/compact` to
an idle thread over the token threshold shortly before its cache expires, while the summary is cheap. It doesn't while a
Claude usage limit is in force; a thread whose cache outlasts the reset still gets one. A follower isn't told about a
`/compact` the hub sent.

A turn whose machine restarts, sleeps or is destroyed is closed as stopped, and its waiting requests are cancelled. So
is a turn that shows running for a minute with no session behind it, with a notice. The hub keeps each message it sends
a machine until the runner says it took it, and sends it again when the runner reconnects or the hub restarts. Each
message carries an id from the app, which the hub keeps for a day, so one sent twice goes once. The app sends a message
again if its connection dropped before the hub replied.

A thread can follow another: when the followed thread finishes a turn, stops with an error or waits on me, the hub
sends a short message into the follower, which wakes it. A thread started with `threads.start` is followed by the
thread that started it. A thread has one follower, following can't go in a circle,
and a stop the follower asked for isn't reported back to it.

When a thread waits on me, finishes or fails, the hub notifies me, unless one of my apps is open and focused. It sends
Web Push to each browser where I turned it on in Settings, and the same notice to every open app. Pushes are signed with
the hub's own VAPID key, kept with the credentials, and encrypted (RFC 8291), so the push service can't read them. A
browser that can't subscribe to push, like Brave with Google's push service off, gets them only while a corra tab is
open: the tab shows the notice itself, and Settings says so. A finish isn't sent while the queue still holds a message,
after a `/compact` the hub sent, or for a thread another thread follows. Settings pick which of the three to send, and
signing a device out ends its notifications.

## Not built

- Codex.
- Worktrees per thread, commit buttons, a file editor, notifications outside the app, iOS.
- More than one person per hub, git hosts other than GitHub.
