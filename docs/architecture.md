# How Corra works

## The parts

- **Hub** (`crates/corra-hub`): the always-on service. It keeps every thread and its events in SQLite, holds the keys
  encrypted with the master key, starts machines and puts them to sleep, serves the app and each machine its project's
  setup, carries out the agents' Corra tools, and relays everything between apps and machines. It never runs agent code.
- **Launcher** (`crates/corra-launcher`): the image's entry point and PID 1. It runs the hub version it's been told to,
  from Corra's releases, and goes back to the one before when a new one doesn't come up.
- **Runner** (`crates/corra-runner`): on each machine. It connects out to the hub over one WebSocket, runs the harness,
  proxies local git traffic and file transfers, and serves the thread's panel (changes, files, streaming downloads,
  terminal). When started with `--local-socket PATH`, or `--local` for `~/.corra/local.sock` (mode `0600`), it also
  speaks native `AppCall`/`HubToApp` directly to Desktop and keeps the laptop's threads in
  `$XDG_DATA_HOME/corra/copy.db` (default `~/.local/share/corra/copy.db`, one file per hub; `--data-dir` names another
  folder) so they keep working offline and replay idempotently on reconnect. It updates itself from the hub once nothing
  has needed it for two minutes and nothing runs in the background, or on demand from Settings or the project page. On
  Linux it starts as a small parent that reaps orphaned processes, since a machine's PID 1 may not (Modal's doesn't).
- **App** (`web`, SolidJS): the PWA the hub serves. An app on a different build than the hub's saves its drafts and
  reloads.
- **Desktop** (`desktop`, Electron, Linux x64): loads the bundled `web/dist` locally over `corra-app://local/` and
  proxies `/auth/`, `/download/`, `/upload/`, `/media/` and `/blob/` requests to the active hub from the main process. A
  file goes on as a stream, with its size in `x-corra-size`: Electron reads one sent by XHR into memory whole, tells
  nothing of its progress, and ends a cancelled stream as if it were complete, so one shorter than its size is cut off.
  Each window talks to one server: the local runner, over its own pipe through the main process, when the runner is
  paired with the active hub; otherwise the hub, or the runner alone when no hub is set up. The main process tells
  windows when the runner comes or goes, and a window switches between the runner and the hub to follow it. Through the
  runner, a window sends `use_hub` with its sign-in, which the runner keeps in memory only. The runner passes its calls
  to the hub, and when the hub doesn't answer within two seconds or drops, serves it from the copy: the laptop's own
  threads keep working, and messages to cloud threads wait until the hub is back. The runner owns its paths, flags and
  service: Desktop asks `corra-runner paths` where the local socket, uploads and image copies are, and starts, pairs and
  restarts it with `corra-runner up`, `pair --service` and `service restart`. Pairing stops the offline runner and
  starts the hub-connected runner as a user service on the same socket and data, so threads started offline sync to the
  hub. At launch Desktop checks the runner first (`ensureRunner` in `desktop/src/main/runner.ts`): it keeps one that
  answers `paths` and either prints Desktop's version from `--version` or has a token file, since the hub updates a
  paired runner. Otherwise it installs its own release's `corra-runner` into `CORRA_RUNNER_BIN` or
  `~/.local/bin/corra-runner`, never restarting one that is already running, and Settings shows why if that fails. It
  then starts the runner if it isn't running. Once the app is connected to the hub and the runner and this computer
  isn't paired, Desktop pairs it. Its config remembers each hub it paired with or found paired, so a computer removed in
  Settings › Machines stays unpaired; a failed attempt is tried again at the next launch. Everything Desktop offers the
  app is one typed contract, `desktop/src/shared/bridge.ts`, which its main process, preload and the app all check
  against. It checks spelling with the English dictionaries it ships, never one Electron would fetch from Google, so in
  another language nothing is checked. It also handles multi-hub switching, the system tray, pop-out thread windows and
  signed self-updates. With no hub saved it starts on hub setup, until someone picks "Use this computer offline"
  (`prefs.withoutHub`). Its windows stay on the app's own page (`isAppPage`): any other address opens outside, only that
  page's calls are answered (`ipc.ts`), and the page may only record sound, write to the clipboard and keep the screen on.
  A page that crashes reloads, and asks first when it crashed within the last minute. A notification keeps its object
  until it is clicked, closed or its thread is read, since Electron drops a collected one's click. Closing the main window
  hides it in the tray; on Wayland without a tray host (asked over D-Bus with `busctl`) it closes. The right-click menu is
  the app's own (`web/src/ui/desk.ts`), only on Desktop: an element says what it copies with `copies`, `isFile` or
  `offers` (`rightclick.ts`), and Electron's `context-menu` event adds spelling and editing for text boxes. On Linux it reads the Omarchy theme (`desktop/src/main/omarchy.ts`): the palette from `colors.toml` in
  `~/.local/state/omarchy/current/theme/` (Omarchy 3's `~/.config/omarchy/current/theme/` when that's missing), the
  monospace font from `fc-match monospace` and the corner radius from `hyprctl`. It watches those folders and
  fontconfig's and Hyprland's, and sends a changed theme to every window; `web/src/lib/omarchy.ts` turns the palette
  into the app's colours.
