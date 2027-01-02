# Self-hosting

[Quick start](quickstart.md) runs a hub with a few commands to paste. This page has the details: every setting, where the
data goes, and how the hub updates.

## Running the hub

The hub is one container: pull `ghcr.io/hrayki/corra:latest`, which points at the newest final release, or build it
from the `Dockerfile` on a machine larger than the hub needs, since that compiles the launcher. The image holds only a
small launcher. The launcher is bare bones: its job is to fetch the hub, with the Litestream that comes with it, and
update it when you press Update in Settings › Hub or the sidebar. A version that doesn't come up is rolled back on its
own, and Settings says why. The launcher itself, if changed (rare), still needs a redeploy that pulls the image again.

It needs:

- a health check on `/healthz`, allowing some time for the first start;
- an S3-compatible bucket for its data, or a volume at `/data`;
- for a deploy without downtime, the new container started and answering `/healthz` while the old one still runs, then
  SIGTERM to the old one with 45 seconds to finish.

Set:

- `CORRA_PUBLIC_URL`: its https address.
- `CORRA_ACCESS_KEY`: 16 or more characters you sign in with everywhere. Changing it signs everything out.
- `CORRA_MASTER_KEY`: from `openssl rand -base64 32`. It encrypts the keys the hub keeps and isn't in its backups. Never
  change it. If you lose it, the saved keys are gone but your threads aren't: [Security](security.md#signing-in) says how
  to start again.
- `CORRA_STORAGE_ENDPOINT`, `CORRA_STORAGE_BUCKET`, `CORRA_STORAGE_ACCESS_KEY` and `CORRA_STORAGE_SECRET_KEY`: the
  bucket that holds the hub's data (its database, event images and session files), so it needs no volume. Runners read
  and write session files in it directly through short-lived links, so your machines must be able to reach its endpoint.
  The bucket must refuse an upload whose bytes don't match the `x-amz-checksum-sha256` it's sent with, answering
  `BadDigest`, and return that checksum when asked, as Cloudflare R2 and Amazon S3 do; the hub checks this and keeps no
  images or session files in a bucket that doesn't.
  `CORRA_STORAGE_REGION` (default `auto`) and `CORRA_STORAGE_PREFIX` (default `corra`) are optional.

And if you need them:

- `CORRA_LISTEN`: the address to listen on. Default `0.0.0.0:$PORT` when `PORT` is set, otherwise `127.0.0.1:7810`.
- `CORRA_DATA`: the data folder. Default `./data`; the image uses `/data`.
  The hub makes it readable only by the user it runs as.
- `CORRA_IDLE_MINUTES`: overrides the idle sleep time in Settings › Machines (default 15 minutes, 1 to 1440). A machine
  whose threads someone has open, or that waits on an answer, stays an hour; one awake only to compact, 2 minutes. A
  command an agent left running in the background doesn't keep it awake.
- `CORRA_TRUST_IP_HEADER`: the header your proxy puts each visitor's address in, like `x-real-ip` on Railway, so wrong
  keys and pairing codes are rate limited per visitor rather than per proxy.
- `CORRA_RELEASES`: the address to fetch releases from, laid out like GitHub's (`<address>/latest/download/VERSION` and
  `<address>/download/<version>/<file>`). Default is Corra's GitHub releases.
- `CORRA_THEMES`: where themes come from, as an `https://` address or a `file://` folder. Default is
  `https://themes.corra.build`. [Themes](themes.md) has the layout.
