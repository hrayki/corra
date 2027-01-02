# Providers

Corra runs an agent harness on a sandbox. This is what it supports, and what it doesn't.

## Harnesses

- **Claude Code**: supported. The runner drives it through its stream-json interface, which isn't documented, so a
  Claude Code update can break Corra. It signs in with `claude.token` or `anthropic.api_key`, or on a paired computer
  that keeps its own logins, with the login Claude Code has there, which a thread can start itself. When Auto couldn't
  check an action, Claude Code counts the whole run as an error even though Claude finished. The runner turns that off
  (`CLAUDE_CODE_DISABLE_UNCHECKED_ACTIONS_ERROR`), so such a turn ends as done and the action shows as refused. From
  February 16, 2027 at 18:00 UTC, Auto needs [checks by Anthropic's
  server](https://code.claude.com/docs/en/auto-mode-classifier-billing#keep-auto-modes-checks), and actions that need
  one are refused without it. By then every machine has to run Claude Code 2.1.345 or later, also where a project's
  setup installs it. The runner's usage proxy has to keep passing on the `anthropic-beta` header, the `safeguards` field
  of a request and the `safeguard_results` of a reply unchanged, as it does now, and nobody may set
  `CLAUDE_CODE_AUTO_MODE_SERVER=0`. An `ANTHROPIC_BASE_URL` of your own has to pass them on too.
- **Antigravity** (`agy`): supported, through `agy`'s Agent Client Protocol server. Each machine signs in with Google
  through `agy`'s own login, or uses `gemini.api_key`. The runner starts `agy` without a display, so its sign-in never
  waits on `agy`'s own onboarding page; the link and the code go through the app. Google's terms (section 6, changed
  November 30, 2026) allow running the unmodified `agy` behind another UI over ACP, but not using its OAuth tokens
  outside `agy` or turning it into a raw model proxy, so Corra only talks ACP to `agy` and never reads its credentials.
  `agy` calls every MCP tool through its own `call_mcp_tool`, which Corra shows as the tool it calls. A subagent is done
  when it messages its parent or when `agy` says it went idle, whichever comes first. ACP has no word for stopping one
  task, so Corra cancels a subagent's own session, and ends a command by the processes `agy` marked with its tool call
  (`ANTIGRAVITY_SOURCE_METADATA`). A command that outlives its turn, like a dev server, shows until those processes are
  gone, also when a subagent started it. A fork or rewind passes the last message to keep in `_meta.jetbrains.air.fork`,
  which `agy` takes from 1.5.28 on; an older one forks from the last turn and can't rewind. `agy` can't rewind over ACP,
  so a rewound thread goes on in a fork of its conversation. `agy` doesn't tell ACP when it compacts, so the runner
  reads the checkpoint from its transcript, which is also where a subagent's steps, pictures, model and tokens come
  from. An error of the model's API reaches ACP as a reply that starts with "⚠", so the runner fails the turn when its
  last reply does and came without a token count, which every real reply has. ACP gets no output for some of `agy`'s own
  tools, such as a web search or its list of running commands, so those steps show only what was asked. `agy` answers an
  MCP server's question with no by itself. The compaction size goes in `AGY_CLI_AUTO_COMPACT_OVERRIDE`; above 786,432
  tokens `agy` uses that number.

- **Codex** (`codex app-server`): supported directly through `@openai/codex`'s JSON-RPC app-server. The runner downloads
  Codex's build for the machine from npm into `~/.corra/codex/` the first time a thread needs it. It uses the ChatGPT
  plan the hub signed in to (see `architecture.md`), else `codex.access_token`, else `openai.api_key`, or on a paired
  computer that keeps its own logins, the login Codex saved there, which a thread can start itself with a code to enter
  on OpenAI's page. Codex can't take a message sent now while it compacts or before it has named its turn. The runner
  holds the message and sends it ahead of the hub's queue once Codex can take it, as a turn of its own if the turn has
  ended. Codex's own interrupt leaves subagents running, so Stop also interrupts each subagent of the turn. A subagent
  shows under the name Codex gave its task, with its model, and its tokens count under that model; Codex doesn't pass on
  what it was asked. It shows as working until its turn ends, then as done, failed or stopped, with its last message or
  error. An approval a subagent asks for after the parent's turn has ended shows after that turn. Codex keeps a command
  running past its turn, and interrupting a turn or subagent leaves the command it was waiting for alive as well. So the
  runner asks for the list (`thread/backgroundTerminals/list`) when a turn ends, shows what still runs, and ends one
  with `thread/backgroundTerminals/terminate`; Stop ends the command the turn waited for and leaves earlier ones. Newer
  models ask questions without waiting (`request_user_input_async`). Corra shows the same card as for any question and
  keeps the turn open until it's answered; the answer goes to Codex as a message. Codex lists its skills, which Corra
  offers after `/` and attaches to the message that names one. A goal Codex sets itself shows as a notice when it starts
  and when it ends. Current models have no to-do tool in Codex, so its threads have no to-do list.
- **OpenCode** (`opencode serve`): supported, through the [API of OpenCode's own
  server](https://opencode.ai/docs/build/api), some of which OpenCode still calls experimental. The runner downloads
  OpenCode's build for the machine from npm into `~/.corra/opencode/` the first time a thread needs it. It uses
  `opencode.api_key` (OpenCode Go and Zen), `anthropic.api_key`, `openai.api_key` and `gemini.api_key`, and on a paired
  computer that keeps its own logins, the providers OpenCode signed in to there. With none of these it runs OpenCode's
  free models. On such a computer, a model whose provider needs a login shows a sign-in card in the thread when that
  provider has a sign-in that works from any device: ChatGPT, the OpenCode account and SuperGrok do. It runs MCP tools
  inside scripts (its `execute` tool), so the timeline shows the script and, once it ends, the first 50 calls it made:
  Corra's own tools and subagents beside it, the others under it. A shell command it leaves in the background shows as
  running until it ends, also one a script or a subagent started, and each can be stopped on its own, as can each
  subagent; OpenCode hears of it with its next turn. Its subagents always run in the background, so their steps go on
  after the turn that started them. When a model call fails, OpenCode waits and tries again by itself; the thread gets
  a notice when that wait is 10 seconds or more, or from the third retry on. OpenCode 1 still works, through its ACP
  server (`opencode acp`) and with less: no rewind, no fork from an earlier turn, no Ask first or Accept edits, and
  nothing stops on its own.

- **Grok Build** (`grok agent stdio`): supported, through `grok`'s Agent Client Protocol server and its own `_x.ai/…`
  extensions, which aren't documented as stable. Written against `grok` 2.0.31. The runner downloads xAI's build for the
  machine from `x.ai/cli` into `~/.corra/grok/`, checks it against the published SHA-256, and keeps `grok`'s own updater
  off. The build is about 370 MB, needs glibc, and unpacks another 390 MB into `~/.grok/runtime` at its first start. A
  thread's process takes about 500 MB of memory for as long as Corra keeps it.
  - **Sign-in.** It uses the Grok plan the hub signed in to, else `xai.api_key`, or on a paired computer that keeps its
    own logins, the login `grok` has there. `grok`'s own sign-in needs a browser on the same computer and shows no code,
    so a thread can't start it. The hub's sign-in is the device-code sign-in xAI's own server offers, with the client
    and scopes of `grok` itself. The machine gets only short-lived access tokens, through the hook `grok` has for that:
    it runs `GROK_AUTH_PROVIDER_COMMAND` when it needs a token and again once one is refused, and keeps it in memory.
  - **What it counts as.** With the hub's token, `grok` sends its model requests to the same address as after its own
    sign-in (`cli-chat-proxy.grok.com`), with the same client, mode and token headers, so they count against the plan
    and not as API use. The command has to name `https://auth.x.ai` as the token's issuer; `grok` then treats it as its
    own session and reads the account from xAI. Against `grok`'s own sign-in, 1.0.122's, two things differ: 2.0.31 also
    repeats the token in `x-api-key`, and sends no user ID or email headers. Its error messages call any token it didn't
    fetch itself `Auth: ApiKey`, and `grok usage` can't read the plan with it. With `xai.api_key` the requests go to
    `api.x.ai` and are billed by use.
  - **Never both.** A thread on the plan starts without `XAI_API_KEY` and the other variables `grok` takes a key from,
    and never falls back to one. A model in the user's `~/.grok/config.toml` with a key of its own would win over the
    plan without a word, so a thread on the plan refuses to start and names that model.
  - **Images**: [JPEG, PNG and WebP](https://docs.grok.com/developers/model-capabilities/images/understanding).
  - **Stopping.** One background command or subagent stops on its own. A message sent now is read at `grok`'s next step,
    and Stop gives it back when `grok` hadn't read it. Saying no to a request ends the turn: `grok` has no way to refuse
    and go on.
  - **Fork and rewind** work at any message. `grok` forks the whole session and the runner takes the turns after the
    message out of the copy; files are Corra's to restore, as for Claude Code.
  - **Compaction.** `/compact` and `grok`'s own compaction show in the timeline. The size `grok` compacts at can only be
    set in its config file, so the runner sends `/compact` itself once a turn has used the size picked in Settings.
  - **Sessions** are a folder each in `~/.grok/agent-host/sessions`. `grok` takes rules only for a new session, so
    before it reopens one the runner puts the current rules and folder into that session's files. It reopens a session
    only with the extra folders it began with, so the runner names it none; its tools reach them by path anyway.
  - **What a step shows.** `grok` calls a command that exits with an error completed, puts what a search found in fields
    of its own, and a picture from an MCP server as base64 in the answer's text; `grok/tools.rs` sorts that out. How
    full a subagent's context was is only in its session's database, so the runner reads it there.
  - **Web search** fails on the plan in `grok` 2.0.31: it asks for a tool named `web_search_preview`, which xAI's server
    refuses with a 422, whatever model `[models] web_search` names. The agent sees the search fail and goes on with
    `curl` or an MCP server that searches.
  - **Folder trust.** `grok` reads a folder's `AGENTS.md`, skills, hooks and MCP servers only once you trust it. A
    thread started there says as much, as with every other agent, so the runner turns that question off
    (`GROK_FOLDER_TRUST=0`).

The runner keeps its own copies of all five up to date, under `~/.corra/`. An agent a cloud project's setup installed is
used instead and left alone; the project page says when a newer version is out. One that a provider's image ships is
passed over. See Updates
in [architecture.md](architecture.md).

Antigravity, Grok Build and OpenCode 1 share one ACP client in the runner (`agents/acp/`); what differs between them is
in each one's own file: how it's installed and updated, behind the `Harness` trait, and how it speaks ACP, behind
`AcpAgent`. Where Grok Build says something in its own way, `grok/dialect.rs` turns it into the standard message on the
way in and back on the way out (`Dialect`), so the client knows only one way. Claude Code (`agents/claude/`), Codex
(`agents/codex/`) and OpenCode (`agents/opencode/`) each have their own native driver. Each harness describes what it
can do in a `HarnessInfo` (fork, rewind, stopping one task, usage, effort, permission modes and the access each allows,
the images each of its models takes, and how it takes each shared agent setting), and the app shows only what the
thread's harness supports. Of the shared agent settings, Codex's attribution follows its signed-in account, Antigravity
and OpenCode have no memory or attribution to turn off, Grok Build has no attribution to turn off, and OpenCode sends no
telemetry. Codex takes telemetry off as `-c analytics.enabled=false`, `-c feedback.enabled=false` and `-c
otel.metrics_exporter="none"` passed directly to `codex app-server`. Telemetry off also stops Claude Code fetching its
feature flags, which a few of its features need. Claude Code forks from any turn and rewinds. Codex forks from the last
turn, and from an earlier one it ran through Corra by passing that turn's Codex id to `thread/fork` as `lastTurnId`. It
rewinds with `thread/revert`, which takes turns out of the conversation; Corra undoes their file changes itself, as for
Claude Code. Codex can't rewind a conversation it saved in its older format, so the runner looks at the format first
(`history_mode` at the top of the session file) and refuses with the reason before anything changed. OpenCode forks and
rewinds at any message, and each turn is marked with the message it ended on and its place in the conversation, since a
fork gives every message a new ID. Antigravity and Grok Build fork from any message and rewind by going on in such a
fork. Subagents, background commands and waits reach the app in one shape whichever harness ran them. So do pictures
(`agents/pictures.rs`), the questions an MCP server asks (`corra-proto/src/forms.rs`), and how a step ended: a command
that exits with anything but 0 is failed and shows its exit code, and one you declined is denied. Waits are Claude
Code's `ScheduleWakeup`, Codex's `sleep`, `agy`'s `schedule` and Grok Build's `Await` with nothing to wait for; OpenCode
has no such tool. A subagent's row shows its model, its steps and the tokens its last request held. Corra's MCP tools
are named `corra.<tool>` in the timeline whatever name the harness gave them.

Claude Code and Codex say when they answer with another model than the thread's (`tells_model_switch`), and the thread
shows a notice with both models and the reason the agent gave. Claude Code switches the whole session when a safety
filter stops a reply, so the thread's model becomes the new one. Codex switches one request at a time. When it lists
the new model, the thread moves to it as well; otherwise the next turn asks for the thread's own model again. A
subagent's switch shows as a notice only.

What's still missing, which a test in `corra-proto` keeps to exactly this list: Codex, Antigravity and Grok Build can't
turn off compacting when a conversation is full. Antigravity, Grok Build and OpenCode aren't compacted while idle, since
none says how long its models keep a conversation cached, and don't say when another model answers. OpenCode has no
model that reviews actions, so no Reviewed mode. Only Codex runs in Workspace access: Claude Code, Antigravity and Grok
Build have sandboxes that Corra doesn't use yet, and OpenCode has none.

### MCP servers a thread is given

How a thread's MCP servers work is in [architecture.md](architecture.md#mcp-servers). Every agent takes their tools,
resources, pictures, progress and cancelling, and every question is Corra's card. What differs:

| | A server of your own with the same name | Prompts | A long answer | Asks before a tool |
|---|---|---|---|---|
| Claude Code | Corra's replaces it | `get_prompt` tool | keeps it in a file | every tool |
| Codex | Corra's replaces it | `get_prompt` tool | cuts it, so the runner saves it | tools not marked read-only |
| OpenCode | Corra's replaces it | slash commands | keeps it in a file | every tool |
| Antigravity | both stay, Corra's as `<name>-from-corra` | `get_prompt` tool | keeps it in a file | every tool |
| Grok Build | Corra's replaces it | `get_prompt` tool | keeps it in a file | every tool |

`agy` starts the servers of its own settings whatever Corra gives it, and renames a given one that has the same name. So
the runner looks in `~/.gemini/config/mcp_config.json` and the folder's `.agents/mcp_config.json` first, gives the
server the name above, and the prompt tells the agent to use it rather than the other. The step shows the plain name.
Codex asks about a tool as if the server had a question, also in Full access; the runner answers that by the thread's
mode, or shows it as an approval. Claude Code asks a server on its control protocol for tools and resources but not for
prompts.

## Permission modes

Each permission mode has an access level: what it lets the agent do without asking. From least to most:

- **Read**: asks before it edits a file or runs anything that could change one.
- **Edits**: edits files in the workspace; asks before other commands.
- **Workspace**: edits files and runs commands in a sandbox that can write only the workspace; asks to go outside it.
- **Reviewed**: a model approves or refuses what would otherwise ask.
- **Unchecked**: runs commands without asking and without a sandbox.
- **Full**: never asks. Claude Code's Bypass permissions still asks before an `rm` it can't check, or when checking a
  command takes it too long, and Codex's Full access refuses `rm -f` by itself. Their Bypass everything does neither: the
  runner says yes to whatever the agent would ask, except your own `ask` rules and hooks in Claude Code.

| Harness     | Read              | Edits        | Workspace        | Reviewed        | Unchecked       | Full                                  |
| ----------- | ----------------- | ------------ | ---------------- | --------------- | --------------- | ------------------------------------- |
| Claude Code | Manual, Plan      | Accept edits |                  | Auto            |                 | Bypass permissions, **Bypass everything** |
| Antigravity | Default, Plan     | Accept edits |                  | Auto            |                 | **Bypass permissions** |
| Codex       | Read-only, Plan   | Accept edits | Workspace access | Auto review     |                 | Full access, **Bypass everything** |
| Grok Build  | Ask first, Plan   | Accept edits |                  | Auto            |                 | **Bypass permissions** |
| OpenCode    | Ask first, Plan   | Accept edits |                  |                 | Build           | **Bypass permissions** |

Every new thread starts in the mode in bold, which never asks, also on a paired computer. Another mode picked for a
thread stays with that thread. OpenCode's Ask first and Accept edits are Corra's own: its Build agent with permission
rules the runner sets on the session, which its subagents inherit. Those rules and Plan ask before a command unless it
only reads. The runner decides that from the command itself (`opencode/permissions.rs`), since OpenCode's own patterns
can't tell `cat a` from `cat a > b`. What your OpenCode config denies stays denied, and what it allows for one command
or path stays allowed. Accept edits asks for files outside the project and in `.git`. OpenCode 1 has no Ask first or
Accept edits, and its Plan asks before every command. Any other OpenCode agent name is kept as a mode of its own.
Claude Code's Plan runs read-only tools, and when Auto is available a classifier approves its shell commands.
Antigravity's Plan is placed with Default from its description. Its Auto edits the workspace and runs commands in
`agy`'s own sandbox, and `agy` reviews what would leave it. `agy` offers Auto only to some accounts, not with an API
key, and only where its sandbox works, so the app shows it only when `agy` lists it. A thread set to Auto where it
isn't offered runs in Accept edits and says so. Codex's Read-only runs commands that only read inside its sandbox
without asking.

Grok Build's Bypass permissions is its always-approve, which asked nothing in any test, an `rm` and a git hook included.
In its Ask first, `grok` also runs commands it finds harmless without asking, a plain `touch` or `mkdir` among them.
Accept edits is Corra's own: `grok` asks, and the runner says yes to an edit that stays in the workspace and out of
`.git`, like Codex's. Plan refuses edits to anything but Markdown; the plan it proposes waits in the thread for a yes. Approving it moves the
thread to Accept edits, as in Claude Code.
`grok` doesn't say whether Auto is offered to an account; where it isn't, `grok` asks instead.

Codex has no mode of its own for taking edits and asking for the rest. In **Accept edits** it runs in the read-only
sandbox, where it asks for each edit, and the runner says yes to one that stays in the workspace and out of `.git`,
`.codex` and `.agents`.

Codex's Plan is its own plan mode (`collaborationMode` on every turn) inside the read-only sandbox. A plan it proposes
waits in the thread for a yes. **Approve and start** moves the thread to Workspace access and tells Codex to go ahead in
the same turn. **Keep planning**, or a message sent now instead of an answer, leaves it in Plan. Every other mode sends
Codex's default collaboration mode, which also ends a plan mode the session was in.

Codex keeps the approvals reviewer it was last given, so the runner sends `approvalsReviewer` on every thread start,
resume and fork and on every turn: `auto_review` in Auto review and `user` in every other mode.

## Sandboxes

| Provider | What a sleeping machine keeps | What you pay for | Size | Prices |
| --- | --- | --- | --- | --- |
| Modal | its disk | what it uses while awake | you set the most it may use | [modal.com](https://modal.com/pricing) |
| Sail | its disk and running programs | what it uses while awake | you set the most it may use | [sailresearch.com](https://www.sailresearch.com/pricing) |
| Sprites | its disk and running programs | what it uses while awake, its disk asleep | fixed | [fly.io/sprites](https://fly.io/sprites/) |
| Daytona | its disk | see their page | you pick it | [daytona.io](https://www.daytona.io/pricing) |
| E2B | its disk and running programs | see their page | set by its template | [e2b.dev](https://e2b.dev/pricing) |
| Agent37 | its disk and running programs | the whole size while awake, only the disk asleep | you pick it | [agent37.com](https://www.agent37.com/) |
| Your own server, or one Corra rents for you | its disk and running programs | the server, asleep or not | shared by all its machines | [DigitalOcean](https://www.digitalocean.com/pricing/droplets), [Hetzner](https://www.hetzner.com/cloud), [Advin Servers](https://advinservers.com) |
| Your own Linux computer | Corra never puts it to sleep | nothing | what it has | |

A project's page picks its provider and size, and can change them later. The rest of this section is how each works.

- **Modal**: supported, as a VM (full Linux: Docker, FUSE, systemd) or a lighter gVisor container, picked per project. A
  machine asks for a quarter of a core and 1 GB and grows on demand up to the project's CPU and memory limits, so it's
  billed on what it uses. Asleep, it's a snapshot of its disk, which can wake as either kind. A machine lives 24 hours
  at most, so one still awake is put to sleep before then, even mid-turn. Modal rewrites `/etc/resolv.conf` on every
  boot and can't write through a link, so before a machine sleeps the helper turns that file back into a plain one.
  Modal's API has no default image for the Go SDK the helper uses, so a machine starts from Docker's official
  `buildpack-deps:noble`, unchanged: Ubuntu 24.04 with git, curl and compilers. Modal keeps it after the first machine.
- **Sprites** (Fly.io): supported, on Sprites 2. An organization that used Sprites before December 2026 has to turn on
  Sprites 2 in its settings on fly.io first; Corra says so when it gets a sprite of the old version. Sprites 2 runs in
  Virginia only, and Fly's Free plan allows 3 sprites in all. A sprite has 8 CPUs, 8 GB of memory and 100 GB of disk, so
  Corra offers no sizes. The runner runs as a sprite service. Corra turns the sprite's own sleep off, since it would
  come 30 seconds after the last command and an outgoing WebSocket doesn't count. Asleep, a sprite is suspended with its
  memory, so programs carry on when it wakes; when Fly can't keep the memory, it starts from its disk.
- **Daytona**: supported, on its current API at `api.daytona.com`, or the address in `daytona.api_url`. Corra makes
  persistent sandboxes from Daytona's default Linux image, which has no compilers, that boot with the project's CPUs and
  memory (a Daytona core is two CPUs). Its API can't resize a sandbox or set its disk, so a new size applies to the next
  machine and there's no disk choice. It waits up to 3 minutes for a sandbox to start or stop. Asleep, a sandbox is
  stopped and keeps its disk. It's stopped 24 hours after it starts, so one still awake is put to sleep before then.
- **E2B**: supported, on `e2b.app` or the domain in `e2b.domain`, such as a self-hosted E2B. The API is at
  `api.<domain>`, and sandboxes at `sandbox.<domain>` on E2B's own domains or `49983-<id>.<domain>` on any other. A
  sandbox starts from the `base` template, or the one in `e2b.template`, with that template's CPUs and memory (base has
  2 CPUs and 512 MB), so Corra offers no sizes. The runner runs as root, started through the sandbox's process API.
  Asleep, a sandbox is paused with its memory, so programs are still running when it wakes; one whose memory can't be
  restored is rebooted from its disk. Corra asks for 24 hours with auto-pause, the most E2B allows on Pro; when the
  team's plan allows less, as Hobby's hour does, it asks for that. One still awake is put to sleep before its time runs
  out.
- **Agent37**: supported, on `api.agent37.com`. Corra makes a persistent VM, a performance VM or a lighter container
  from Agent37's own `agent37-base` template, picked per project, and starts the runner in it as root, with its home in
  `/home/node`, the disk Agent37 keeps when a template is updated. A performance VM holds its cores for it alone, for
  builds and other sustained CPU, and costs 4 times a container while awake. Agent37 takes whole sizes only (CPUs × GB):
  a container is 2×4, 4×8, 4×16 or 4×32; a VM is any of those or 2×8, 8×32 or 8×64; a performance VM is any container
  size or 8×64; the picker offers just those. Disks can be chosen from 2 GB up to each size's cap: a container's disk
  caps at 12, 20, 40 or 80 GB for 2×4, 4×8, 4×16 or 4×32 (defaults 12, 20, 40 or 40), and a VM's or performance VM's
  caps at 60 GB on 2×4 and 100 GB on the rest (default 40). A bigger disk grows at its next wake; a smaller one applies
  to its next machine. Asleep, an instance is frozen with its memory, so programs carry on when it wakes; one whose
  memory can't be restored boots from its disk and Corra starts its runner again. Only the disk is billed while it
  sleeps. Agent37 also runs the hub's Android phone (see [architecture.md](architecture.md#the-phone)).
- **Sail**: supported, on `sailbox-api.sailresearch.com`, always in its `us-east` region. A machine is a full VM
  (Docker, FUSE and systemd work, KVM doesn't) that grows on demand up to the project's CPU, memory and disk limits and
  is billed on what it uses while awake. It starts from Sail's own devbox image: Debian 12 with systemd, Docker,
  compilers and mise. Sail's plain image has no systemd, and one with it added would have to be built with Sail's SDK.
  The hub adds a `corra-runner` service, which starts the runner at every boot, so a machine that reboots or comes back
  without its memory recovers on its own. Each hub keeps its machines in a Sail app of its own, `corra-<hub>`. The
  machine's token goes in through a command's environment, not the machine's, which anyone in the Sail account can read.
  Asleep, a machine is paused with its memory and costs nothing; Sail's own automatic sleep is off, and `pause` is used
  because a machine put to `sleep` could wake on its own. A new size applies at the next wake without restarting
  programs, and a disk only grows. Usage shows what Sail's spend API says the hub's machines cost. When the account runs
  out of credit Sail pauses every machine, and Corra keeps them asleep until there is some.
- **Your servers**: supported. Corra splits a Linux server into a machine for each project with the LXC that the
  server's own package manager installs. All of them share its CPU, memory and disk, so one that works alone gets
  everything. Add one you have with a line to paste, or rent one at Advin Servers, DigitalOcean or Hetzner with your own
  key there, as in [self-hosting.md](self-hosting.md#a-server-split-into-machines). Agents can rent one by the hour too,
  for heavy work, within the limits in Settings › Machines. Docker and systemd work inside a machine; KVM doesn't.
  Asleep, a machine is frozen and its memory goes to swap where there is some, so programs carry on when it wakes; a
  server that restarts starts its machines from their disks. A rented server costs the same whether its machines sleep
  or not, until you delete it. Its machines start from Ubuntu 24.04's base system with systemd, git and curl, and no
  compilers. Advin Servers' orders sometimes fail or come hours late; Corra cancels what still comes.
  Its key has to be a team's, for a team billed by the hour. Corra keeps no copy of a machine's disk, so what isn't
  pushed is lost with the server. How it works is in [architecture.md](architecture.md#a-server-split-into-machines).
- **Paired machine**: supported. Any Linux computer running the runner, paired with a one-time code as in
  [self-hosting.md](self-hosting.md#a-machine-of-your-own). Pairing gives it a project named after it, with its folder
  at `~`, and agents use that computer's own logins by default. The hub never starts or stops it, and removing it in
  Settings revokes its token.

## Not supported

- **Gemini CLI** and **Cursor**: not built.