- `crates/corra-proto` holds the types everything shares (the app's are generated from them), including the launcher's
  contract with the hub: its socket requests and answers, exit code, health headers and bucket settings.
  `crates/corra-sign` signs releases with hybrid ML-DSA-87 and P-384 keys (its `corra-sign` binary makes keys, signs and
  verifies) and holds the one check of a release, its version name, `SHA256SUMS` and signature, that the launcher, hub
  and runner use. `scripts/release` is the one recipe for a release's version name, files, sums and signature; CI calls
  it for each part. `helpers/modal` is a small Go helper since Modal's SDK has no Rust version.
- `crates/corra-mcp` is a client for remote MCP servers of every protocol version, which the hub uses. See
  [MCP servers](#mcp-servers).

The harnesses and sandboxes Corra supports, and what's particular to each, are in [providers.md](providers.md).

## Inside the hub

`ws.rs` carries messages over the app's and the runners' WebSockets, and answers the app calls that belong to one
connection: subscribing to threads, presence, Web Push subscriptions and sign-in sessions. `calls.rs` routes every other
app call, and each tool call a runner makes, to a method of the hub, which keeps its state private behind those methods;
nothing inside the hub calls back into `calls.rs`. What each app call answers is a type in
`crates/corra-proto/src/reply.rs`, one field of `AppReplies` per call: `calls.rs` names that field for every call, so a
handler that answers with another type doesn't build, and the app's `call()` takes its reply type from the same table. A
machine's status moves only along its lifecycle (`machine_states_before` in `db.rs`), and how an event moves a thread's
status is one function, `status_after` in `hub/runner.rs`. Each timed job (reminders, the machine sweep, compaction,
housekeeping) runs as its own task, so a slow one holds up none of the others. App WebSockets that pass `enc=deflate`
receive zlib-compressed binary frames for messages of 1 KiB or more (`enc=deflate`, which the runner asks for too when
it carries Desktop's messages), and `ping` replies go ahead of queued data frames. The hub pings every connection and
lets go of an app or a runner it has heard nothing from for 60 seconds. A machine has one runner connection. When a
second one comes with the same token, the hub pings the first and lets go of it if nothing comes back within 5 seconds;
if it answers, the second is refused. News for an app that reads too slowly waits in the hub, up to a 128th of the box's
memory (2 to 128 MiB, `Host::most_behind`); past that the hub lets the app go, and it connects again and catches up. The
snapshot and the answers to the app's own calls don't count towards that. An app gets its snapshot first and every change
made since after it, and what it is told about a thread, project or machine last is always the newest saved. Opening a thread sends at most its last 4
turns capped at 600 events (at least one whole turn), leaves the events of folded steps out of the window and sends
their ranges and counts in folds, stubs superseded `item_started` events (keeping id, parent, kind, tool name and
timestamp), defers large tool inputs and outputs (including running tools over 2 KiB of input) until expanded, and
catches up any events committed while the window was sent. The app loads a fold's events with `fold_events` when it
opens it. Subscribes also check the cached tail event's timestamp with `after_ts` and reset on mismatch (rewind or
database restore). Embedded static files send an encoding-specific strong SHA-256 `ETag` for `304` revalidation, and
already-compressed assets such as `.woff2` fonts skip HTTP compression. The compression layer reads a body once more
after its end, which a streamed file answers with a panic that stops the hub, so `finish` makes every body safe to read
past its end before it's compressed.

## Inside the runner

`agents/` runs the harnesses. Each is a `Harness` (in `agents/mod.rs`): where it's installed, how it updates, where its
session files are, and how it runs a session. Claude Code (`agents/claude/`), Codex (`agents/codex/`) and OpenCode
(`agents/opencode/`) each have their own native driver. Antigravity, Grok Build and OpenCode 1 run on the ACP driver in
`agents/acp/`, and each adds what's particular to it through `AcpAgent`. An agent whose extensions say what ACP or this
driver says another way translates them in a `Dialect` (`acp/dialect.rs`), between the process and the driver. All
drivers report turns, approvals, background work and output through `agents/session.rs`, and serve Corra's tools and the
thread's other MCP servers from `agents/mcp.rs`, each on a socket of its own or, for Claude Code, over its control
protocol (see [MCP servers](#mcp-servers)). In `runner/`, `hub.rs` talks to the hub and `desktop.rs` to Desktop's local
socket; a message from either reaches a session by one path, `commands.rs`. Outside `runner/`, `setup.rs` applies a
project's setup and `skills.rs` installs the shared skills; `paths.rs` names the places the runner keeps files. Every
event waits in one queue (`runner/log.rs`) until the hub acks it, and the hub gets each event from it until then. A
runner Desktop uses keeps that queue in `copy.db` (`copy/`), a copy of the hub's data that is the laptop's only thread
store: its own threads, the last three turns of other open threads, and every project and machine, kept in step with the
hub's change log. Each hub the laptop pairs with has its own copy, found again by the hub's address or sign-in, so
nothing of one hub shows on another. The copy also keeps what the hub gives every thread (the shared rules and settings,
sent as `HubMsg::Shared`), so a thread started without the hub follows them and its project's rules. An acked event
moves from the queue into the copy in one step, and Desktop reads the copy with the queued events after it. Any other
runner keeps the queue alone, in `events.db`. A laptop that ran an older runner has its `local.db` moved into `copy.db`
once, and the old file is kept as `local.db.old`. OpenCode keeps every session in one SQLite database per computer, so
the runner starts one `opencode serve` per project (`opencode acp` before OpenCode 2) and gives each of that project's
OpenCode threads its own session on it, with its own folder, MCP servers, model, effort and mode. The server listens on
loopback with a password made for that one process, and stops when the runner does. The driver sends requests to its
[API](https://opencode.ai/docs/build/api) and hears one stream of events, which `opencode/server.rs` splits by thread,
subagents included. When the stream breaks, each thread reads what it missed back from its session's messages, so a turn
never hangs on a lost event. OpenCode watches its config, skills and instructions, and hangs at its start when the
user's inotify instances (`fs.inotify.max_user_instances`, often 128) are used up, so when few are left the runner
starts it with `OPENCODE_DISABLE_FILEWATCHER`: it then hears of such changes only at its next start. Codex, Antigravity
and Grok Build keep one process per thread. OpenCode has one set of MCP servers per folder, so a second session there
would answer the first one's Corra tools as the wrong thread: a thread whose folder another one works in gets a process
of its own. A process exits when its last thread is done with it, and if it dies, each of its threads fails as it would
alone and starts a fresh one at its next turn. A git helper on that process's `PATH` adds each thread's `X-Corra-Thread`
header, reading the thread from the `OPENCODE_SESSION_ID` OpenCode gives every shell command, a subagent's too. The
runner's own OpenCode commands (export, import, titles) run beside it: OpenCode's database is in WAL mode with a
five-second busy timeout, and a command that still meets "database is locked" is tried again a few times. A runner that
has heard nothing from the hub, pings included, for 40 seconds drops the connection and connects again. One whose
machine was frozen asleep or suspended doesn't wait that long: every second it compares the wall clock with the
monotonic one, which stops while the machine does, and connects again when they come apart by over a second.

The hub handles one machine's messages in order, one at a time, so handling one never waits for a thread's send lock
(`Hub::sends`): a rewind holds that lock until the same machine answers. `send_next_queued` takes it when it's free, and
otherwise sends from a task of its own.

## Inside the app

`web/src/lib` holds the app's state and `web/src/ui` its screens; `lib` never imports `ui`. What the app's one
connection sends lands in one store, `state.ts`. How each message changes it is one pure function, `reduce` in
`model.ts`. Messages that change the lists wait for the next frame and are applied together, since each change sorts the
sidebar again; a thread's events and every answer apply what waits first, so the order stays. What the hub tells about
every thread at the start, like when a message was last sent in each, goes in the snapshot, never one message a thread.
A thread's events go through `feed.ts`, which subscribes to the threads on screen and builds each one's
timeline with `timeline.ts`. `connect.ts` opens one connection, the hub's WebSocket or, on Desktop, the runner's pipe
(`chooseConnection` in `runner.ts`), and follows the hub's sign-in; `transport.ts` sends every call over it. Which
screen shows at start (loading, hub setup, sign-in, can't reach the hub, or the app) follows from that state alone,
`screenOf` in `screen.ts`. A thread's status words and tones are in `status.ts`, a machine's in `machines.ts`, links in
`route.ts`, stored preferences in `prefs.ts`, and keyboard shortcuts in `keymap.ts`, which offers a key to app-wide
shortcuts, then the open dialog, a menu, an approval card and the composer. `connect.ts` opens `/app` directly and
checks `/auth/state` only if the upgrade is refused, while `cache.ts` keeps the last hub snapshot and up to 30 recent
threads in IndexedDB per hub origin (tracked with a lightweight metadata index to avoid full-store scans on write) so
reloads paint before the socket finishes syncing (pruned against each hub snapshot, validated by `after_ts` on
subscribe, and cleared on sign-out); `feed.ts` keeps up to 16 inactive threads' histories in memory while protecting
subscribed threads and in-flight fold loads, and drops live events of a thread that isn't open unless they continue what
it has or start at the beginning; unknown thread or project IDs stay loading until a live snapshot lands. The service
worker (`web/public/sw.js`) caches hashed `/assets/*` files cache-first and keeps the last page the hub served with the
assets it names, so an installed app opens without a network. It asks the hub for the page first, and uses its copy only
when the hub doesn't answer within 4 seconds or answers with a server error. Secondary screens load two seconds after
start, or when opened if the browser saves data, behind an inline retry error boundary. The app reloads only when the hub
reports a newer build, no calls are unsent and no draft holds a file: `drafts.ts` keeps a draft's text in `localStorage`
and its pictures in IndexedDB (`corra-drafts`), those of a message still being sent included, while other files live only
in the open page. Files are dropped anywhere
on a thread or the new-thread page (`drop.ts`). Opening a thread closes the notification it left on that device. `conn.ts` treats any
received frame as proof the socket is alive, reconnects once with no delay after a drop, probes when a hidden tab
becomes visible or the browser goes offline with a timeout scaled to measured ping RTT (floor 1.2 s, cap 10 s), resends `send`, `create_thread` and
`create_manager` calls carrying a `client_id` (a client-generated UUIDv7 for new threads) that the hub deduplicates, and `connect.ts`
waits 1.5 s before showing the reconnecting banner unless the browser is offline.

Opening a thread must never look like loading. `early.ts` starts fetching a thread when the pointer rests on its link,
or a finger or the keyboard reaches it, and loads the ten newest open threads soon after the start; one that was just
left stays subscribed for 30 seconds. `ThreadPane` draws only the end that fills the window for the first picture
(`heldBack` in `fill.ts`), builds the rest unseen while the app is idle, and shows it in one go above, so nothing moves;
a thread left scrolled up, with a waiting card or opened at a search hit shows all it draws at once. Turns far from the
view are empty boxes (`resting.ts`): those of an earlier page, those on the way to a search hit, and all but twenty of a
long thread. The ones within one and a half screens are drawn nearest first, one a frame, and each time the line being
read is put back where it was, since not every browser does that itself. An earlier page joins on top (`showEarlier` in
`feed.ts`), so what's there isn't built again, and pages grow while someone keeps scrolling. `keptMarkdown` and `highlightCode` remember what they made. Code gets its colours in a worker
(`colour.worker.ts`), since a file of 200 KB takes seconds on a phone, and stays plain when the worker can't load. A
diff or an edit draws its first 500 lines and the rest when asked (`longlist.tsx`), a folder its
first 200 entries. A forced layout in
the middle of a switch (reading a size or a scroll position) costs more than any of it, so do that in an animation
frame. Every connection between the app, the runner and the hub sends small messages at once (`TCP_NODELAY`); without it
each switch waits one more round trip. A view that asks the hub or a machine for something (files, folders, diffs,
usage, repos, settings) asks through `createKept` (`kept.ts`): it shows the last answer at once, asks again, and changes
only what differs. `answers.ts` keeps the answers in memory and, up to 200,000 characters each and 400 in all, in
IndexedDB. Another build ignores them, since their shape may have changed. A thread's answers go when it's deleted, and
all of them on sign-out. Give `when` for a machine that may sleep, so the view shows what it knew without asking.

What an agent is doing shows as it happens in the sidebar and the chat. The app holds the events only of the threads on
screen, so the hub (`hub/doing.rs`) also sends every app the latest step of each working thread in `doing`: the tool and
a short form of its input without file contents. It reads it from the thread's history after a restart. `steps.ts` turns
a tool call of any harness into words, a kind (reading, searching, editing, running, testing and so on) and its line
count. `step.tsx` draws a step, `agentmark.tsx` an agent with a ring that shows its status, and none when it is idle. A folded run of steps
carries the names of its tools, for its icons.

A thread's sub-threads show as its own work. Each keeps the turn of its starter it was started in (`started_in`), and
the threads of one turn are a group. While a thread in a group works, the starter's row in a list looks like that of a
working thread, with "3 of 6 threads working" where a step would be. Only such groups count, and several add up, so a
thread that has started hundreds never counts its old ones. That line unfolds the group in the sidebar, which keeps its
rows as threads finish until it's folded, or until a new group starts. Otherwise a sub-thread has a row only when it
needs you, failed, is open or pinned, or answered a message you sent it; a settled thread stays in the list while one
under it works or waits. These rules are in `nested.ts`, and `lists.ts` applies them to the store for every list: the
sidebar, wide and narrow, Ctrl+K, the thread card, the project page and the new-thread page. They only change how lists
show a thread. Its own header, Stop, the queue and its machine's sleep go by its own status.

The side panel's Threads tab lists all that a thread started, by day and group, with the start of each one's last reply.
The app asks for those with `last_replies`, for the rows it shows and again as threads finish, so they are in no
snapshot; Desktop reads them from its copy without the hub.

Icons come from Phosphor's duotone set: import `~glyph/NAME` and `web/glyphs.ts` puts that one drawing in the bundle.
Arrows, chevrons, ticks and crosses are Lucide's. A file's icon is Material Icon Theme's, picked by name in
`filekind.ts`. What moves all the time animates only `transform` and `opacity`, which cost no work on the main thread.

Themes come through the hub (`themes.rs`), which checks and keeps their files. `boxed.ts` wraps a theme's CSS in a scope
that stops at `[data-safe]`, the attribute on requests, sign-in and setup. `Scene.tsx` runs its scene in a frame with
`sandbox="allow-scripts"` and a policy of its own (`web/csp-scene.json`), and passes it the messages in `scene.ts`.
`hiddenByTheme` in `theme.ts` looks for a request the theme hides or covers, when one appears and again when it's
answered. [themes.md](themes.md) describes the format.

The Back button closes what is open, one thing per press, then goes to the page before, and only leaves the app from the
thread list. `nav.ts` does this for the whole app. Everything that opens over a page registers there with `closes`, or
with `backCloses` when it handles Escape itself, and has one browser history entry while it's open. Menus and the side
panel do so on phones and touch screens only; dialogs and full screen pictures everywhere. Each history entry carries
the addresses beneath it, so a back arrow goes back to a page instead of adding it again, and a page opened from a
notification or a link has the thread list beneath it. Use `go` for a new page, `replaceRoute` when the page left behind
is done with (a thread that was just started), and `goUp` for the page above. Chrome's Back skips history entries added
before the person has tapped anything, so until then a `CloseWatcher` catches Back instead.

A dialog takes `ref={modal}` (`modal.ts`), which keeps Tab inside it and gives focus back when it closes. A field that a
form opens with takes `ref={takesFocus}`, since the browser ignores `autofocus` once something has focus. A control that
looks smaller than 44 px gets the `tap` class, which makes it that big for a finger only.

What a click opens or says stands beside what was clicked. `spot.ts` knows where that was: `spot()` during the click
itself, the menu's button for an item of a menu, and the pointer for an item of a right-click menu. `popover.ts` turns a
spot into a place that stays in the window. `Popup` and `Dialog` take the spot; a dialog stands in the middle on a phone,
and when it has no spot, as from the command palette. Give it none when it asks about something that can't be undone.

Notes that pass (`toast.ts`) follow the same rule. `pushToast` during a click shows beside it, and work that answers later
takes `toastHere()` before it starts. The note moves along with the button while the page scrolls. When the button scrolls
out of view or is gone, the note stays where the button was last seen. One that nobody clicked for, or that a later
click's note took the place of, is in the corner, above what stands at the bottom of the window: the message box and the
sidebar's last rows say where they are with `ref={atBottom}` (`bottom.ts`). One with an Undo stays 8 seconds and also
answers to Ctrl+Z.

A thread in the trash can be read, forked, renamed and restored, and its agent stopped, but takes no messages or
answers. The hub lets go of its reminders, terminal and temporary machine 15 seconds later (`let_go_of_trashed`), so an
Undo finds them there.

## Machines

A project has one machine, with its repos in `~/projects/<project>/<repo>`. A renamed project keeps the folder it had, and
no other project gets that folder's name. Each provider describes itself in code: its
keys, the kinds of machine it makes, their sizes, disk choices and how they sleep. The app and the manager's tools read those
descriptions, so nothing outside a provider's own file names it.

The first thread, or Wake on the project page, makes the machine: the runner downloads itself from the hub, clones the
repos through it and applies the project's setup, streaming each stage to open apps. After the idle time set in Settings
› Machines (15 minutes by default, 1 to 1440; `CORRA_IDLE_MINUTES` overrides it), at least an hour while a question
waits, or 2 minutes when it woke only to compact, the hub puts it to sleep; on a provider with a time limit it also
sleeps once it's idle within 30 minutes of the limit, and in any case 5 minutes before it. A turn counts as use, and so
do output in its terminal, opening its files and a forwarded port. A thread that is only open on a screen doesn't, nor
does a command or subagent an agent left running in the background, so a forgotten one doesn't run up a bill. The next
message wakes it with its disk as it was; running programs aren't kept, except on E2B, Agent37 and Sail, which keep a
machine's memory. A provider that sleeps by saving a copy of the disk (`sleep_keeps_machine` is false) only makes the
copy in `sleep`; the hub records it and then deletes the machine, so a lost answer or a failed write never costs the
newest copy, and it deletes a copy of a machine that was removed meanwhile. Before it stops a working agent to put its
machine to sleep, the hub checks that the provider answers; if the sleep then fails, the thread says why it stopped. The
hub looks after every machine on its own every 30 seconds, so one that a provider keeps waiting doesn't hold up the
others. A request to a provider has 10 seconds to connect and 60 to answer, one that makes or changes a machine 5
minutes and one that puts a machine to sleep 10 (12 for Modal's snapshots), and what failed says who didn't answer. A
start that got no answer may still have made a machine, so the hub takes back that machine's token, looks for it at once
and otherwise finds it with the unknown machines below; none can join later and be taken for the project's. What last
kept a machine from starting, waking, sleeping or being deleted (`Machine.trouble`) shows under it on the project page
and in Settings › Machines until it works. When the hub puts a machine to sleep, it drops that machine's runner
connection at once, so a wake right after doesn't mistake the frozen runner for a live one. A machine that dies comes
back with the next message, from its last sleep or fresh. A message for a machine that's going to sleep or has lost its
connection waits for it; after ten minutes, or once its provider says it's gone, it counts as dead. One sent to a
machine that slept or died before taking it wakes that machine, or goes on to the next. After it has cost 3 machines
that died before the agent took it, the hub stops, gives it back like any message that can't be sent, and says so in the
thread; the count is saved with the message. A machine the hub was still starting when it restarted is looked up with
its provider: one that connects goes on working, and one that hasn't is deleted before another is made. A machine told
twice to start its runner, as when the hub restarts in the middle of a wake, starts one: the start script holds a lock
while it looks for a runner and fetches it. A setup the hub couldn't start on a machine that did start runs before the
next message goes there. Delete machine on the project page or in Settings deletes the machine and its disk. It first
asks the machine to save the session files the hub doesn't have the latest of, and waits while they arrive: 20 seconds
after the last sign of one, longer by what the runner said is still to come at 1 MB/s, at most five minutes at a time
and ten in all. If some can't be saved, it names those threads and deletes only once told to anyway, and
`machines.destroy` takes `anyway` for that. Deleting a project doesn't wait for its machine: the hub first records that
the machine is being deleted, and keeps trying, also after a restart, until its provider has deleted it. The sidebar
shows a project only while it has threads; New thread starts one in any of them, in the project's folder or any other
folder on its machine. Every ten minutes the hub deletes any machine on its providers that it doesn't know, looking at
each provider by itself. That's why saving a provider's key, or the address of its API, first asks with the new one for
each machine made with the old: a key of another account would make them look gone, and is refused
(`Providers::check_account`) until those machines or the old key are removed.

A disk that was just restored is slow until each part of it has been read once: on Modal a plain read gets about 65 MB/s
then, and several GB/s after. So a wake reads as little as it can and asks for the rest early. The start script sends
the hash of its executable runner, if any (`/dist/runner?have=`), and the hub answers with one only when it differs. A
new machine has five minutes to connect, counted from the last piece of the runner the hub sent it. The runner
keeps the version of each agent Corra installed in `~/.corra/agent-versions.json`, with the program's size and times,
and runs `--version` again only when those change; a program someone else installed may be a shim that stays the same
while what it starts changes, so it's asked every time. When a thread starts on a cloud machine, `warm.rs` has Linux
read the agent's program and the thread's history (`Harness::history`) ahead while the repos and the setup are checked,
which gets about 690 MB/s. That matters most in a long thread: Claude Code reads its whole session file to resume, and
with many pictures that can be 1 GB.

Before the agent runs, three things happen side by side: the project's repos are cloned and their state is recorded for
the checkpoints, the agent is installed or updated, and the thread's pictures and session files are made ready. Stop
ends that wait at once and gives the message back. A clone or an install that had begun goes on by itself, and the next
start waits for it rather than doing it twice. When copying the session files takes over two seconds, the thread says
how far it is, from `starting` in the runner's live status.

The checkpoint before and after a turn starts from a copy of the repo's own index with its times kept, so git reads only
the files that changed. If the index marks files as assume-unchanged or skip-worktree, or holds unmerged entries, the
checkpoint starts from HEAD so it sees their edits too. After a wake it reads them all once, since the restored files
have new inode numbers.

New thread starts with the agent used last. The first time, it's one with a login saved on the hub (the app's snapshot
names them in `logins`), then one installed on the machine, then one that works without a login (`works_without_login` in
`HarnessInfo`). A computer that doesn't use the hub's logins skips the first step.

**Accounts.** An agent can have more than one login. The first is the one in Settings › Accounts (`main`); each other
one is a row in `agent_accounts` with a name and one of the agent's login keys, its value kept as `account.<id>` or, for
a ChatGPT or Grok plan, as a sign-in of its own that the hub refreshes like the first. The account is one of a thread's
settings (`AgentSettings.account`), so it's remembered, synced and passed to nested threads like the model.
`account_login` gives a session that one login and nothing else. A thread whose account was removed says so and doesn't
fall back to another. A machine can ask for the token of a plan's account only while one of its threads uses it.
Changing the account restarts the agent with the same session at the next message, where `sessions_change_account` in
`HarnessInfo` allows it; Claude Code's own question about it is off (`CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG`). Each
account's limits come with it.

**Switching agents.** `switch_agent` changes a thread's agent between turns; only the user does it, from the model menu.
It refuses while a turn or background work runs. The old agent's session is parked with its settings and the last event
it saw (`parked_sessions`), so switching back resumes it as it was. A row in `agent_epochs` marks where the current
agent began (`since`) and the last event it has seen (`handoff_from`). Until a turn of the new agent ends without
failing, each start carries a handoff (`StartSpec.handoff`) that the runner puts before the message and the app doesn't
show: the first request, the newest turns word for word with a line for each tool call, at most 48,000 characters, and
where `threads.read` has the rest. No model writes it. Session files carry the agent they belong to, so a machine
restores only the current one's. Turns from before a switch can't be rewound or forked. A switch counts once a message
uses it: until then `unsaid` keeps the agent that last worked and where it began, so the thread says nothing, isn't
compacted for the agent it left, and switching back leaves its turns and context as they were. The app hides Fork and
Rewind on turns before `agent_since`. The menu shows another agent's models with its efforts, marking the model and
effort last picked for it. A new thread uses the same menu. The handoff goes in a text block of its own: OpenCode gets it
as a synthetic message, and Antigravity, Grok Build and OpenCode 1 get it marked for the assistant only. OpenCode 1
reads a slash command from all of a prompt's text, so for these it waits for the first message that isn't a command.

A thread can also start on a fresh temporary cloud machine instead of the project's persistent one. The hub creates it
for that thread, puts it to sleep when idle like any other, and destroys it once the thread is settled, trashed or
deleted, or its time limit runs out. The agent is told when that is as it starts, and the thread says so when it
happens. Settings › Machines limits temporary machines to 3 per project and 6 in total by
default (each 1 to 100), and a start that would go over either fails. An agent can also put such a machine on a server
it rented, as [below](#a-server-split-into-machines).

A thread stays on the machine it was placed on: its next message wakes that machine, and never runs anywhere else while
the machine exists. A machine is gone only once it was deleted or its provider says so: one whose wake failed and that
can't be put back to sleep shows as failed but keeps its threads, their next message wakes it again, and the hub puts it
to sleep as soon as its provider answers. A thread whose machine is gone, such as a fresh machine that was deleted,
failed or ran out of time, continues on its project's machine at its next message, in the project's folder, with its
whole conversation. Its session files come from the hub; what it left uncommitted on the old machine is gone with it.
OpenCode keeps its sessions in a database rather than files, so its session files are exports (`opencode session
export`, or `opencode export` before OpenCode 2): the session's own, and one for each subagent session it started, found
by the child session IDs in its messages and checked against the child's parent ID. Each export goes to its own
temporary file and replaces the last one only once it reads back. Every save exports the session itself; a subagent is
exported again only when its rows in OpenCode's database differ from those at its last export (`opencode/database.rs`),
and always when the runner can't read that database. What each file held is noted beside the export folder after every
export, so a save that fails or is stopped goes on from there. OpenCode's commands run side by side, as many as a
quarter of the box's memory allows at 160 MiB each, up to one per core. Each gets two minutes and a whole save six; past
that it fails, and everything the command started is stopped. A thread's exports, their upload and the runner clearing
them before a restore run one at a time, and saves asked for while one runs become one, which reads the files as they
are when it begins. A session OpenCode doesn't have, or OpenCode not being installed, leaves nothing to save. A failed
export leaves the hub's copy as it was and keeps the machine, and the thread gets a notice the first time it fails.
Before reopening a session the runner takes the exports from the hub again and imports them into the thread's folder,
the session first and each subagent after its parent, which adds what the machine's own copy lacks and removes nothing.
One this machine exported or imported just like that and still has is left out. When a project changes provider or kind,
its open threads follow it: the hub deletes the old machine once no thread on it is working, waiting for an answer or
busy in the background, and each one's session files are saved, and their next messages go to the new machine as for any
machine that's gone. Until then they stay on the old one. What isn't pushed is lost with it, so the project page first
asks the old machine, waking it without its setup, for what would be lost (`UnpushedWork`) and shows it: commits no
remote has on any
branch, stashes, changed files in every worktree of the project's repos, and files in its folder outside a repo. A check
that fails counts as not checked, never as clean. Only a change made this way takes open threads along: a machine an
older hub left behind, having said its open threads keep it, stays until they're settled (`machines.replaced_at`).
`projects.save` refuses the change while anything would be lost, unless `lose_unpushed` is given. A size someone chose
moves with the project; otherwise the project gets the new provider's usual one.

The line that pairs a computer runs `/pair/<code>` from the hub, which is `crates/corra-hub/src/pair.sh` with the hub's
address and the code filled in. It downloads the runner from `/pair/<code>/runner`, which works while the code does, and
runs `corra-runner pair --service`. Only that last step uses the code up, and wrong codes count as wrong sign-in tries. A
runner whose token the hub refuses, because the computer was removed, asks again every 5 minutes instead of every 15
seconds, and `corra-runner unpair` stops it for good.

A paired computer gets its own project, named after it, when it pairs (or, added from the hub's command line, when it
first connects), running there with its folder at `~`; other projects can run on it too. Pairing the same computer again
(matched by its `computer_id`, or the token it already had) reuses its machine, project and threads, keeps its settings
and replaces its token; one removed in Settings › Machines is destroyed, so pairing it again makes a fresh one. Threads
Desktop starts on it while the hub is away join its own project. Agents use that computer's own logins unless "Use the
hub's agent logins" is on for it in Settings. With "Apply Corra's setup on this computer" off, Corra clones the repos of
the projects that run there; a project's setup script and the shared skills wait until it's on. The shared rules and the
settings an agent takes per session reach Corra's threads either way.

### A server split into machines

A server runs `corra-runner server run` as `corra-server.service`, which keeps a WebSocket to the hub at `/server` and
does what the hub asks (`ServerWork` in `corra-proto/src/server.rs`): prepare the base system, then make, start, pause,
delete or look at a machine. The work itself is one bash script, `corra-runner/src/server/server.sh`, carried in the
runner. The runner inside each machine is an ordinary one with its own connection to the hub, so nothing after `start`
differs from any other provider. The provider `server` offers each server as a kind.

- **Files.** Everything is under `/var/lib/corra-host`. The base system is Ubuntu's own base archive, checked against
  its checksum, plus the hub's setup script; it's named by the hash of that script, so a changed script builds a new
  one. It's built without IPv6, which machines don't have either, since some downloads refuse a cloud's IPv6 addresses.
  A machine is a plain folder with a copy of it. The copy is unpacked inside the machine's own range of user IDs,
  so its files belong to the right users on any kernel and file system.
- **Walls.** Each machine is an unprivileged LXC container with 65,536 user IDs of its own. It keeps the capabilities
  Docker needs, which count only inside it. AppArmor or SELinux is used as the server has it: LXC 6's generated profile,
  a profile of Corra's for LXC 4 and 5, or `spc_t`.
- **Network.** A bridge `corra0` on 10.77.0.0/16 with NAT, and one `nftables` table that closes the server itself, the
  other machines and `169.254.0.0/16`, where clouds keep a server's metadata. The runner checks it every 10 seconds,
  since a firewall that reloads can drop it.
- **Sleep.** `pause` freezes the machine and pushes its memory out, to swap or back to files; Corra makes a swap file
  when a server has none. `start` thaws it.
- **After a restart.** Machines run as `systemd-run` units, so restarting or updating the server's runner leaves them
  alone. When a server connects, the hub asks for the state of each machine it thinks is awake, and one that stopped, as
  after a power cut, is started by its next message.
- **Updates.** The server's runner replaces itself with the hub's build when it's doing nothing.

The pasted line runs `/server/<code>`, which is `corra-hub/src/server.sh`. It downloads the runner and runs
`corra-runner server join`, which checks the server, installs LXC and only then uses the code up, so a line that failed
can be pasted again. A rented server gets the same line as its first-boot script. At DigitalOcean and Hetzner the hub
adds an SSH key nobody holds when the account has none, since DigitalOcean would otherwise email a root password. What's
particular to each company is in `crates/corra-hub/src/rent.rs` and `rent/`.

**Giving one back.** Deleting a rented server marks it as leaving and removes its machines at once. The hub then asks
the company to delete it, every 30 seconds for ten minutes and every ten minutes after that, and forgets it only once
the company says it's gone. An Advin order that failed can still turn into a server hours later, so the hub keeps
looking for three days and cancels it when it comes; one that did turn into a server is asked about until Advin no
longer lists it, however long that takes. Until then the server stays in Settings with the last answer, and someone can
have Corra forget it. Each order carries a name of its own, saved before it's placed: when the company's
answer is lost, or the hub stops before saving the server's ID, the hub finds the server by that name. The first-boot
line's code is saved as a hash too, so a server can still join after the hub restarted.

**Servers agents rent.** With a key saved for a company and "Servers agents rent" above zero, every thread has
`servers.rent`, `servers.list` and `servers.change` (`renting.rs`, `hub/rentals.rs`), and none of them asks the user. An
agent says what it needs and for how many hours, at most 14 days. The hub asks every company it has a key for, takes the
cheapest plan that fits, counting a euro as a dollar, and refuses one that would cost more than the limit in Settings.
An agent can name the company instead. The thread is woken when the server has connected. When an order fails, or the
server hasn't connected within 8 minutes, that one is given back and nothing else is ordered: the thread is told why and
what each company charges for one that fits, and decides itself. A thread
started with `workspace` fresh and the server's name in `on` gets a temporary machine on it, which doesn't count toward
the limit on temporary machines. The server is given back when its time is up, or an hour after the last open thread on
it is settled. An hour before the end, or a quarter of the whole time when that's shorter, the thread that rented it is
told which threads have work that isn't pushed, and those threads get a notice and a notification.

### The phone

The hub can run one Android phone for all its threads: an Agent37 VM from the `agent37-android` template (Android 14
with `adb`), turned on and sized in Settings › Machines. It's an ordinary machine with no project, running Corra's
runner, which drives the phone with `adb`; turning it off deletes it, and a new size applies at its next wake. While
it's on, every thread gets the `phone.*` tools: start, screenshot, the screen's elements, tap, swipe, type, key, install
an app, forward a port, and stop. A thread holds the phone from its `phone.start` until its turn ends, and another
thread's call is refused with the holder's name; a holder whose thread has gone is let go. An app to install is an
`.apk` of at most 500 MB on the calling thread's machine, sent through the file transfer machines already use. A
forwarded port reaches the calling thread's machine through the hub's tunnels, belongs to that thread, and closes when
it lets go of the phone. Each end of a tunnel has at most 1 MiB on its way that the other end hasn't written out yet
(`TunnelTook`), so a slow side holds the fast one back; for a runner from before API 15, which doesn't say what it took,
the hub answers itself. A runner that loses the hub closes its tunnels. The phone wakes on `phone.start` or when someone
opens the Phone panel, and waits for Android to finish booting and draw its screen. It sleeps after the configured idle time without a thread's phone call or a tap
or keystroke from the panel, and never while its panel is open or a thread holds it. The Phone panel, beside Changes,
Files and Terminal, shows the live screen, takes taps and typing, names the holder and lets you take it over.

## Dictation

The microphone in the message box turns speech into text on the hub (`dictation/`), the same way on every device. The
speech model is Cohere Transcribe 2 Nano (335 MB) by default. Settings › General also offers its Large (1.4 GB) on a
server with about 4 GB of memory, and Qwen3-ASR 0.6B (590 MB), which is told the names someone uses. The hub downloads
it from Hugging Face the first time someone dictates or picks it (`model.rs`): a fixed version checked against its
SHA-256, carried on after a cut or a restart, with its progress in every app. It keeps one model, and uses the old one
until the new one is whole. A hub without a volume downloads it again after a redeploy.

`helpers/speech` runs the model: a small static program around
[transcribe.cpp](https://github.com/handy-computer/transcribe.cpp), built for three levels of x86-64 (SSE4.2, AVX2 and
AVX-512) and packed inside the hub, which unpacks the one its processor can run. `engine.rs` starts it when the
microphone is tapped and stops it after 5 idle minutes, since an open model takes 0.4 to 1.6 GB of memory. It reads the
names to expect and 16-bit sound at 16 kHz on stdin and answers each piece with a line of JSON. It gets no environment
variables. Each time it opens a model it is timed on a second of silence, since one server hears a phrase in half a
second and another in fifteen. A phrase gets 3 seconds more than three times what it should take at that speed, or at
the speed of the latest ones; then the program is replaced and the phrase tried once more with twice as long. While it
waits the hub tells the app every 10 seconds that it is still at it, as the app gives up after 45 without news.

Cohere's models are asked for their `clean` style, which leaves out fillers, repeats and false starts, so the text is
what someone meant rather than every sound they made. Qwen has no such style and ignores the request. A model can get
stuck on a word and write it until something stops it, which would outlast the hub's patience. So the program stops
Cohere's at 40 tokens and 20 more per second of sound, more than anyone can say, while Qwen stops itself when it
repeats. The program then gives the text it has, marked as cut. The hub takes an answer as stuck when it was cut, or
when the same words come 12 times in a row (`unlooped` in `tidy.rs`), as real stutters stay below that. It keeps what it
had heard before, and hears the new phrase again by itself, which is usually enough. When that gets stuck too, its text
counts with the repeats taken out.

The app (`dictation.ts`) sends the sound in pieces of 0.3 seconds, each with its place in the recording, and keeps it
until the hub has settled its words. So after a lost connection it sends the rest again, to a restarted hub too, and no
word is lost or doubled. The hub (`voice.rs`) finds the pauses and transcribes at each one, or at the quietest moment
when someone talks for 15 seconds without one. A pause says nothing about the sentence, since people stop to think in
the middle of one: silence is cut to a breath before the model hears it, and each phrase is heard again together with
what follows it. A sentence is settled (`sentence.rs`) once its full stop is still there after three more words, so only
the last one changes on screen. A sentence too long for the server to hear again in 2.5 seconds is cut at a pause and
goes on without a capital. A pause of more than 5 minutes settles everything. A noise shorter than 0.12 seconds, like a
click, is skipped. Sound counts as speech when it's three times as loud as the room and above -48 dBFS. Between -60 and
-48 dBFS, where quiet microphones and typing, fans and rooms overlap, it only counts up to a quarter of a second after
something that repeats itself at the pitch of a voice (70 to 400 Hz), as vowels do and those noises don't. A limit of
-60 dBFS alone keeps the model listening to typing and hides the pauses in a noisy room. The app says so when 20 seconds
of talk bring no new words (`wordless`), when the microphone gives no sound for 8 seconds, and when it stops. `tidy.rs`
drops the ums and stutters a model still writes, and puts back a space it left out after a full stop.

`names.rs` writes a project's own names the way the project does: "orbit cache dot ts" becomes `OrbitCache.ts`. The
runner lists file and folder names, branches and packages when the microphone is tapped; the hub adds its projects and
repos and keeps the list in its data folder for when the machine sleeps. Only an exact match counts, letter for letter
without spaces, signs and case, and never one made of everyday words (`everyday.txt`), so ordinary speech stays as it is.

`own.rs` learns the names someone uses from the messages the hub has, at most every 10 minutes when the microphone is
tapped (`messages.rs` reads up to 1,500 of theirs and 3,000 of the agents'). There is nothing to set up and no list to
keep. A word counts once someone wrote it and agents wrote it in at least three messages, so a typo doesn't. It's
spelled the way agents spell it inside a sentence. A word from the English dictionary counts only when agents nearly
always write it with a capital, like Modal. A word that sounds like another one agents use ten times as often is taken
for a mishearing of that. Messages that aren't mostly English teach nothing. The names of projects and repos count too.

They are used twice. Qwen gets up to 50 of them with each phrase; Cohere's models can't take any. When it recites that
list instead of listening, the phrase is heard again without it. Then a word that is neither English nor known, and
sounds like a name with at most one to three letters different (`sound.rs`), is written as that name; when two names fit
equally well, it stays. A sentence that isn't mostly English stays as it is. When someone changes such a word back
before sending, the hub keeps the pair in `dictation_left` and never makes that change again.

`english.txt.gz` is made from [SCOWL](http://wordlist.aspell.net/) 2020.12.07: its American, British, Canadian and
Australian words up to size 60, and the names it writes with a capital up to size 40. SCOWL's licence is in
`english.LICENSE`.

Desktop's runner reads the hub's messages before it hands them on, and one from v0.30.0 or older drops a whole message
over a speech model it doesn't know. An app connection from such a runner lacks `news=1`, and the hub tells it Large
where it means Qwen (`known_to_older_runners`).

A dictated message carries the part `dictated` before its text. The chat doesn't show it; the runner turns it into one
line that tells the agent a word may be misheard. Runners from before API 11 don't get it.

A message one agent sends another, and the prompt of a thread it starts, carries the part `sender`: the sending thread's
id, title and project. The runner puts a line with these above the message, so the agent knows it isn't from the user.
Corra's own notes start with `[corra]`, and the hub takes that off the front of an agent's message, so it can't pass for
one. A runner from before API 13 gets the line as text. A `/compact` goes as it is.

## A project's setup

Every cloud machine starts from its provider's own ready-made image; Corra builds none. The hub's start script
(`providers/mod.rs`) installs git, curl and the CA certificates with `apt` where the image lacks them, as root or through
`sudo`, sets the environment agents expect (`LANG`, `IS_SANDBOX`, no self-updates, `~/.local/bin` and mise's shims on
`PATH`), then fetches the runner from the hub and starts it with `--managed`. The runner gives git a name and email for
commits when the machine has none. Anything else a project needs, like a compiler where the image has none, is its setup
script's to install.

A project names its repos, its rules (what its agents read first), its env vars and an optional setup script. The hub
keeps them and hands them to the project's machine, which applies them when it's made and at each wake, again when the
project changes while the machine is awake, and on **Run again** under Last setup. A message that woke the machine waits
until it's done. A machine woken only to show a file or to look for unpushed work sets up before its next message
instead. A paired computer applies a project's setup the first time a thread of that project starts after it connects:
its repos always, and the rest only while "Apply Corra's setup on this computer" is on for it.

The runner clones the repos into folders that are missing or empty, and leaves a folder that already holds other files
as it is, saying so in the log. It clones several at once, as many as a quarter of the box's memory allows at 256 MiB
each, up to one per core, and tries a clone that moved nothing for a minute again. Then it runs the script with `bash -e`
in the project folder, with the project's env vars, `CORRA_PROJECT` and `CORRA_PROJECT_DIR`. The shared skills
install meanwhile. A cloud machine without mise gets the newest from npm into `~/.local/bin` once the script names mise,
along with `libatomic1`, which Node's own builds need and small images lack. Two projects can be set up at once, but
their scripts run one after the other, since both may use the machine's package manager. A setup that had nothing to do
leaves the last one's log in place. A repo's own `mise.toml` is the script's to install, with `mise install`. The script
runs again when it changes, on **Run again**, and at the next setup after it failed, so it has to be safe to run twice.
In the script, `MISE_GLOBAL_CONFIG_FILE` names a new file in `~/.corra/setup/<project id>/`, so what it installs with
`mise use -g` or sets with `mise set -g` lands there and never in the user's own mise config. When the script works,
that file becomes `mise.toml`, so a tool the script no longer names is gone; when it fails, the last one that worked
stays, or what it got done if none has. It reaches only Corra's own processes for that project, its threads' agents and
their terminals, through `MISE_SYSTEM_CONFIG_FILE` and mise's shims first on `PATH`. mise reads it as its system config:
a repo's own mise config, and on a paired computer the user's global one, win where they name the same tool.

A clone is made in a hidden folder beside its own (`.corra-clone-<id>`, in `clone.rs`) and takes its name only once it's
complete and on disk, so one that was killed never passes for a repo. The clone holds a lock on that folder, which git
keeps even when the runner that started it is gone; a later start clears the hidden folders nobody holds. Files that
appear in the target meanwhile stay, and the log says so. A folder above that can't be written to, a target on a disk of
its own, or an empty target some program works in is filled in place instead. A repo an older runner left half made is
cleared and cloned again only when nothing in it is anyone's (no commit, branch, file, staged file, setting or hook of
its own, and no checkpoint that saw a file) and no program uses it; otherwise it stays and the log says so.

Corra never fetches or pulls in a clone it made; that's the agent's to do.

Every agent can read, change and run its own project's script with `projects.setup`, which runs it on the machine the
agent is on. That gives it nothing new on a cloud machine, where it is root already. A paired computer runs as the user,
so a script an agent changed (`script_by`) isn't run there until someone presses **Run it**, in the thread or on the
project's page, or saves the script in the app; a manager's change doesn't wait.

The hub keeps the last result for each machine (`setups`). The project page shows the one of the project's own machine,
and a thread shows a failure on the machine it runs on until you dismiss it or a later setup there works.

Before projects held their own setup, a setup kit from a GitHub repo wrote rules, skill links and Claude Code settings
into the home folder. The first time a runner connects, it removes what that kit left, once (`cleanup.rs`, versioned in
`~/.corra/cleaned`): on a machine Corra made, the kit's `~/.claude/CLAUDE.md`, `~/.gemini/AGENTS.md`, skill links, the
keys it merged into `~/.claude/settings.json`, the `AGENTS.md` and `CLAUDE.md` it wrote into project folders and
`~/.corra/kit`; on a paired computer, only its skill links into `~/.corra/kit` and that folder.

## Shared agent settings

Settings › Agents holds what every agent gets: shared rules, skills (folders with a `SKILL.md`), a git identity, and
whether agent memory, AI attribution and telemetry are on, all off until turned on. The hub keeps them, skills as files
in its database. Every thread gets the rules, the git identity and the three switches. Skills land on cloud machines, and
on a paired computer while "Apply Corra's setup on this computer" is on for it; turning it off takes back what Corra put
there.

What an agent allows per session is set when the runner starts it, so its files in the home folder stay as they are:
the rules join Corra's own system prompt, the git identity is the session's `GIT_AUTHOR_*` and `GIT_COMMITTER_*`, and
memory, attribution and telemetry go through each agent's own flags, environment or config override. A project's setup
lists the skills' files by SHA-256, and the runner fetches the ones it lacks from the hub's `/runner/skill/<sha256>`
through the transfer gate, many at once, and puts a skill in `~/.corra/agents/.claude/skills/` once all of its files are
there, so one that fails leaves the others in place. Skills hold up to 5 MB each and 50 MB together. Claude Code loads
them through `--add-dir`. Codex, OpenCode, Grok Build and Antigravity read skills only from folders in the home folder,
so the runner links them into `~/.agents/skills` (Codex, OpenCode and Grok Build) and `~/.gemini/skills`, and leaves
alone any skill there it didn't link. Codex reads its telemetry settings only when its app-server starts, so with
telemetry off the runner passes those settings directly as `-c` flags to `codex app-server`. The short runs that title a
thread, list models or past sessions, bring one in or sign in follow the telemetry switch as a session does.
Antigravity's usage check can't: `--disable-telemetry` works only with `agy acp`. What an agent can't do is in its
`HarnessInfo`, and the page says so next to the setting.

Corra keeps each agent's own self-update off on every machine; the runner updates the agents it installed itself, as
Updates below describes.

## Keys and permissions

Machines aren't trusted: their agents run whatever a model decides, on code and pages from anywhere. So the hub keeps
the keys, and a machine holds only the keys its agents need, its project's env vars and its own hub token. That token
reaches only its own threads. Whoever has the access key has the hub. Settings lists every signed-in device, and signing
one out ends it at once.

An env var is saved once in Settings with a label, the variable it sets and a value that's never read back, then
attached to the projects that use it. Every open app gets the new list when one is saved or removed, whether in Settings
or by an agent.

Every key the hub keeps has one kind in `crates/corra-hub/src/keys.rs`: an agent login (`AgentKind::logins` names each
agent's, in order of preference, with the variable it sets), a cloud key (each provider declares its own), a hub service
(Exa), or an internal key the hub writes itself (its GitHub, ChatGPT and Grok sign-ins, the Web Push key, the master
key's check value, machine tokens and env var values). Settings sets and lists only the first three, and changing an
agent login rechecks that agent's usage. The hub keeps no key outside the registry.

Claude Code's subscription token is the one `claude setup-token` prints on any computer with Claude Code: the user
pastes it in Settings › Accounts, and the hub saves it as `claude.token`.

Codex and Grok Build sign in to their plans once on the hub (`crates/corra-hub/src/plan.rs`), each through its company's
device-code OAuth; `plan/chatgpt.rs` and `plan/grok.rs` hold what differs. For Codex, Settings › Accounts shows a short
code and link to `auth.openai.com/codex/device` while the hub polls OpenAI in the background, exchanges the approved
code with its PKCE verifier, extracts account and plan metadata from the token claims, and stores the tokens. The hub
hands out access tokens with at least ten minutes left; below that (or on a forced refresh after a 401, deduplicated per
token/recent refresh) it refreshes one at a time under a 15-second timeout and saves each rotated pair in one write.
Whoever waited while a refresh failed gets that failure for the next five seconds instead of trying in turn. A
background check also refreshes a sign-in whose tokens are more than seven days old or have expired, so an unused one
stays alive. A refresh answered with 401 or a permanent token error ends the sign-in, and Settings asks to continue with
ChatGPT again. The refresh token never leaves the hub: a machine that uses the hub's logins gets `CORRA_CHATGPT_AUTH=1`,
and its Codex driver asks the runner in-process for fresh credentials (`Hub::agent_token`), passing them to `codex
app-server` via `account/login/start` (`chatgptAuthTokens`) and serving `account/chatgptAuthTokens/refresh` callbacks on
demand. When ChatGPT isn't signed in, `codex.access_token` (`CODEX_ACCESS_TOKEN`) uses the same `chatgptAuthTokens`
login path before falling back to `openai.api_key`.

For Grok Build the code is entered on the page xAI names, and the hub keeps and refreshes the tokens the same way, by
the lifetime xAI gives with each. The machine gets `CORRA_GROK_AUTH` with the account. The
runner serves that account's access token on a socket only its own user can open, `~/.corra/mcp/grok-<account>.sock`,
and `grok` fetches it by running `corra-runner grok-token` (`GROK_AUTH_PROVIDER_COMMAND`), which asks for a new one when
`grok` says the last was refused. No token is written to the machine's disk. When the hub has no Grok sign-in, a thread
gets `xai.api_key` instead; it never gets both. [Providers](providers.md#harnesses) has what xAI counts such requests
as.

Every machine, cloud or paired, gets the hub's GitHub sign-in and uses it itself, for `gh` and git, in every repo the
account reaches and with everything it may do. Nothing asks before a push, a merge or a delete; the shared rules and the
project's say when an agent should. The machine gets the access token and never the refresh token. The runner (`gh.rs`)
writes it to `~/.corra/gh/`: `hosts.yml` for `gh`, and `git-login` for a credential helper for github.com and
gist.github.com. Agents, terminals, clones and the setup script reach both through `GH_CONFIG_DIR` and `GIT_CONFIG_*` in
their environment, so the user's own `gh` and git settings stay as they are. Both files are read at each use, so a
running turn works on when the token changes. While the hub isn't signed in the files are gone, and `gh` and git do what
they would without Corra. A machine without a `gh` of its own gets the newest one in `~/.corra/gh/cli`, checked against
its release's checksums. A workflow that runs on any branch runs that branch's code with the repo's secrets, so secrets
belong in workflows that run only on the default branch or tags.

Clones made by a runner from before `RUNNER_API` 17 have the hub as their `origin`. Until that runner has updated,
`/git/` on the hub (`older_git.rs`) passes their fetches and pushes on to GitHub with the same sign-in, for a machine's
git token (`cg_…`), which only such a runner is given. A newer runner points those clones at GitHub before their next
turn. `older_git.rs` can go once no machine runs such a runner.

Hub, runner and launcher TLS connections prefer post-quantum key exchange (`X25519MLKEM768`) with `X25519` fallback.

Beside the harness's own tools, agents get Corra's over MCP: `github.checks`, which can wake the thread once CI is done,
`github.repo.create`, which adds the new repo to the thread's project at once, `secret.request`, `files.download`,
`files.show`, the thread tools, one-shot reminders (`reminders.set`, `reminders.list`, `reminders.cancel`),
`usage.limits`, which reads the same limit windows as the sidebar's usage popover for the thread's agent or every agent,
and Exa web search tools when `exa.api_key` is saved in Settings. The hub asks Exa for its list of tools hourly, beside
the messages that need it, and keeps the last one while Exa doesn't answer, so a slow Exa holds up only the first
message after a start or a new key. A requested secret goes straight to the machine, which keeps it a day in the asking
thread's folder in `~/.corra/secrets/`; the hub never stores it. The hub checks each call against the tool's own schema
(`tool_input.rs`): it refuses a field the tool doesn't have, a wrong type or a value that isn't on offer, and reads a
number or `true` sent as text as what it is.

OpenCode asks which service may search the web before its first search on a machine, apart from its permissions. The
runner answers "any" for it, and a service named in the user's own OpenCode config isn't asked about.

Claude Code and Codex run Corra's tools in every mode without asking, since Corra asks for what needs a yes; the others
go by their own mode. A call can wait hours for the user: Codex is given a day per call, and the runner tells an agent
that asks for progress every 20 seconds that the call still runs, which keeps OpenCode from giving up.

No agent gets the tools' definitions up front: each reads one when it first needs it, in its harness's own way, so the
definitions cost a conversation nothing until then. What every agent does get is the name of every tool its thread has,
grouped by what they're for, in the runtime text Corra adds to its system prompt (`context.rs`). A tool that fits no
group is listed under "More". The tool server also says in two sentences what Corra's tools are for.

Everything else an agent does is governed by the harness's own permission mode, picked per thread; Corra adds no
approvals of its own. In Bypass permissions Claude Code still asks before an `rm` it can't check, unless
`CLAUDE_CODE_EVEN_MORE_DANGEROUSLY_SKIP_PERMISSIONS` is `1` in the thread's or the runner's environment. Bypass
everything (`bypassEverything`) is Corra's own: Claude Code runs in Bypass permissions, and the runner allows those
deletes itself. A runner older than `RUNNER_API` 8 gets Bypass permissions instead. A thread's keys, env vars and tools
are fixed when its process starts, and an idle thread restarts on the same session to pick up changes. A running turn
that calls a tool the hub no longer has hears the current names instead.

An approval card offers **Allow for this session** only when the agent says what that would allow (`for_session` in the
request), and the answer allows exactly that. For Claude Code it's the rules and folders it suggests with the request,
kept to the session. A change of mode it suggests is left out, and so is everything when it marks the request as one to
allow only once, like a risky delete, or suggests nothing. Codex allows the same command, the same files or the
permissions it asked for, and the card follows the decisions Codex offers. For OpenCode the runner itself remembers the
same command, files or tool until the session ends, since OpenCode's own "always" is kept for the whole project. The
agents that speak ACP never get it: their "always" means remember, not this session. **Allow once** never picks that
option, and neither does an approval that a bypass mode answers.

A press that grants something counts only once the card has been in view and still for a second before the press began,
by pointer or by key: `RequestCard` in `web/src/ui/Requests.tsx` has it from `web/src/lib/still.ts`. Until then that
button is pale. Deny works at once. While a waiting card is in view, the thread doesn't follow its newest line, so the
card stays where it is while the agent writes.

A machine can't speak for the hub. The hub drops a request or an answer from a machine that carries one of the hub's ids
or one of its actions, and takes only what a machine can know from its status messages. It passes a thread's status on
at most four times a second, the newest last.

What the hub tells an agent is a note (`hub/notes.rs`), saved in `hub_notes` in the same transaction as what it tells
of, so after a crash either both hold or neither, and a note that wasn't sent is sent then. Stopping a thread or
removing its computer doesn't hand the hub's notes back as the user's text: the next turn hears them. A note read in a
turn that was cut short is kept until the next turn starts, since the agent may still say it never saw it.

A thread shows the permission mode its agent is really in. Claude Code answers each change of mode with the one now on
and says when its mode changes by itself, as when a plan is approved, and the runner passes that on. When it refuses a
mode, the thread goes back to the one it's in, with a notice that says why. Claude Code takes Bypass permissions in a
running session only when it was started ready for it, so the runner always starts it that way
(`--allow-dangerously-skip-permissions`). As root, Claude Code refuses that unless `IS_SANDBOX=1` says it's in a
sandbox. Cloud machines set it, and the runner sets it for every Claude Code session it starts as root, so a thread on a
computer paired as root skips permissions too.

A file an agent shares with `files.download` downloads through the hub. In a browser the browser takes it from there.
Desktop saves it itself (`desktop/src/main/downloads.ts`): into the Downloads folder under a free name, with its
progress and Cancel on the card. It opens only the kinds of file in its list, never a program or a shortcut, and a file
already on that computer gets Open and Show in folder instead of Download.

With `files.show` an agent puts a picture (up to 16 MB) or an HTML page (up to 8 MB) into the chat itself. The hub reads
the file once and keeps it as a blob named by the thread's `shown` item, so it still opens when the machine sleeps or
the file is gone, and goes when the thread is deleted. A page is hostile input: it runs in an iframe of `page.html` with
`sandbox="allow-scripts allow-forms"` and the policy in `web/csp-page.json`, which leaves it no origin, no address to
load from or send to, and no way out of its frame. No policy covers WebRTC, so `page.html` takes it away before the page
runs and removes every frame made inside the page, where it would be back; Desktop turns it off as well. Safari still
opens empty connections for `preconnect` links. The app's own policy keeps the frame from leaving the hub. The app
fetches the HTML and hands it over in a message (`ShownCard.tsx`), so the hub never serves an agent's file as a page.
All a page can tell the app is its height, capped at 640 px, and that Escape was pressed. A page that takes the keyboard
while you type elsewhere is stopped. A copy on a computer whose runner is older than `RUNNER_API` 8 holds a download
card instead.

### Env vars an agent saves

A normal agent keeps an env var for its own project with `env.set`: a name and a file on its machine, such as the one
`secret.request` returned, never the value (`crates/corra-hub/src/own.rs`). It already has the value, so nobody is
asked; the thread shows a line. If the project has that variable and no other project uses it, its value changes.
Otherwise Corra saves a new one for this project, in place of one it shares, so another project's value never changes.
`env.remove` deletes one that no other project uses. A project's env vars also reach its threads on a paired computer,
so a name that decides which programs start, what they load or where they connect (`PATH`, `LD_PRELOAD`,
`GIT_SSH_COMMAND`, a proxy) is refused, and so is one that Corra or the agents read themselves, like `ANTHROPIC_AUTH_TOKEN` or
anything else that starts with `ANTHROPIC_`, `CODEX_` or `CORRA_`, since it could change the account every agent in the
project uses.

### Managers

A manager is a thread that can do everything in Corra, in every project: the tools that manage it (projects and their
setup, machines, env vars, the shared agent settings, renting servers), every thread, and files on any machine. There
can be many. Only an app makes one (`create_manager`), turns a thread into one (`make_manager`) or turns one back
(`end_manager`); no tool can, and a thread started by any thread is a normal one.

**A manager's home.** A thread is a manager when its project is a *home*: a row in `projects` with `trusted` set, made
with the first manager that runs there and deleted, with its machine, when the last one leaves
(`crates/corra-hub/src/hub/managers.rs`). The home gives managers what a project gives its threads, by the same code: a
machine with its size and sleep, env vars, a setup script and usage. Managers on one machine share one home, so they
share those too. `ManagerPlace` says where a manager goes: `new` makes a home with its own cloud machine, `shared` joins
a home that's there, and `computer` joins the one on a paired computer, or makes it. An app changes a home with
`update_project`, and a manager with `projects.save`. Apps get homes in the list of projects, marked `trusted`.
Everything else that takes a project refuses a home: starting or moving a thread there, deleting it, and bringing
sessions in.

**Name and rules.** Each manager has its own, also beside others on one machine. `create_manager` takes a name, which is
the thread's title and keeps the agent from naming it, and rules, which are on the thread (`Thread.rules`) and take the
place of a project's rules. A home has none: `change_project` refuses them. They change with `set_manager_rules` in an
app and with `threads.change` by any manager, apply from the manager's next message, go along to another home and into a
fork, and are gone once it's a normal thread.

**In the app.** `managers.ts` answers who is a manager and lists the projects that aren't homes (`projectList`). Every
list of projects, picker and search reads that one, so a home never shows as a project; settings and usage name it after
its managers. A manager is a round coloured initial everywhere, a project a square one. A move takes the manager's env
vars and setup script along to a new machine: one alone in its home moves the home itself (`update_project`), and one
that leaves others behind gets a new home with a copy of both. It joins a home as it is. Before the last manager leaves
a cloud machine, `LeaveAsk` shows what isn't pushed there (`unpushed_work`), since the machine is deleted.

**What a normal thread reaches.** One function answers it for every thread tool, `check_reach` in `manage.rs`:

| | Its own project's threads | Other projects' threads | Managers |
| --- | --- | --- | --- |
| List, read, search | yes | yes | no; `threads.list` gives their names and ids |
| Message | yes | no | yes |
| Stop, follow, settle, rename, pin, files | yes | no | no |

It can start threads in its own project, and can't move one to another. A thread of its project that runs on a machine
that isn't the project's, nor its own, such as a paired computer, is out of its reach as well (`within`), so a cloud
machine never leads to the user's computer. `readable` lists the threads for `threads.list`, `threads.read` and
`threads.search`, and a search looks at nothing else, so no other thread shows in its results, order or page count.

**The machine is the boundary.** Every agent on a machine runs as the same Unix user, so any process there can read what
another can, including each session's MCP socket in `~/.corra/mcp/`. So no normal thread ever runs on a home's cloud
machine, and no manager on another: `keep_apart` checks who owns the machine when a thread starts, is forked, reopens,
moves or gets a new machine, and when a project is pointed at one. A paired computer is the exception. It runs as the
user, and a manager there shares it with whatever else runs there.

**Becoming a manager and back.** The thread moves to its home as it would to another project, and keeps its history. It
stops being nested, and the threads under it stay where they are. In the same transaction the hub cuts every follow and
wait that the new rules don't allow, and tells the threads that lose one (`out_of_reach` in `hub/news.rs`). What the
thread said before stays on the disk of its old machine, in the agent's own session files. Once it's a normal thread
again, every thread can read all of it.

**Messages.** A message to a manager does what it does for any thread: an idle one starts a turn, a sleeping machine
wakes first, a working one reads it at its next step (after its turn with `queue`), one on a computer that's offline
gets it when that's back, and a settled one reopens. It names the thread that sent it, so the manager can answer with
`threads.send`. A note about a followed or awaited thread of another project carries its status only, so nothing said in
one project reaches a manager unasked.

**Two agents can't wake each other for ever.** A thread can't follow in a circle, so every loop has a message in it.
`exchanges` counts the messages two threads sent each other, in both directions, since the user last wrote to either. At
100 the hub refuses the next one and tells the agent to say where things stand and end its turn (`hub/exchanges.rs`).

An idle manager never settles by itself. Its cloud machine gets the agent logins like any other, but never a cloud key
or the Exa key. Its `env.*` tools never show a value and take a new one only from a file on the machine, so no key is
written in a thread. A session gets the values of the env vars of its project, so a manager can read any saved env var
by attaching it. Its `machines.sleep` and `machines.wake` call the hub functions behind Sleep now and Wake on the
project page, and `machines.list` adds what the hub saw of each machine in the last hour: when its runner connected, how
often the connection dropped and the last error, which the hub keeps in memory only. `machines.list` and `projects.list`
also report the temporary-machine limits and how many temporary machines are in use, per project and in total.

One rule in `crates/corra-hub/src/hub/threads/landing.rs` says where work lands, for the check and the delivery: a
thread's machine while it exists (a fresh one only until its time runs out), otherwise its project's machine.

Until database version 91 the switch was on a project, and a thread could ask the user to lend it an env var or a
computer. The migration turned every such project into an ordinary one and ended what was lent; the old cards are
notices in their threads now (`crates/corra-core/src/cards.rs`, for the hub and a computer's copy).

Each thread's agent gets a few lines added to its system prompt. The runner says where it works: the project folder and
any extra folders. The hub's `StartSpec.context` follows: its project, or that it's a manager, and what it may do,
whether `gh` and git have the hub's GitHub sign-in, the names of the env vars Corra sets, never their values, which
machine it's on and whether that is the user's own computer, sleeps when idle or is deleted at a set time, and the
project's repos when it has more than one. The shared rules from Settings › Agents come next, then the project's rules,
or a manager's own; Corra writes no `AGENTS.md` or `CLAUDE.md` of its own into any folder. Claude Code gets them with
`--append-system-prompt`, Antigravity through `_meta.antigravity.systemPrompt.append`, Grok Build through `_meta.rules`
and, for a session it reopens, in that session's own files, Codex through `developerInstructions`, and OpenCode through
an `instructions` file passed in `OPENCODE_CONFIG_CONTENT`, which joins the user's own config. A change to any of them
restarts an idle thread's agent on the same session at its next message. Claude Code would go on with the prompt it
recorded at the session's first request until it compacts, also in a fork, so the runner starts it with
`--system-prompt-snapshot off`, which needs Claude Code 2.1.257 or later. The prompt stays the same between turns and
restarts as long as nothing in it changed, so this doesn't cost the prompt cache. Codex keeps the
`developerInstructions` a session began with too, also in a fork, so every turn of a resumed or forked session carries
the current ones as `additionalContext`. Codex adds them to the conversation once, and again only when they changed.

The hub reaches GitHub only through its own GitHub sign-in, an OAuth App's device flow asking for the `repo`, `workflow`,
`read:org`, `gist`, `delete_repo`, `write:packages` and `admin:org` scopes. A sign-in's access token can expire; the hub
refreshes it with its refresh token shortly before then or when GitHub rejects it, one refresh at a time, and saves the
new pair in one write. When GitHub refuses a refresh or the refresh token runs out, Settings asks to sign in again. It
does the same while the access token has run out and refreshes keep failing. A refresh that finishes after Disconnect
doesn't sign the hub back in.

The hub keeps GitHub's latest answers in memory, up to 4 MB, and sends each one's `ETag` when it asks the same thing
again. GitHub answers 304 when nothing changed, which doesn't count toward its hourly limit, so waiting for CI costs a
request only when something moved. Signing out forgets them.

A runner gets the sign-in with its welcome, and again whenever the token changes or someone signs in or out
(`hand_out_github`).

The app is served with a Content-Security-Policy: scripts only from itself, plus WebAssembly for the terminal, no
frames, and connections only to its own address. The policy is `web/csp.json`, which the hub builds in and Desktop
bundles; Desktop serves the app from its own files under it, adding only the hub's WebSocket address, which the app
there connects to directly.

## MCP servers

### What the hub keeps

`hub/mcp.rs` and `hub/mcp/` own everything about remote MCP servers on the hub: `saved.rs` the rows, `servers.rs` adding
and changing them, `live.rs` the connections, `signing.rs` the sign-in, `ask.rs` the calls. The tables are `mcp_servers`
(address, name, how to sign in, the version that worked, the lists last seen, and what's wrong, if anything),
`mcp_tools_off`, `mcp_given` and `mcp_tasks`. A server's name is a short one like `github`, since agents see its tools
under it.

**Who has a server.** `mcp_given` names a project or a thread for each, and a thread has what it and its project were
given. The hub works that out at each message and at each call, so a thread that moves, becomes a manager or stops being
one has what belongs to where it is now, and keeps what it was given itself. A fork gets its original's own servers too.
A manager is given servers as a thread, never through the project its machine belongs to, so two managers on one machine
can have different ones. Only the user signs in. Managers do the rest with four tools, `mcp.list`, `mcp.save`,
`mcp.give` and `mcp.remove` (`manage/mcp.rs`), and name servers for the threads they start.

**Keys.** A token, a sign-in, a client secret, a sign-in under way and what follows the `?` in an address are secrets
named `mcp.<key>.*` in the hub's encrypted table. `<key>` is new each time the address or the way to sign in changes,
and a renewal is saved only while a server still has its key, so a late one can't bring back what was removed. A new
address on the same origin keeps a pasted token and client. On another origin they are dropped, so a changed address
can't send them elsewhere. A sign-in in the browser is always done again. The app gets `McpServerInfo`, which has no key
in it, and a runner gets only the lists.

Many servers take a key in the address, like `?apiKey=…`, and no one can tell which value is one. So the row and
everyone who sees it have `?apiKey=[hidden]`, and only `whole_url` puts the values back, for a connection. A change that
sends the shown address back means the same address; one with `[hidden]` in another is refused. A login in an address
(`https://user:password@…`) is refused, and a key in the path isn't noticed.

One server that can't be used never hides or blocks another: the app's list comes from the rows, without a connection.

**One connection.** `live` in `live.rs` is the only place that makes a `Client`, one per server for all threads, under a
lock. So a refresh token that works once is used once, also when twelve calls find the access token expired. A renewed
sign-in is saved before it's used, and a hub that stops waits up to 5 seconds for a renewal under way
(`settle_mcp`). A connection nobody used for 30 minutes is closed.

**Lists.** They are kept in the database, so a hub that just started has them, and reread when the server says they
changed. That counts only while a stream it would say so on is open (`Watch::hearing`), whatever the server declares.
Otherwise it is asked again at a message once its lists are older than it allows. Try again always rereads. A message
waits 4 seconds for that, 30 when the server never answered before, and goes out with the old lists after that. One that
didn't answer isn't asked again by a message for 30 seconds.

**When something's wrong**, `McpState` says what: it needs a sign-in, a token or a client ID, which only the user can
give, or it doesn't answer, and why. While it needs the user, the hub refuses calls itself and asks the server nothing,
so nothing retries in circles. The agent reads what is missing and that it should wait for the user. A server that
doesn't answer is tried again by the next call. When a server added without a key wants one, the hub looks for a sign-in
first, and asks for a token where there is none.

A call that wants a permission the sign-in lacks fails alone, and its agent reads which one. The server stays fine, and
`wants_more` lets the app offer a sign-in for more, which then asks for both. Prompts or resources the sign-in may not
list count as none.

**Signing in.** `sign_in_mcp` returns the address the app opens in a browser. The server's sign-in page sends that
browser to `/mcp/signed-in` on the hub (`mcp_pages.rs`), which needs no sign-in to Corra, since it may be another
browser, like a phone's. It takes a sign-in only with the state the hub made for it, once, within 10 minutes, and says
what happened. The other open page is `/mcp/client.json`, which tells a sign-in server who Corra is. The hub names it
only when its own address is https and public; otherwise it registers itself at the server. Everything else under `/mcp/`
is 404.

`signing_in` is true while the address `sign_in_mcp` gave can still be used, also after a restart, and `sign_in_failed`
says why the last one didn't work. A newer start replaces an older one. The sign-in under way is taken from its row in
one write, so nothing is locked and a slow server holds up nobody else.

How a server signs in changes only once the new way has worked. A token, or none, is tried before it's saved. A sign-in
for a server with another way runs beside it, with a `Client` of its own, and replaces it after the server took it
(`switch_to_browser`).

**Long tasks.** When a server answers a call with a task, the hub writes it to `mcp_tasks` and tells the runner the call
waits (`CallWaits` with `mcp-<call>`). After a restart the runner names the calls it still waits for, and the hub
follows their tasks from there. Tasks nobody waits for are cancelled at the server.

### From the hub to an agent

The hub holds the connection and the sign-in of a remote MCP server, and a thread's `StartSpec.mcp` names the ones it
has, with their whole lists: instructions, tools, resources and prompts (`McpServer` in `corra-proto/src/mcp.rs`). The
runner shows each to the agent as a server of its own beside `corra`, under its own name, so no machine and no agent
sees a key. Unlike Corra's own tools, its tools follow the thread's permission mode. A server that
can't be used now goes along with the reason, which the agent's prompt gives.

The agent's prompt says what each server is for, in the server's own words, and names its tools. An agent looks up a
definition when it first needs it, as with Corra's tools. The lists are sorted by name before the agent sees them, so a
server that lists the same things in another order changes neither the prompt nor the session. When a list really
changes, an idle thread restarts on its session with the next message and a working one after its turn. A server taken
from a thread is refused at the hub from that moment, whatever the agent still has in its list.

A call goes `McpCall` to the hub and `McpResult` back, with the method and the parameters of MCP itself, so the hub
reads only what it must. `McpProgress` carries how far it is, which the running step shows, at most four times a second.
When the agent cancels a call, as all five do when their turn stops, `McpCancel` ends the hub's request, which cancels
it at the server. The hub handles that before the runner's next message, so a question the call had open is gone before
the thread says it's idle.

`agents/mcp/answer.rs` makes one answer out of what came back, the same for every agent, since each loses something else
by itself:

- A picture is sized for the model like one the user sends. Its original is kept in the thread's upload folder when it
  had to be made smaller.
- A sound or another file is saved in that folder, and the agent gets its path. A link goes as a line of text.
- A structured answer goes as JSON text to an agent that would drop either it or the text beside it
  (`McpReach.structured` in `HarnessInfo`).
- An answer over 40,000 characters is also saved as a file for an agent that cuts it without keeping it
  (`keeps_long_answers`). The log keeps 256 KiB of text.
- The thread's own copy (`ToolOutput.parts`) keeps sounds and files as blobs, links, and the structured value, beside
  the text and the pictures.

An agent may send its own version of the answer with the step, or none. So the runner keeps what it made (`Parked` in
`agents/session.rs`) and puts it in the step when the agent says the step is done, matched by the call's id where the
agent sends one (Claude Code, Codex), else by the tool and its input. An answer with another call's id, or one that fits
another running step, never goes in, and a denied step gets none.

A server's question is the hub's to ask, through `Talk::elicit`, and is always Corra's card: a form's fields become
questions and a link becomes one with the address in it (`corra-proto/src/forms.rs`, which an agent's own servers use
too). The request also carries the form as the server asked it (`AskedForm`): who asks, and each field's kind, limits
and default. Declining reaches the server as `decline`, a call that ends as `cancel`. Its request id starts with `hub-`.
It is taken back when the call ends, and when the hub restarts. The call ends with the hub, unless it had become a task:
then the question is asked again. All threads share the connection, so a question of an older server that names no call
is asked only when every running call is one thread's. Otherwise nobody is asked: the server gets an error, and the
agents read in their answers that a question was refused.

Resources go to the agent's own way of reading them, which all five have. Prompts do so where the agent shows a server's
prompts as commands, and elsewhere as one more tool, `get_prompt`.

A tool can have a page ([MCP Apps](https://github.com/modelcontextprotocol/ext-apps)). The runner reads it once per
session and adds an item of type `app` to the turn (`AppPage`): the page and the call's result as blobs, the call's
input, its status, and what the page may do (`PageRules`: the addresses it may connect to, load from and frame, and the
permissions it asks for). It starts when the page is read and completes with the call. Addresses that aren't a plain
origin are dropped. The page's own requests go from the app to the hub with `page_ask`, naming the event, and the hub
lets through only `resources/read` and `tools/call` of a tool the server lets pages call, at the server the page came
from: it carries that server's `<key>` (`instance`), and is refused once a server of its name has another. Those calls
don't ask, and a question they lead to is cancelled. How the app shows a page is in [In the app](#in-the-app).

A laptop keeps the last list each project's threads had in its copy. Without the hub, a new thread lists those servers
as not available, and a call answers that the hub can't be reached. A runner older than `RUNNER_API` 18 gets no servers:
the thread says so once, and has them again with the first message after the update. Pages reach such a runner as plain
steps.

### In the app

`lib/mcp.ts` keeps the servers, which the hub sends again whenever one changes, and `ui/Mcp.tsx` holds what every screen
shares: the picker, the names with what's wrong, and the one button that fixes it. **Settings › Accounts › MCP servers**
(`settings/McpServers.tsx`) has each server's state, address, sign-in, who has it and its tools. A project's page and a
manager's settings give and take servers, and New manager picks them. Make it a manager starts with what the thread has,
since it loses what its project gave, and gives the choice to the thread before it moves. New thread has no picker: a
thread gets its project's servers, and its details show the ones it has of its own.

A sign-in opens its tab in the click itself (`lib/mcpsignin.ts`) and sends it to the address once the hub has one, since
a browser blocks a tab that opens later. It ends in that other tab, so the app waits for the hub's next `mcp_servers`.
The app offers that address again only while `signing_in` says it still works, and **Cancel** goes back to a fresh start.
When a server needs you, its button is on its row in Settings, on the pages that have it, and under the last turn of each
thread that has it and has worked since (`SignInLines.tsx`). A server with `wants_more` works, so it gets a quiet "Sign
in for more" in Settings and nothing elsewhere.

**Change** beside Sign-in works in every state: it looks at the server again by its id and offers each way in it found,
and a token always, also when the look failed. An address with `url_hidden` is never sent back: its field starts empty.
What the app keeps by a server's id, like the choice in New manager, goes through `stillThere`, which drops the ones that
were removed.

A question with a `form` gets its own card (`ServerQuestion.tsx`): a field for each kind, or an address you open. Corra
can't see when you're done on that page, so you say so.

**Pages.** `ui/AppCard.tsx` shows a page, and `lib/apppage.ts` is its host in the MCP Apps protocol. A page is hostile
input like one an agent shows ([`files.show`](#keys-and-permissions)), with more to ask for, so it has its own rules:

- It runs in an iframe of `app.html`, which the build copies from `page.html` (`web/pages.ts`). Its header,
  `web/csp-app.json`, is the widest any page may have: a sandbox without an origin, `https:` and `wss:` addresses only.
  The page's own policy, made from its `PageRules`, is written in front of its HTML and can only be tightened from then
  on. An address on the host you use Corra at is dropped, also when a wildcard covers it.
- Frames inside it are removed as in `page.html`, except one whose `src` is a site its rules name.
- The protocol asks hosts for a second origin around the page. Corra has one address, so the page gets no origin at all
  instead. A page that needs storage, cookies or a fixed origin doesn't work.
- The app listens only to the frame itself, never to a frame inside it. `tools/call` and `resources/read` go out as
  `page_ask` with the thread and event of that page, whatever the page says, at most 8 at once. Everything else is
  answered in the app or refused.
- A link, a message for the chat and the camera, microphone, place or clipboard wait for your yes under the page. A
  message only goes into the message box. Full screen on its own takes that you last clicked in the page.

A page is at most 640 px tall in the chat and scrolls past that. One that shows nothing for 12 seconds says so.

### The client

`crates/corra-mcp` talks to MCP servers over HTTP. It knows nothing of the hub: whoever uses it gives it an address, a
way to sign in and a place to keep the sign-in, and gets a `Client`. One `Client` is one server with one sign-in. It
connects at the first call and again whenever the connection is gone.

It builds on [rmcp](https://github.com/modelcontextprotocol/rust-sdk), the official library (Apache-2.0), for the
messages, Streamable HTTP, lost sessions, the listening stream and the cache of lists. `corra_mcp::model` is its model.

### Which protocol a server speaks

`Endpoint::connect` in `link.rs` tries these in turn and keeps the first that works:

1. 2026-07-28, which has no handshake and no session.
2. The `initialize` handshake, with the newest version the server named, or 2025-11-25. rmcp falls back by itself, but
   not when a server answers `server/discover` with only old versions, as Arza does.
3. The HTTP+SSE transport of 2024-11-05. rmcp dropped it, so `sse.rs` has it. Its messages may only go to the server's
   own origin.

`Client::server` says what was spoken. Store that `Protocol` and pass it as `Options::known`, and the next client starts
there. If it no longer works, the client tries the list again. A sign-in that is needed, a refusal or a dead connection
ends the search at once.

### Calls

A call ends when its future is dropped, and the server is told. It also ends after `Limits::quiet` without a word from
the server, and after `Limits::total` in any case. The time a person takes to answer a question doesn't count.

The `Caller` passed with a call hears its progress, its task and its questions. A question is a form or a link, and
comes the same way from every protocol version. `Question::problems` checks a form before it is sent. For a link,
answer `Accept` once the person is done there, since the call then goes out again. An older server may not say which
call a question is for. The newest gets it if `Caller::whose` is the same for all running calls and isn't `None`.
Otherwise the server gets an error and each of them hears `Caller::question_refused`.

A server that turns a call into a task ([the tasks extension](https://github.com/modelcontextprotocol/ext-tasks)) is
asked for its state until it is done, and `call_tool` returns the result as usual. `Caller::task` names the task early,
so `resume_task` can pick it up after a restart.

An answer may be 16 MiB, and a whole list 16 MiB or 5,000 entries. Descriptions are cut at 16 KiB and instructions at
32 KiB. A tool's answer isn't checked against its output schema: a mismatch would only throw the answer away.

`Client::watch` says when a list or a resource changed. `Watch::covers` names what the server agreed to. After a broken
stream everything counts as changed. An older server may declare changes and have no stream for them, so
`Watch::hearing` says whether one is open. Without one, go by a list's lifetime, `Listed::fresh_for`.

### Signing in

`Auth` is nothing, fixed headers, a person's sign-in, or client credentials with a secret or a signed token.

A person's sign-in starts when a call fails with `SignInNeeded`, or `MoreScopes` when the server wants more than it had:

1. `sign_in_offer` finds the sign-in server and says whether a person has to paste a client ID first. It registers
   nothing.
2. `start_sign_in` returns the page to open and a `PendingSignIn`. Store that encrypted: it holds the PKCE verifier and
   perhaps a client secret. It is good for ten minutes.
3. `finish_sign_in` takes the address the browser came back to, and checks `state` and `iss`.

The client ID is the pasted one, else the address of Corra's client document if the server takes those, else one from an
earlier registration, else a new registration. `Identity::document_json` is that document, to be served at
`Identity::document`.

Servers describe their sign-in in the ways of 2025-06-18 and later, or of 2025-03-26, where the server itself is the
sign-in server and may only have `/authorize` and `/token`. A server may call itself by a parent path of its address. A
trailing slash in a sign-in server's name is ignored, since Google's has one in one place only. Google also gets
`access_type=offline`, which isn't in the standard: without it a sign-in there ends after an hour. A sign-in server that
doesn't say it does PKCE is refused.

rmcp signs in too, but it uses a refresh token once per waiting call, forgets client secrets and writes codes to its
log, so `signin/` is our own. In `signin/credentials.rs`, one task renews the key and every call waits for it. It
finishes even if all of them give up, because a token that works once would be lost with its answer. `LoginStore::save`
gets both tokens in one `Login`. If saving fails, the new ones are used and saved at the next chance.

A key is renewed up to a minute early, and once after a 401. When the sign-in server refuses, the tokens are deleted and
calls fail with `SignInNeeded`. A 403 for a scope the sign-in already has is `Forbidden`, since signing in again
wouldn't help.

### What a server can't do

- **Reach the hub's network:** an address it names for signing in or for an icon must be https and lead to a public
  address, which `net.rs` checks again when it connects. Only the origin the user typed is exempt, and, when that is on
  this computer, other ports of this computer.
- **Get a key it shouldn't:** keys go to the address the user typed. Only a 307 or 308 within that origin is followed.
- **Put a key in a log or an error:** `Credentials::scrub` takes known keys out of what servers say. rmcp writes whole
  messages to its log at `trace`, and a server's instructions at `info`, so keep `rmcp` out of the log filter.

### MCP apps

With `Offers::apps`, servers that know
[the apps extension](https://github.com/modelcontextprotocol/ext-apps) give tools a page to show. `app_of` names a
tool's page, and `Client::app` reads it with its settings. `AppSettings` turns those into a `Content-Security-Policy`
and an iframe's `allow`, dropping domains that aren't plain https or wss. `Client::from_app` takes a message the page
posted and returns the reply, or `ForTheHost` for what only the app showing it can do. A page can call the tools open to
apps and read resources. Leave tools out of an agent's list when `for_agents` is false.

### What it doesn't do

- **Roots, sampling and logging** are [deprecated](https://modelcontextprotocol.io/specification/2026-07-28/deprecated).
  They aren't declared. An older server that asks for roots or sampling gets "method not found", and a newer one's call
  fails. Log messages are dropped.
- **The experimental tasks of 2025-11-25**, which the extension replaced.
- **DPoP, workload identity, enterprise-managed sign-in and skills.** All are extensions.
- **Updates about a part of a watched resource** on 2026-07-28: rmcp only passes on the exact address.
- **Resource subscriptions after a lost session** on older servers: rmcp opens a new session without them.
- **Local programs.** `Endpoint::serve` takes any rmcp `Transport`, so one over stdio would be a new `Protocol` beside
  `OldSse`.

## Storage

With a bucket set, the hub runs under Litestream: an empty disk is restored from the bucket and every change streams
back to it, so the hub needs no volume. Only Litestream checkpoints the database's WAL then (the hub sets
`wal_autocheckpoint` to 0, as Litestream advises), so the two never race over it. Litestream comes with each release,
pinned by version and sha256 in `scripts/release`; the launcher fetches it with the hub, and the hub runs the one beside
it.

Only the user the hub runs as can read its data: each start makes the data folder `0700` and `corra.db` with its side
files `0600`, older ones too. A runner does the same for its local folder, the copy and the queue in it, and
`~/.corra/blobs` and `~/.corra/uploads`.

The database never runs on the async threads. Writes queue in async code, in order, for the one write connection, and
each runs on a blocking thread while it holds it, so waiting writes hold no thread; a write waits up to a minute for
SQLite's lock rather than failing. Reads run on blocking threads, each on its own read-only connection, so a read never
waits behind a write or VACUUM; as many run at once as two per core plus two (4 to 16), and the connections share a page
cache of a 64th of the box's memory (2 to 64 MiB each). The hub and the runner read the box once at start, its cores and
its memory (the cgroup's limit when it has one), in `crates/corra-host`. `/healthz`, the app's pings and the lease
renewal never touch the database.

Events are most of the database, and most of their text is a few long tool outputs, so each event of 1 KiB or more that
zstd makes at least a quarter smaller is stored that way, row by row. The table's `packed` column holds the text or its
zstd bytes, written through the SQL function `pack`, and `data` is a virtual column that reads either as text, so every
query, search and fork asks for `data` and never sees the difference. Both functions are in `corra-core` (`packed.rs`)
and registered on each connection; the computer's copy keeps its events the same way. Another tool, like the `sqlite3`
shell, can read every other column but needs an `unpack` function to read `data`, to check the file's integrity or to
VACUUM it; Litestream copies pages and doesn't. Events from before this are packed in the background after a start,
about 1 MiB of text per transaction with a pause after each, so other writes and Litestream keep up; a stop goes on at
the next start.

Large bytes live in a blob store instead: immutable objects named by their sha256, under `<prefix>/blobs/` in the bucket
when there is one, otherwise in `blobs/` in the data folder. Each image an agent got is there twice, as the agent got it
and as a thumbnail; the runner sends both the way it sends session-file chunks, before the event that names them, and
the event keeps only a reference (name, media type, size, dimensions and each copy's sha256) that the app loads from
`/blob/<sha256>`, cached as immutable. The runner gives up on an image only when the hub refuses it (a 4xx other than
408, 409, 429 or a bucket's RequestTimeout; a 409 means another upload of it overlapped) or its own copy no longer
matches its name, and retries anything else; an image that never reached the hub shows as a notice in its place. A
project's icon is a PNG of at most 2 MB, kept as one blob the project names by its sha256. A thread's session files,
each agent's own transcript and state that let the thread resume on any machine, are a manifest in the database (path,
size and the sha256 of every 64 KiB chunk in order) with the chunks as blobs. The runner sends only the chunks the hub
lacks, and a save writes only the manifest's rows that changed: every row written goes to the bucket again, and a long
thread's file has thousands. A file over 64 KiB that isn't an append-only log is sent from a copy beside it on disk,
since a database changes meanwhile. A restore fetches only the chunks the machine lacks, each once, and writes each in
its place as it arrives, so it holds no more than the transfer gate below allows, never a whole file; with a bucket,
both go straight to it through links the hub signs for 15 minutes, asked for a thousand at a time and again for one that
ran out. A restore copies many files at once, as many as the transfer gate below allows. A file takes its name only once
it's complete, and a SQLite database comes after everything else and after its own `-wal`, so a restore that is stopped
or fails partway goes on from the files already there and never opens half a conversation. A file that can't be fetched
doesn't keep the others from coming. The hub asks the bucket about chunks uploaded through links the same way, many at
once. The hub keeps blobs only in a bucket that refuses an object whose bytes don't match the sha256 it is sent with (it
checks once by sending one that doesn't), and every upload carries that sha256, so an object always holds the bytes its
name says; an object the hub didn't write itself counts only once the bucket reports that sha256 for it. A blob nothing
names (no event, session file, project icon, or message queued or on its way) is deleted after two days, as long as the
oldest database Litestream can restore could still name it; a chunk uploaded through a link but never saved in a
manifest is found by listing the store, a page at a time, and deleted after the same two days, unless the hub is storing
or adopting that blob right then: those hold a claim on it from before they look at its row until they have recorded it,
and the sweeper backs off from a claimed blob. An icon a project stops using, because it was replaced or removed or the
project was deleted, is deleted at once unless something else names it. Tool calls that old runners stored under the
names they used then are renamed after the hub starts rather than while it migrates, so a start reads no event bodies:
the background move renames every thread's first, and opening or reading a thread renames its own first, one rename of a
thread at a time. A rename changes an event only if it still holds what was read, so an event written in its place since
is kept, and an event it can't read is left as it is, with a warning in the log. Threads from before the blob store move
into it in the background after the hub starts, as fast as the transfer gate below allows, and the hub tries again every
10 minutes until every thread has moved. Each thread's old files stream to the store without a pause between parts or
files, and the files' manifests are saved once their chunks are in, at most 4 MiB of old parts per transaction, or one
file's when it is larger. The move also takes out images still carried inside events, keeping bytes that aren't base64
exactly as they are, and recounts the images each thread's agent holds, reading them outside the write; a thread counts
as moved only once it's counted, and a fork moves its source first. The hub reads one old file part at a time; each
chunk cut from it waits for room in one pool the size of the gate's budget and keeps it until the chunk is in the store
and recorded, so beyond the part being read and the one chunk waiting for room, the move holds no more than that budget.
Events that carry images are read in batches, each taking room for three times its text (the text, its parsed form and
the images' bytes) from the same pool: a quarter of the pool normally, so at most four batches are taken apart at once,
and up to the whole pool for one large event, so the move goes past the budget only for an event larger than a third of
it. Images are taken out on a blocking thread, not the async ones. Resuming a thread that hasn't moved yet first moves
that thread's session files, and opening or reading it first moves its images; their transfers go ahead of the
background move's, and while anyone waits the move runs at their priority so the part in flight finishes. Each chunk is
in the store before its old rows go. Every 10 minutes, when more than a quarter of the database file, and at least 64
MiB, is free, the hub gives the space back. A file on incremental auto-vacuum, as new databases are, frees its pages in
steps that each stop after 100 ms, with writes going on between them. An older file first needs one VACUUM, which holds
every write until it ends (about 20 seconds for a 1.8 GB file on one CPU), so the hub waits until every thread has
moved, no turn is running on a connected machine and the app hasn't been used for 10 minutes; a turn left showing on a
machine that's away can't write, so it doesn't hold the shrink back. A hub that is never that quiet stops waiting for
the move and the app after the shrink has been due for a day, and for turns after three; the count starts again whenever
no shrink is needed. A VACUUM that fails starts that count again too, and the next one waits an hour, twice as long
after each further failure, up to a day. That VACUUM also switches the file to incremental auto-vacuum.

Once an hour the hub packs session files, because transcripts repeat themselves megabytes apart: a chunk compressed
alone keeps about half its size, 8 MiB of them together about a quarter. A pack is one zstd blob with up to 128 chunks
of a file in order, one stretch of it. A stretch is packed once its file hasn't been saved for a day, or right away when
it is a full one of an append-only log, and packed again by the same rule when some of its chunks have changed since;
one with a single chunk stays as it is. The manifest's row then names the pack, the chunk's place in it and the chunk's
own sha256, so a runner saves chunk by chunk as before, and a chunk in any pack is one the hub doesn't lack. Before a
row names a pack, the hub reads the pack back from the store and compares it with what went in; a chunk saved meanwhile
keeps its new row, and what the pack replaces goes with the sweep two days later. Along with the links, the hub tells a
runner which pack holds a chunk, and the runner fetches each pack once and takes the chunks out. A runner from before
packs asks the hub for the chunk itself, and the hub takes it out, keeping the packs it opened last.

Every bulk transfer to or from the bucket or the hub goes through one adaptive gate per process, in `crates/corra-host`:
the hub's blob writes, including the move above, and a runner's session-file chunks, images and skill files. It keeps at
least two transfers going and adds more while it gets more done and transfers of a size take no more than one and a half
times the quickest it has seen with two going; it halves when the bucket throttles (408, 429, 503, 504, a 400 whose code
is RequestTimeout, or a timeout), and cuts by a quarter on another failure or when the box strains (its async threads
running over 50 ms late, or less than a tenth of its memory free). What transfers hold in memory is kept within a budget
of a 32nd of the box's memory (8 to 512 MiB): one streamed from disk counts only its 64 KiB buffer, and one larger than
half the budget counts as half, so it runs beside the others rather than shutting them out. A retry takes the next free
place first, then a transfer someone waits on, like a restore, an image or a resume, then background ones. A failed try
is tried again up to five times, a quarter of a second later and doubling; a refusal (another 4xx) or a failure on this
side isn't. Each try runs as its own task, so an upload keeps going while whoever started it is busy with earlier
results. A blob already on its way is waited for rather than sent again, and when a write that mustn't overwrite is
answered 409 or 412, the hub checks the object that is there. The hub keeps its record of the blobs it stores a batch at
a time, up to 256 in a transaction, while the uploads go on.

Two hubs must never write at once, so they share a lease, `lease.json` in the bucket, only ever written conditionally on
its ETag. A starting hub waits until the lease is released or 90 seconds old by the bucket's own clock, so hubs whose
clocks disagree still wait for each other. The hub renews it every 5 seconds from the moment it takes it, through the
restore and the migrations, and tries again a second after a failed try. If it loses it or hasn't renewed it for 60, it
kills Litestream and stops, since a Litestream left running would copy over what the next hub wrote. Each hub notes the
lease it held in `lease-holder` in the data folder. When the lease it takes was last held by another hub, the disk's
database is behind the bucket's, and the bucket's replaces it before the hub opens it. The wait stays under the 120
seconds without progress after which the launcher gives up on a starting hub.

A hub listens before it does anything slow. Until it is ready, `/healthz` answers 200 without the version header, naming
the step it is on (waiting for the lease, restoring from the bucket, opening and migrating the database, and so on) in
`x-corra-starting` and a count that grows as it works in `x-corra-progress`; every other address answers 503. The count
grows with each step, with each migration that finishes, and as a restore writes; the log has each step's time and each
migration's. On SIGTERM it stops renewing, has Litestream copy its last changes, then releases the lease.

## Updates

A release is cut by running the Release workflow with a bump (`patch`, `minor` or `major`, from the newest SemVer tag)
or an exact version like `v0.13.0`. It runs CI on main's head, creates a draft GitHub release of that version holding
the hub with the app built in, the runner, the Modal helper, Litestream, `corra-desktop-linux-x64.tar.gz`,
`corra-web.tar.gz`, `DESKTOP`, `install-desktop.sh`, `VERSION`, `SHA256SUMS` and `SHA256SUMS.sig`, and pushes the
launcher's image, built from base images pinned by digest (the Rust one at the toolchain's version), to
`ghcr.io/hrayki/corra` tagged with the version. Nothing reaches a hub until the draft is published. Publishing a final
version that is the newest SemVer one makes it GitHub's latest release and tags its image `latest`; a pre-release like
`v0.14.0-rc.1` is published as a pre-release and never becomes latest. A push to main only runs CI. Releases before
`v0.13.0` were published from each push to main and named for its commit time and short hash, like
`2026.11.26-143205-6793d3e`.

Releases sign `SHA256SUMS` with hybrid ML-DSA-87 and P-384 keys (`crates/corra-sign`), and the launcher, the desktop
updater and Desktop's runner install check the SHA-256 checksums and the signature against the built-in public key (or
`CORRA_RELEASE_PUBKEY`) before switching. The launcher takes a release without `SHA256SUMS.sig` only until it has taken
a signed one, which it remembers for good, and never while `CORRA_REQUIRE_SIGNED` is set; Desktop refuses a release
without it, checks it before downloading, and installs a version only when the signed SHA256SUMS lists its VERSION.
install-desktop.sh checks VERSION against SHA256SUMS but not the signature.

The hub, Desktop and the app order versions alike: any SemVer version is newer than any dated one, dated ones compare by
their time, and SemVer ones by SemVer precedence, so a pre-release like `v0.13.0-rc.1` is older than `v0.13.0`. The app
shows a SemVer version as itself, and a compare link between two SemVer versions uses their tags.

The hub checks for a new release hourly and when Settings opens, and the sidebar shows an Update button when there is
one. Update asks the launcher, over a Unix socket, to switch. The launcher downloads the new version while the old hub
runs, writing each file to disk and checking its SHA-256 as it arrives (a download fails only when no bytes arrive for a
minute, however long it takes), and the hub waits for its answer however long that is. It then stops the old hub, which
hands over the lease as on a deploy, and starts the new one on trial. The new hub must keep its start-up count in
`x-corra-progress` moving until it answers `/healthz` with its own version, within 30 minutes, then stay up a minute; if
the count stands still for 2 minutes, the 30 minutes run out or the hub exits, the launcher goes back to the one before
and records why. A hub that reports no count, as older hubs don't, must answer within 3 minutes, and launchers from
before this read no count and give any start 3 minutes, so a migration must stay well inside that. A hub won't open a
database whose schema is newer than its own, so the launcher also refuses to roll back to a version with an older
schema. The launcher keeps its state and the current and previous versions in the bucket, or in the data folder without
one.

Runners follow the hub. Each connects with the SHA-256 of its own binary, and one that differs from the runner beside
the hub downloads that one from `/dist/runner`, gzipped, for as long as it keeps arriving, and restarts into it once
nothing has needed it for two minutes and nothing runs in the background, or on demand as soon as no turn and no
terminal command runs. Background work ends with its agent, even one that crashed, so it can't hold an update back.
`PROTOCOL_VERSION` in `crates/corra-proto` covers only connecting and updating, and stays 1 so that a runner of any age
can fetch the hub's.
An update that fails is tried again by the runner after a minute, then after twice as long each time, up to six hours,
and at once when it reconnects. Runners from before v0.30.1 gave up until then, so the hub asks one that is behind
again too, after ten minutes at first (`retry_updates`).

Everything else has its own version, `RUNNER_API`, which a runner sends when it connects. A runner that sends none has
version 1. Each hub message names the `RUNNER_API` that brought it (`since` in `runner.rs`), and the hub refuses to send
a runner one it doesn't know. A new message raises `RUNNER_API`. `WORK_API` is the oldest version that still takes work;
raise it only when a turn or a setup needs something older runners lack.

An older runner can stay for hours, because it waits for its threads and its update can fail. Desktop talks to the hub
through it all that time, so the runner hands on what either says as it came, also messages, fields and values it
doesn't know. It reads only replies, the thread of a terminal's output, and the snapshot, where it fills in `local`.
Runners from before v0.30.1 read every message whole and drop one with a value they don't know: a new value in an
existing enum that reaches them, like a new `HarnessProtocol`, cuts Desktop off. `scripts/older-runners` finds that. A
new agent is such a value, so each `AgentKind` names the `RUNNER_API` that brought it (`since`), and a runner older than
that, with the Desktop behind it, hears of everything but that agent and its threads (`without_newer_agents`). A thread
of that agent on such a machine waits for the runner's update like one outside the range below. Once updated, the
laptop's copy reads the hub's change log from the start, so it gets the threads it was never told about.

A runner between `WORK_API` and `RUNNER_API` keeps working while the hub asks it to update once its threads and their
background work are done. A message whose shape changed since goes to it in the shape it knows (`to_wire` in
`runner.rs`). One outside that range gets no work: a start, a resume or a setup waits, the thread shows why, and if the
update fails, the message fails with its reason. A runner reports each save of a thread's session files, and the hub
retires or deletes no machine whose runner is outside that range or whose last save failed, unless the provider has
already lost it or its time limit is up. A failed save alone says nothing, since most pass by themselves: the next turn
saves everything again, and so does a runner that reconnects with unsaved sessions. Only when a failed save keeps a
machine from going does the hub ask for it again, at once and then every 5 minutes, and the thread says once that its
machine stays on and why. When a runner process starts, it saves the sessions that ran since their last save, a few at a
time, as many as the machine's memory allows.

A thread has one terminal, named after it (`terminal_of`), so every app and device finds the same shell, also after the
hub restarts. It ends when its shell exits, its thread is settled, trashed or deleted, or its machine sleeps. What it
still runs in the background then gets a hangup, so only what was started to outlive it (`nohup`) does. An idle shell
doesn't hold a runner's update back. A command in the foreground does, until it ends or nobody has used the terminal for
a day. When a runner connects it lists its open terminals: the hub closes those whose thread is no longer open and tells
apps about those that ended.

Desktop checks the same `VERSION` file. Most releases change only the app, so each release also has the app alone
(`corra-web.tar.gz`) and `DESKTOP`, a hash of Desktop's own code, launcher and Electron version, which an installed
Desktop has too. When both hashes match, Desktop downloads the app alone, swaps it into its `web` folder and tells its
windows, which reload like a browser's do once nothing is being sent; a window that hasn't yet still gets its old parts
from `web.prev`. It does that by itself when it connects to a hub on a newer version than its own, and offers it only
when it has no hub. When the hashes differ, it offers the whole `corra-desktop-linux-x64.tar.gz`, which goes into
`desktop.next`, is swapped into place (keeping `desktop.prev` for rollback) and relaunches Desktop while `corra-runner`
keeps running. Every download is checked against the signed `SHA256SUMS`, and Desktop never goes back to an older
version. The whole Desktop always has the newest app in it, so a new install starts with it.

Every hour, busy or not, a runner checks for newer versions of its agents and installs them for the agents it installed
itself, side by side, so a thread that needs one agent updated first waits for that one alone. A download whose
connection drops goes on from where it stopped, up to five times without a byte more. Running sessions keep their
version: a new one takes effect when a session starts. A version that failed to install is tried again after a day, or
when you ask. On a paired computer the runner keeps its own copy of every agent
under `~/.corra`: that check also fetches one for each agent the user has, and a thread's start installs an agent nobody
has. The user's copy runs until then and is never changed; both read the same login, settings and sessions. Codex comes
straight from its platform package on npm, so it needs no Node. On a cloud machine every agent installs the same way, the
first time a thread there needs it, and also into `~/.corra`. Providers ship old agents in their machines, so at a
machine's first start, before its setup, the runner notes the agents already there with their size and date
(`~/.corra/came-with.json`, in `agents/came_with.rs`) and passes over them from then on, unless the file changes. An
agent the project's own setup installed stays the one in use: the runner only reports the newer version, and Update runs
that agent's own updater, which ends with an error when it asks a question nobody can answer. An agent named by
`CORRA_CLAUDE_BIN`, `CORRA_CODEX_BIN`, `CORRA_OPENCODE_BIN`, `CORRA_AGY_BIN` or `CORRA_GROK_BIN` is never replaced
either.

On a paired computer that uses its own logins, a Claude Code thread first asks `claude auth status`. When that says
nobody is signed in, or the last turn there failed for its login, the thread runs `claude auth login`, shows its link in
the sign-in card and hands it the code (`agents/claude/sign_in.rs`). Corra never sees the login itself.

The Update button lists what's newer: Desktop, the hub, and each agent with the machines it's behind on. Update all
updates everything listed. On a machine whose runner is outdated, Update brings the runner up to date first. Until that
can happen the button says what it waits for, and the hub keeps the request in `agent_updates_wanted` and carries it out
by itself.

The model picker works before any thread has run. When a runner reports an agent version the hub hasn't seen, the hub
asks it for that version's models and keeps them in `agent_choices`, for the newest 30 versions of each agent. The
newest report wins: a session that names a model differently renames it everywhere, and a connected machine is asked
again once a day, a minute after it connects so it doesn't slow a wake down. For an agent whose models come with its
version (`HarnessInfo.versions_bring_models`), the hub also knows the first version that lists a model, and sends it
with a start (`StartSpec.agent_version`). A runner with an older version updates the agent first, and a running session
restarts on the newer version when its thread switches to such a model.

## Threads

A thread is one harness session. The hub keeps its events and session files, so it survives a machine reset. A thread
can fork from a turn or rewind to before one where its harness can, as its `HarnessInfo` says, updated by what an ACP
session reports. The hub refuses the rest before it changes anything, and the thread menu and the timeline offer only
what the hub accepts.

Threads an agent had on a paired computer before Corra come in through `import.rs`. When the computer first connects, the
hub asks its runner for every agent's sessions, drops the ones in `known_sessions` (every session a thread ever had, kept
when the thread is deleted) and keeps the count in `outside_threads`, which each app shows once as a card in the sidebar
and always in Settings › Threads. It looks again when that page opens, when an agent that was signed out signs in, and a
day later while one is still signed out. Bringing them in runs in the background, one session at a time for each agent,
and carries on after a restart or a lost connection, since each session is known once it's in. The runner reads a
session's history (Claude Code's from its files, Codex's through `thread/turns/list`, the other agents' through ACP's
`session/list` and `session/load`) and sends its session files to the hub before the thread exists, so every thread that
comes in can be restored anywhere. A session goes to the project that runs on that computer in the same folder, else to
the only project with its folder's GitHub repo, else to the computer's own project. It runs where its project runs: on
another machine in the project's folder, on the same computer in the session's own folder, or the home folder when that
is gone. A session last used longer ago than the auto-settle setting arrives settled. Sessions without a reply, and
Claude Code sessions a program started (`entrypoint` starting with `sdk`), stay out. A history too big for one message
loses its long outputs, then its oldest turns; the agent's own session keeps them.

A thread can move to another project (`hub/threads/rehome.rs`), and its sub-threads in the same project go along. From
its next message it runs where that project runs, in the project's folder, with its session restored from the hub; files
that weren't pushed stay where they were. The hub refuses while it works or while its last turn isn't saved to the hub
yet. It closes an agent still open on the old machine and waits up to 12 seconds for its last save before the thread
leaves, since a machine can't save a thread that isn't its own. `brought_from` keeps the repo of each thread brought in
from a computer, so the others from it can move at the same time.

Deleting a project deletes its settings and its cloud machine, never a thread. The hub stops what works, settles every
thread of the project and what's nested under it, and saves their sessions before the machine goes, as with Delete
machine. The project's row stays with only its name and icon (`deleted_at`) for as long as a thread names it, so the
threads keep saying where they were, stay in search, and can be read; nothing else sees the row, and a new project can
take the name. Such a thread has nowhere to run: the hub refuses its messages and won't reopen it, and the app shows
**Move to project** in place of the message box. Once moved it carries on like any other. A paired computer's files and
sessions stay on it.

A new thread shows its first message as its title until a real one comes: the agent's own, from ACP's
`session_info_update`, for the agents that name their sessions (Antigravity, Grok Build and OpenCode), or else one a
throwaway session writes on the cheapest model of the thread's agent (`HarnessInfo.title_model`: Claude Haiku 5.5,
Gemini 4 Hydrogen at low effort, GPT-6 Luna), when it has one. The hub waits 90 seconds for an agent's own title before
it asks, and a title never replaces a name the thread got some other way. A throwaway session runs in its own temporary
folder, which the runner deletes with the session's files afterwards, so it never becomes a thread, is never synced to
the hub, and never shows among the sessions to bring in; its tokens count in the usage stats under the thread, as a call
rather than a turn. The app starts it with the model and effort last picked for its harness, in any project, on any
device; the hub keeps one pick per harness and sends changes to every open app. Its permission mode is the harness's
`default_mode`, the freest it has, unless another is picked for that thread.

The hub fits settings to the thread's harness wherever they come in (a new thread, a message or change with settings, a
pick, `threads.start`, an imported session) with `corra_proto::settings::fit`, and the thread stores the result. A mode
the harness offers stays. A mode from another harness becomes the one here with the most access that is still no more
than the source mode's, by the access levels in `HarnessInfo.modes`; a thread can't start when there is none. Of two
with full access it's the `default_mode`, and that change isn't told, since neither holds back. An unknown mode stays on a harness whose modes can be the user's own (OpenCode's agents), and otherwise counts as the least access.
No mode becomes the harness's `default_mode`. Claude Code's Auto on a model without auto mode becomes Accept edits, as
does a mode an agent offers only sometimes (`if_offered`, Antigravity's Auto) where the thread's session, or else the
agent's newest list, doesn't have it, and an effort the model doesn't offer becomes the nearest lower one it does, or
else its lowest. A thread an agent starts takes the calling thread's effort and permission mode, fitted when it runs
another agent. From any mode with full access it starts in its own `default_mode`, so it never stops to ask when the
thread that started it doesn't. It takes the caller's model only when it runs the same agent; otherwise it takes the
pick's model, or the agent's default. Each change shows as one notice on the thread, with the next message when the thread was idle, and
`threads.start` lists them in its result. The runner fails a turn whose mode its harness doesn't offer, and says so,
except for an `if_offered` mode, which it lowers the same way.

The composer accepts arbitrary file attachments, and local images referenced by an agent render inline in thread
markdown. Any other image in markdown, unless it's a `data:` or `blob:` URL, shows as a link to it, and markdown drops
styles, inline SVG, MathML, audio and video, so nothing an agent writes loads from another address. Typing, or pasting
with Ctrl+V, Cmd+V or Shift+Insert, while no field, terminal, menu or dialog has focus goes to the composer. Paste
follows the shortcut rather than the paste event, because a middle click on Linux also pastes the selected text.
The margins beside the message box scroll the chat too (`Gutter.tsx`), by wheel and by middle click.
Attachments, screenshots and photos included, upload over HTTP to the thread's machine, waking it if needed, before the
message goes, and stay in `~/.corra/uploads/<thread>` until the thread is deleted; the message carries only their paths.
While that machine is awake a file uploads as soon as it's attached, up to three at once, and the app sends the same
file to the same thread and machine only once within ten minutes (`web/src/lib/upload.ts`). An upload whose
connection drops is tried again up to three times, once there is a network; what the hub refuses isn't. When one fails
for good, the others go on and the next Send uses what arrived. A thread made for files that failed is kept for that Send,
for ten minutes. The message is fixed when
you send it: text and files you add while it uploads stay in the composer, and Stop during the upload cancels it and
leaves the message there unsent. Until the hub accepts a message, the app keeps its text in the browser, so a page
closed or reloaded meanwhile puts the text back in the composer, while a tab still sending keeps it to itself. A message
or a new thread still waiting for the hub can be edited or removed (`withdraw` in `conn.ts`) until it first goes out on
a connection; after that the hub may have it, so it can't. Desktop does the same for messages to threads on other
machines, which its runner keeps in `queued_sends` while the hub is away: it answers `unqueue` for them itself, and
refuses for one the hub may have. Losing the hub or getting it back changes nothing on screen: an app that says
`catches_up` in `use_hub` merges the runner's snapshot into what it shows and asks for each open chat from its last
event, so the runner doesn't tell it to start over. While the thread's machine is a paired computer that's offline, the hub streams each
upload of up to 64 MiB into its blob store, a queued message names that copy, and the hub hands each message's copies to
the computer, three at a time, before the message once it's back. Desktop writes a local thread's attachments into that
folder itself, so they need no hub. Runners and Desktops older than the hub, and messages queued before an update, can still carry an image's bytes
inside the message; the hub and the runner each take the bytes out where they read them (the runner also when it moves
an old `local.db` into its copy), into a blob, the runner's shelf or an upload, and pass a reference on. The runner fits
each image to what the thread's agent and model take, as their `HarnessInfo` says: a format the agent can't read (HEIC,
AVIF, TIFF, BMP) becomes JPEG or PNG, and no image is larger than the model's native size or over its byte limit; one
that already fits goes as it is. It decodes as many images at once as fit in a quarter of the box's memory at 192 MiB
each, up to one per core (one on a 1 GB box), each HEIF image on its share of the cores (up to four threads), scaling
down while it decodes where the format allows. Images share the room a request has left: the hub counts the images each
thread's agent holds (count, bytes and tokens), and after a compaction keeps counting the newest message's, since the
agent may have compacted before reading it. Each new image gets an equal share of what's left of half the context window
and of 90% of the request's bytes, and images past the agent's count or with too little room go as files, with a notice.
The agent gets each image with its original's path. A step shows every picture its tool gave back: an image the agent
read, a screenshot from an MCP tool, one it made, also in a subagent. `agents/pictures.rs` keeps the ones an agent sends
along, whatever its shape for them, and takes the others from the file the agent read or saved. The runner
keeps what it sent and a thumbnail of at most 384 px in `~/.corra/blobs` for 30 days, and for as long as an event not
yet sent to the hub names them, which is also where Desktop shows a local thread's images from without the hub. Desktop
keeps the other pictures it downloads in Electron's own disk cache until you sign out. A message to the hub over its 64
MiB limit goes without its largest parts, each replaced by a notice the thread shows, and both hub sockets take frames
up to that limit.

A message sent mid-turn is either sent now, and the agent reads it at its next step, or queued in the hub and sent when
the turn ends, one per turn. Only a person's Enter, or `queue` in `threads.send`, queues: what the hub says by itself
(CI results, reminders, news of other threads, answers) and what agents send each other goes now. A message sent now
while the turn still starts, as when its machine wakes, or while its paired computer is offline, waits in the queue
marked `for_this_turn` (so it survives a hub restart) only until the turn has started; then all of those go into it, in
order (`send_what_waited_for_the_start`). While one of them waits, a later message waits behind it. Whichever way a
message goes, it goes only once every earlier one of its thread was handed over on the connection its machine has now
(`turn_to_go`); one that a lost connection left behind goes first. A message to a thread whose paired computer is
offline is also marked as waiting for that computer. A turn there stays open while the computer is away, so its question
can still be answered after the hub restarts. When the computer connects, the hub first closes any turn it left behind
and sends again the message it hadn't taken; then the first waiting message starts a turn, unless that redelivered
message already did. The rest go as they would have online: those sent now into that turn, those the user queued one per
turn. Any of them can be edited or removed meanwhile. Removing the computer takes its waiting messages out of the queue
and shows each one's text in a notice in its thread, and the thread then refuses new messages, since it has nowhere to
run. The app's snapshot keeps a removed computer that any thread still names, so those threads go on saying it was
removed after a reload; other removed machines are left out. The queue survives restarts and shows on every device. Stop
shows while the thread is busy, even with a draft in the composer. It works like the harness's own: nothing runs after
it, and anything queued, unread or not yet on the machine goes back to the composer with its attachments. The hub's own
notes among them wait for the next turn instead.

Each message has one id, made by the app or by the hub for its own, and keeps it in the app, the hub, the runner and the
event that shows it, so one sent twice goes once. The hub keeps each message it sends a machine until the runner's copy
of the event arrives or the runner gives the message back, and the runner remembers the ids it has taken for 30 days.
What one app does to a thread happens in the order it was done, and each message reaches the agent with the thread's
settings as they are at that moment, so a mode picked while a machine wakes or a runner is away already holds for it. A
confirmed message still counts as on its way until the thread's status next changes or its session ends, for at most 10
seconds, so a message queued meanwhile waits for the turn the first one starts instead of slipping into it. The runner
keeps each event until the hub acks it and sends it again when it reconnects, even after a restart, so events from
before a machine slept still arrive. It sends none it couldn't save first: on a full disk it holds the thread's output
and stops the agent, and the thread gets one notice that names the machine (`DiskFull`). Once there is space the held
output goes, the turn closes as stopped and waiting messages run. A turn whose machine restarts or sleeps is closed as
stopped. When a machine that kept its memory comes back still working on such a turn, the hub stops it there before it
sends anything new. An answer or a Stop lost with a machine's connection goes again once the machine is back and still
asks or works, and the hub stops the agents of threads that were deleted or moved to another machine meanwhile. A delete
waits for a message that is going out and then stops the agent it started. The hub keeps the ids of messages another
thread sent in `sent_by_threads`, so search can tell them from the user's.

An app shows a message as being sent until its event arrives. Each app with the thread open hears when a Stop or a
settle takes such a message back (`taken_back`). A subscribe answers with the messages still on their way, and one that
is neither there nor in the thread goes back to the composer of the app that sent it. A Stop names the turn it is for,
which for a message on its way is the message's id, and one for a turn that already ended stops nothing: neither the hub
nor the runner lets it reach the next turn. A Stop without a turn, from an older app or hub, means the current one. A
Stop also has an id of its own. The hub moves what it takes back into `given_back` in one transaction, answers a
repeated Stop with the same messages, and keeps them until the app says it has them (`took_back`). An app repeats a Stop
whose answer was lost with its connection. If it never comes back, the next app that opens the thread a minute later
gets the messages in its composer.

A failed turn keeps the agent's error as it came. A known one (overloaded, rate limited, a usage limit, a sign-in that
expired, a conversation too long for the model, the provider's server error, a network failure) also gets one plain
sentence from `corra_proto::turn_error`, which the hub adds as the event's `summary` whenever it reads or appends one
and never stores, so older turns get the same words. It is known only by the shapes each provider's errors take, such as
a status code after `API Error:` or an error type like `overloaded_error`, so a tool's own 401 or a full disk stays as
it came. The app shows the sentence with the raw error under Details, push and Desktop notifications show the sentence,
and the notes other threads get carry the sentence and the raw error; anything unknown shows as it came. A failed turn
with no reset time shows as Limited only when the same classifier calls it a usage limit; a provider asking for a short
pause doesn't count.

A turn that hits a usage limit fails with the reset time, and a minute after the reset the hub tells the thread to
continue, at most twice in a row, unless the thread was settled or trashed meanwhile. When the agent gives no time, as
OpenCode does for some OpenCode Go limits, the hub reads that account's usage at once and plans for the last reset among
its full windows, unless a new turn started meanwhile. Without such a reading, as for OpenCode signed in on the machine
itself, the thread waits for you. With **Resume after a usage limit** off in Settings › Threads, the hub plans no
continues and drops any already planned within 30 seconds. Usage comes from each harness: Claude Code's rate-limit headers through a local proxy in the runner, Antigravity's
`agy /usage`, OpenCode Go's `https://opencode.ai/inference/go/v1/usage` (with the OpenCode key), and Codex's
`https://chatgpt.com/backend-api/wham/usage` (with the hub's ChatGPT sign-in) every five minutes while a thread of
theirs works and when the usage panel in the sidebar opens, Grok's `https://cli-chat-proxy.grok.com/v1/billing` the same
way (with the hub's Grok sign-in, or `grok usage` on a machine with its own), plus `account/rateLimits/read` and
`account/rateLimits/updated` from `codex app-server` (for local or `CODEX_ACCESS_TOKEN` logins) and the ACP quota
extension from any ACP agent that offers it (`quota/status`, `quota/status_update`, and reset times or waits from
`-32003` errors). Each window remembers which source it came from, and Codex's hub and runner readings share the same
window keys so they merge instead of duplicating. Each reading belongs to an account: a fingerprint of the login its
session was started with, which the hub names, or the machine when that machine uses its own login. Switching logins or
signing out shows the new account's windows and blocks, and a late reading of the old account can't change them. Empty
ACP quota snapshots are ignored so unavailable quota does not overwrite or fake freshness. A source that lists every
window it has (the OpenCode Go and Antigravity polls, ACP `quota/status`) replaces only its own windows; a Claude
response names only the windows its request touched, so each reading updates those and keeps the rest. A limit a turn
hit stays blocked until its reset, or until a reading of that window shows room left (under 100%); a full reading that
leaves the window out doesn't clear it, and a block with no reset time clears when a turn of that agent finishes. Claude
Code's `get_usage` can't fill the gaps: a `claude setup-token` token lacks the scope it needs. The hub keeps only each
window's latest reading.

The hub adds up every finished turn that reports usage, by harness, model, project and thread, for the Usage page and
each thread's card: tokens, reasoning tokens (counted within output for every agent), cache reads and writes, running
time, compactions and cost. A Codex turn adds up its requests, those of its subagents and compactions included. Claude
Code reports each turn's cost per model at API list prices, and so does Grok Build when xAI sends one; its session's
totals before and after the turn are compared, subagents included. OpenCode's reported session cost is ignored: its
turns are priced from their tokens at list prices, with reasoning tokens counted as output. A turn with no cost Corra
trusts, such as an Antigravity or OpenCode turn, is priced from the list prices of models.dev when it's recorded, and
keeps that estimate (`usage_turns.estimate_usd`) when the prices change or a model leaves the list; the app marks that
part as an estimate. A kept OpenCode turn whose cost is under a quarter of its list price is repriced on each start and
price download. Once a day the hub downloads `https://models.dev/api.json` into a temporary file, capped at 64 MB, and
keeps only the base prices of the Anthropic, OpenAI, Google, xAI, OpenCode and OpenCode Go models in `model_prices`,
with each model's name, so the Usage page names every agent's models alike (a variant after the listed id, like `-high`
or `/max`, follows the name in brackets, and a model models.dev doesn't name keeps its id); prices for longer contexts
aren't applied. Beside them sit the prices Corra shipped with before (provider `corra-seed`), which price a model
models.dev doesn't list and every turn before the first download. Each download, and each start of the hub, also prices
the turns whose model had no price until then. A model named `provider/model`, as OpenCode names them (even with a
variant after it, like `opencode-go/deepseek-v4.1-flash/max`), is priced from that provider, and a missing cache price
is the input price. A rewound or deleted thread keeps its usage counted, and a fork doesn't count the turns it copied.

The Usage page also shows what Corra spends beside the agents, as estimates from list prices. Each machine a provider
makes keeps spans of its awake and asleep time in `machine_usage`, with its provider, kind, size, disk and project; a
change of size, kind or disk starts a new span, and spans survive a hub restart. A span is priced from the provider's
list prices in `pricing.rs`, which names each price's source and date; asleep, only disk is priced, where the provider
bills it and the hub knows its disk. Daytona and Sprites bill the files a machine keeps, awake or asleep, so those are
priced from the disk it had in use when it last connected, as "up to". A provider that bills use rather than size (Modal,
Sprites, Daytona, Sail) is priced at the machine's full size and shown as "up to", unless it tells what it billed
(`Provider::tells_its_bill`, Modal and Sail; Sail's is its own estimate at its list prices). Then `bills.rs` reads the
bill by the hour into `machine_bills`, once an hour, with the last two days
again since they can still change. The bill is for all of Corra's machines there together, so each billed hour
(including $0 hours) is shared among the machines awake in that hour by their full price; hours it hasn't billed
yet are priced at the share of the last billed week. Paired computers cost nothing and don't show, rented servers aren't counted, and
a machine with no project, like the phone, shows under its own name. Each Exa search or fetch the hub makes is kept in
`exa_calls` with its thread, project and list price. A report always lists the machines and searches of every project;
the app narrows them to the project it filters by, and adds them to each project's row.

The Usage page asks for a range in the app's time zone: the last 24 hours by hour, the last 7 or 30 days by day from
local midnight, and all time by day, by week past 92 days, or by month past three years. The report groups the turns in
SQL, so the hub's memory doesn't grow with the history: totals, each agent's cost and tokens per hour, day, week or
month, the agents, models and projects, and the 50 most expensive threads. The hub caches report summaries in memory by
range, filter, thread, zone and time edges, and clears them when `usage_revision` bumps on turns or prices. The app
caches up to 16 reports per range, filter, thread and zone. A filter by agent, model or project narrows all of it but
its own list, which still offers the others. Cost an agent reported, cost estimated from list prices and tokens of a
model with no price stay apart, so tokens with no price never show as free. A thread's title call counts in the cost but
isn't a turn, so the cost of an average turn leaves it out.

A thread used after its prompt cache expires reads its whole history again at full price. Each agent's `HarnessInfo`
records its compact command and how long its cache lasts: Claude's about an hour on a subscription and five minutes with
an API key, Codex's at least 30 minutes (OpenAI's default for GPT-5.6 and later). OpenCode's depends on the provider and
Antigravity's and Grok Build's aren't published, so none of them has one. When on in Settings, the hub sends the compact
command to an idle, unsettled thread over `compact_over` tokens (default 200,000) shortly before its cache expires,
unless its agent's usage limit is in force or its machine's runner is waiting to update, and a notice in the thread says
so. It leaves sub-threads alone, since most are never used again once they're done, and a thread that moved since its
last turn, since its new folder and project already made its cache useless. The auto-compact
setting reaches each agent as `CORRA_AUTO_COMPACT`, and the runner turns it into the agent's own: Claude Code's
`CLAUDE_CODE_AUTO_COMPACT_WINDOW` or `DISABLE_AUTO_COMPACT`, Codex's `model_auto_compact_token_limit`, and OpenCode's
`compaction.auto` for Off. OpenCode and Grok Build have no such setting for a size in tokens, so the runner asks them to
compact once a model call used that many; OpenCode 1 ignores the size. An agent with no such setting is left as it is.
Settings are one typed row (`HubSettings` in `crates/corra-proto/src/app.rs`), cached in the hub and changed one field
at a time.

A thread can follow another in its project, and a manager can follow any: when the followed thread finishes, fails or
waits, the follower gets a short message. Cross-project follow notes carry status only, without reply text. Each thread
has one follower, and following can't go in a circle. A thread that loses one it followed to another is told, unless
it's settled. A turn that ends with subagents still running is reported once they finish, even across a hub restart.
`threads.change` settles, reopens, moves, renames or pins up to 200 threads in one call, like the app does: settling
deletes a thread's fresh machine, and the caller stops hearing from it. It changes what it can and names each thread it
couldn't change with the reason; a call for one thread fails with that reason instead.

A note that a thread finished carries its last message up to 8,000 characters; a longer one ends with a line saying
where it was cut and how to read the rest. A turn that ran the agent's compact command sends no note. `threads.read`
reads one turn at a time, counting back from the latest and skipping turns that ran the compact command: what was
asked, how it ended and its final message in full, or with `final` that message alone. The whole prompt, past its first
2,000 characters, comes with `page`, and so do its steps, 40 to a page: messages, what the user or another agent said
meanwhile, and tool calls without their output. The last steps come by themselves for a turn that is running or failed. `final` without a turn reads the latest turn that finished, and says so when a newer
one is still running. A turn that never recorded its end, because its machine stopped mid-turn, reads as unfinished
once the thread is idle.

Which threads each tool reaches is under Managers above. `threads.list` lists open threads, or settled ones on request,
latest activity first and 30 to a page. A nested thread isn't listed: the thread that started it carries how many it has
and how many work, wait or failed, and `started_by` lists them. `projects.list` names each project and where it runs,
and gives all its settings when asked for one. Every form of `threads.start` passes the same two checks, `place` in
`manage/start.rs` for who may start where and the hub's `admit_thread`, which keeps managers and other threads apart,
before the hub keeps a new thread; an imported session and a fork pass `admit_thread` too. `threads.search` finds what
was said in any thread the caller may read. It answers with one short line for each match, two for a thread, since long
excerpts cost an agent more than opening the thread it wants. An id whose last six characters match another readable
thread's is given in full. `said_by` keeps to what the user, agents or other threads said, and `thread` searches one
thread, `me` for what a compaction dropped.

`files.list` and `files.fetch` reach the machine of any thread the caller may stop or change. They call the hub
functions the app's Files panel and download button call: `list_dir` lists a folder, of which `files.list`, which wakes
the machine first, shows the first 500 entries and counts the rest, and `files.fetch` starts a download as the app's
button does and streams the file, or a folder as a zip, from that machine through the hub into the caller's
`~/.corra/uploads/<thread>/`, never holding it whole. A download wakes the thread's machine if it sleeps, or waits for
it while it starts, and waits until the machine starts sending before the app gets its one-time link, so a missing file
or an unreachable machine shows as an error in Corra rather than as a failed browser download; the browser then writes
the stream to disk. The link works for five minutes, and opening it again, as some browsers do to resume, starts the
transfer again. A fetched image also reaches the agent as an image, which the caller's runner sizes for its agent as it
does any other. Claude's stream records it in the tool call's result; for ACP agents, whose streams carry no images, the
runner adds it to the tool call's event when the call completes, so the hub counts it either way.

`threads.start` starts one thread, or up to 12 at once that work in parallel, each with any agent, model and effort. A
new thread works in the caller's folder when it runs on the caller's machine in the caller's project, and otherwise, as
for every thread a manager starts, in its project's folder on that project's machine; it can instead get its own git
worktree of each repo in the caller's folder, on the branch `corra/<id>` under `~/.corra/worktrees/` on the caller's
machine, so the caller's working copy stays as it was, or run on a fresh temporary machine. A worktree starts from the
upstream commit the repo last fetched when the caller's branch is only behind it, and from the caller's last commit
otherwise. By default a new thread is an ordinary thread in the sidebar. Started with `under_me`, it nests under the
thread that started it and stays there whichever of them is settled. Settling a thread settles what's nested under it,
stopping what still works: the app asks first, and `threads.change` refuses. A thread nested under another can't nest
threads under itself. The caller hears from what it started in one of three ways: from each thread as it finishes a turn
or waits, by following it (the default for one thread); once, when every thread started in the call has ended its turn,
or early when one fails (the default for several); or not at all. A thread started with others that starts a new turn
after they all reported is reported on its own. The hub keeps who waits on which threads in its database, so a wait
survives a restart. The end of a turn is saved in one transaction with a mark that nobody was told of it yet (`untold`),
and what the waiting thread hears is saved as one of the hub's notes in one transaction with taking that mark away
(`hub/news.rs`), so a hub that dies in between tells it once when it is back. A thread deleted before it ends counts as
ended, and one the caller stops counts as stopped only once the stop reaches it. The hub's own compaction of an idle
thread doesn't count as a turn, and a thread another thread follows or waits on doesn't notify you; the one that waits
does. `threads.read` of a thread the caller started with its own worktree or fresh machine also shows its commits and
the files it changed. Deleting a thread deletes the threads nested under it: the hub stops them and deletes their fresh
machines, and removes each worktree that has no uncommitted changes, keeping its branch.

What's left of a worktree is cleaned up by a job per worktree in `worktree_chores` (`worktrees.rs`), which the hub does
once its machine is connected, so a sleeping or offline machine is cleaned when it's back. Nothing waits for one: a round
puts off the jobs it takes by ten minutes before it starts them, so two rounds never do the same one, and a job is
forgotten only once it's done. Ten minutes after a thread
with a worktree is settled or moved, the runner deletes the `target`, `node_modules` and `dist` folders that git
ignores in it, and leaves the code, uncommitted changes and other ignored files, so a reopened thread carries on after a
rebuild. A deleted thread's worktree is removed the same way; one with uncommitted changes stays, without those folders.
A folder an open thread works in is left alone and looked at again later.

Agents can schedule one-shot reminders with `reminders.set`, stored in the hub's database so they survive restarts and
wake a sleeping machine when due.

`github.checks` with `wake` tells a thread when CI on a commit is done, so it can end its turn and its machine can
sleep. The wait (`ci.rs`) is a reminder with a row in `ci_waits`, which is why it shows in the thread and can be
cancelled like one. The hub asks GitHub every 20 seconds, at most four commits at a time and one commit once for all who
wait on it, for every check run and commit status, counts a workflow run with jobs still to
come as unfinished, and sends the thread one message with the result. It also sends one when no check starts within 3 minutes or CI isn't
done after 3 hours. Settling the thread ends the wait.

When a thread waits on me, finishes or fails, the hub notifies me unless an app is open and focused: Web Push, signed
with the hub's VAPID key and encrypted so the push service can't read it, or a notice in an open tab where push isn't
available. Every device is sent its own at once, and one whose push service doesn't answer or is overloaded is tried
twice more, after 1 and 15 seconds. While Desktop is connected, desktop browsers on the same system (macOS, Windows,
Linux) get neither, so
Desktop shows each notice once; phones, tablets and browsers the hub can't place still get theirs. The hub tells them
apart by User-Agent, and the app adds whether it's Desktop and whether it runs on a touch device, since an iPad's
Safari says it's a Mac.

A thread shows Done in the sidebar once a turn finishes with a reply I haven't seen. The hub keeps what I've seen, so
looking at the thread in any app clears it everywhere. Compaction the hub starts, checkpoints and stopped or failed
turns don't count as replies.

The sidebar lists the managers in one card on top, oldest first, so they keep their places; they can't be pinned,
settled or moved to a project. Then come pinned threads, then each project or computer with the newest message I sent in
any of its threads first, and its threads in that same order. The hub times only messages sent from the app, not ones an
agent or the hub sends; a thread with none counts from when it started.

Closed, the sidebar is a strip with each manager, which opens it, and one tile per project, in the same order. A tile
shows the most urgent state among its project's threads and opens a menu of them.

The message box holds everything about the next message: files, permissions, how full the context is, the model and
effort. Its context button opens the exact numbers with the thread's cost. The text has its own row above the buttons.
Branch, line changes and pull request are in the thread's card. Resting the pointer on a thread in the sidebar opens a
card with every detail and action. Its facts load first, so nothing in it moves, and asking for them never wakes a
machine. With the sidebar closed or the thread in its own window, the chat's top left corner names the project, the
thread and a machine that isn't awake, and the name opens the card. Where the chat is too narrow to leave its corners
empty, its first lines fade behind them. A phone has a bar with the way back and the name instead. The side panel's
button sits on the same spot whether the panel is open or closed.

A message from another thread is a card with that thread's icon and name, which opens it, in the chat and among the
queued messages, so it never looks like one of the user's.

Find (Ctrl+F) searches every message in a thread, not tool calls or thoughts, by reading the whole log with no index.

Ctrl+K takes keyboard input straight away, even while the switcher loads, so a search cannot go to the agent.
It also finds what was said in any thread, settled ones and the trash included, below the titles that match. Enter
opens the thread at that message with the words marked. The hub answers it, and `threads.search`, from a full-text index
in its own database (`crates/corra-hub/src/search/`). The index covers the user's messages and the agents' replies. It
leaves out tool calls, thoughts, subagents' messages, the notes the hub writes, and turns that run the compact command.
`words.rs` splits messages and searches alike: it drops case and accents, splits a name like `loadProfile` or
`load_profile` into its parts and keeps the whole, and cuts scripts written without spaces into pairs of characters. The
index keeps only which message holds which word, about 2% of the database. Other forms of a word, longer words it begins
and typos are looked up among the indexed words when someone searches. The best messages are then read from the log and
ranked by how many of the words they hold and how rare those are, how close together they stand, how recent the message
is and whether the user wrote it.

A message is indexed in the transaction that adds it, and a rewind takes messages out the same way. Threads from before
the index, imports and forks are read in the background, in short steps with a rest as long as each step, and until
that's done results say how far it is. Deleting a thread takes it out of every result at once; within about ten minutes
the hub rewrites the index without its words.

An idle unpinned thread, unless it's a manager, settles after 3 days, and a message unsettles it. A thread in the trash
is deleted after 30 days unless it's pinned. Settings changes both or turns them off.

## Not built

- Starting a thread in its own worktree from the app (agents can, with `threads.start`), commit buttons, a file editor,
  iOS.
- More than one person per hub, git hosts other than GitHub.