- `CORRA_SPEECH_MODELS`: an address to fetch the [dictation](architecture.md#dictation) models from, instead of Hugging
  Face. It holds the two files under the names they have there; the hub checks them all the same.
- `CORRA_RELEASE_PUBKEY`: optional JSON public key overriding the built-in release signing key.
- `CORRA_REQUIRE_SIGNED`: set to `1` to reject unsigned releases from the start. Without it, the launcher rejects them
  once it has taken a signed one.
- `CORRA_GITHUB_CLIENT_ID`: the client ID of the GitHub OAuth App the hub signs in to GitHub with, instead of Corra's
  own. The app needs Device Flow on; Corra sends no client secret.

Open the address, sign in with the key, and in Settings add:

- Claude Code: run `claude setup-token` on any computer with Claude Code and paste the token as `claude.token` in
  Settings › Accounts, or add `anthropic.api_key`.
- `gemini.api_key`, optional: without it each machine signs in to Antigravity with Google. OpenCode uses it too.
- Codex: press Sign in beside it in Settings › Accounts and enter the code it shows at
  `auth.openai.com/codex/device`; Corra finishes on its own. Or paste a `codex.access_token`, or add `openai.api_key`
  (which OpenCode uses too).
- Grok Build: press Sign in beside it in Settings › Accounts and enter the code it shows on the page it links to; Corra
  finishes on its own. Or add `xai.api_key`, billed by use.
- A second subscription or key: open the agent in Settings › Accounts and choose Another account. Pick it in the model
  menu, where each account and agent has its own icon.
- `opencode.api_key` (OpenCode Go and Zen), optional, for OpenCode. Without any key it runs free models.
- `exa.api_key`, optional: exposes Exa search MCP tools to every agent through the hub.
- GitHub: press Sign in beside GitHub in Settings › Accounts and enter the code it shows at github.com/login/device. It
  asks for the `repo`, `workflow`, `read:org`, `gist`, `delete_repo`, `write:packages` and `admin:org` scopes, and the
  hub refreshes the sign-in on its own. Every machine gets it, for `gh` and git.
- `modal.token_id` and `modal.token_secret` for Modal machines, `sprites.token` for Sprites, `daytona.api_key` (and
  optionally `daytona.api_url`) for Daytona, `e2b.api_key` (and optionally `e2b.template` and `e2b.domain`) for E2B,
  `agent37.key` for Agent37 machines and the phone, and `sail.api_key` for Sail. `advin.token` (a team key that may view
  servers and manage scripts, purchases and billing), `digitalocean.token` (read and write) and `hetzner.token` (read
  and write) let Corra and agents rent servers there.
- The env vars your projects need, each saved once with a label and attached to the projects that use it.

An agent that lacks something can ask for it: one of these env vars or a paired computer. A card in its thread shows
what it wants and why. Allow it for the hours it asked, always for the project, or not at all. While it's allowed, a key
under the thread's message box shows what and until when, and End now takes it back early. This protects from accidents,
not from a hijacked agent, which can copy a key while it has it: allow a key only where you'd trust the agent with it,
and replace one you have doubts about. After restoring a volume's backup, end what is still allowed; with a bucket the
hub does that itself.

## A machine of your own

**Pair a computer** in Settings › Machines shows one line to paste on any Linux computer. [Your own
computer](own-computer.md) says what it does there and how to take it back. Corra Desktop pairs the computer it runs on by
itself, once per hub; a computer removed in Settings › Machines stays unpaired until you pair it again from Settings ›
Hub. You can also add one from the hub CLI with `corra-hub machine add NAME --token-file FILE` and start `corra-runner`
with `CORRA_HUB` and `CORRA_TOKEN_FILE` (or `CORRA_TOKEN`).

Paired machines use their own agent logins by default; turn on "Use the hub's agent logins" per machine in Settings ›
Machines to send them the hub's agent logins instead, and "Apply Corra's setup on this computer" to let Corra run
projects' setup scripts and install the shared skills there. Either way it clones the repos of the projects that run
there and installs the tools their own mise files name. `corra-runner pair --service` runs the runner as a user service
with a local socket, so Corra Desktop can talk to it directly when offline; started by hand, pass `--local-socket PATH`,
or `--local` for `~/.corra/local.sock`. `CORRA_PARK_MINUTES` sets how long an idle agent process with nothing running in
the background is kept (default 30), and `CORRA_AGY_BIN`, `CORRA_CLAUDE_BIN`,
`CORRA_CODEX_BIN`, `CORRA_GROK_BIN` and `CORRA_OPENCODE_BIN` where to find an agent. Settings › Machines removes a
paired machine and revokes its token.

## A server split into machines

Settings › Machines › Your servers adds a server that Corra splits into a machine for each project. It needs an x86-64
processor, 2 GB of memory, 10 GB of free disk, systemd, Linux 5.11 or newer and LXC 4 or newer. Corra installs LXC
itself with `apt` or `dnf`, as on Ubuntu 22.04, Debian 12, Fedora, AlmaLinux 9, Rocky Linux 9 and CentOS Stream 9 or
newer; elsewhere, install `lxc` and `nftables` first. A server that is itself a container, as some cheap ones are, can't
be split; pair it as one computer instead.

**Add a server** offers four places:

- **One you have** shows a line to paste on it as root. It works once, within 30 minutes.
- **Advin Servers**, **DigitalOcean** and **Hetzner** show what they have and what it costs, once you've pasted a key
  from there, and rent it for you. It connects by itself in a few minutes and costs money until you delete it in Corra.

With such a key, agents can also rent a server by the hour for long, heavy work, without asking you. Each has an end,
and is deleted then or an hour after its last thread is settled. **Servers agents rent** in the same place sets how many
can run at once, or none, and the most one may cost.

What already runs on the server keeps running. Agents can reach the internet and their own machine, not the server's own
services or each other, but all of them share its Linux kernel, so don't use a server that holds something precious. No
machine can take all the memory: each may use the server's memory less 10 percent, and at least 700 MB less. Nothing
limits a machine's disk, and Settings warns when the server's disk is nearly full.

Removing a server you added deletes its machines and everything Corra put there except the packages. If it isn't
connected, run `/usr/local/libexec/corra/corra-runner server leave` on it. Deleting a rented one deletes the server; if
the company doesn't do it at once, Corra keeps asking and shows what it said.

## Projects

A project is a name, where it runs, and what its machine needs: its repos, its rules, its env vars and a setup script.
Corra clones the repos and installs the tools their own `mise.toml` names. The setup script is bash for the rest, like
`apt-get install -y ffmpeg` or `mise use -g node@22`; it runs on every new machine and again when it changes, so it has
to be safe to run twice, and it stops at the first command that fails. Make a project from New project; its page changes
it, and an awake machine applies a change at once. Its page also takes an icon, a PNG, JPEG, WebP or SVG of up to 2 MB,
shown wherever the project is.

You rarely need to write any of that. Every agent can see its own project's settings, change and run its setup script,
and save an env var for it from a file, so a key you type into a card once is there for the next thread too. A manager,
a thread that can do everything in Corra, can change the rest as well.

Deleting a project deletes its settings and its cloud machine, with anything that wasn't pushed. Its threads stay in
Settled; move one to another project to carry on with it.
