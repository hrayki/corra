# Security and privacy

- Whoever has the access key, or controls the hub's server, has everything.
- An agent can send whatever is on its machine anywhere. Put there only what you can afford to leak.
- Only saved keys are encrypted. Your conversations are not.

The **hub** is the server you host, which keeps your threads and keys. Agents run on a **machine**: one a cloud provider
makes, or a **paired computer**, your own Linux computer. The **runner** is Corra's program on each machine. A
**manager** is a thread that may do everything in Corra.

## What connects where

Apps and runners connect to your hub. By default, Corra also connects to:

| From | To | For | To avoid it |
| --- | --- | --- | --- |
| Hub | `github.com` | its program, hourly update checks | point `CORRA_RELEASES` at a mirror |
| Hub | `models.dev` | daily model prices | no setting; if blocked, built-in prices are used |
| Hub | `themes.corra.build` | themes, when an app opens or you pick one | set `CORRA_THEMES` to a `file://` folder |
| Hub | `huggingface.co` | the speech model, when someone first dictates or picks another | point `CORRA_SPEECH_MODELS` at a copy |
| Desktop | `github.com` | the runner, update checks at launch and every 3 hours | `CORRA_RELEASES` |
| Runner | `downloads.claude.ai`, `registry.npmjs.org`, `x.ai`, Antigravity's update server | agents, and hourly checks for newer ones | no setting |

These happen only when you use the feature:

- The hub calls GitHub, OpenAI, xAI, OpenCode, Exa or a cloud provider once you add its login or key.
- The hub calls an MCP server you or a manager add, and the service that signs you in there. Machines never do.
- The hub and runners reach your storage bucket.
- Notifications go through your browser's push service, which sees the hub's address but not the text.
- A server you add downloads Ubuntu's base system from `cdimage.ubuntu.com` and packages from its own mirrors.
- Machines download a project's tools and packages, a cloud machine that needs mise gets it from `registry.npmjs.org`, and
  one without git or curl gets them from its Linux distribution. The Android phone gets scrcpy from GitHub.

Agents connect to their model providers and anywhere else they choose.

## Telemetry

Corra collects no usage data or crash reports. In your threads it also turns off telemetry in Claude Code, Codex, Grok
Build and Antigravity, unless you turn it on in **Settings › Agents**. Antigravity's own usage check has no such switch,
and neither has OpenCode.

## Keys and logins

"Encrypted" means XChaCha20-Poly1305 with the master key, in the hub's database.

| Key | Stored | On a machine in the clear | Change or take back |
| --- | --- | --- | --- |
| Access key (make it random) | hub's environment, or `access-key` in its data folder; SHA-256 in the database | no | new `CORRA_ACCESS_KEY`, restart |
| Master key | hub's environment, or `master.key` in its data folder | no | can't be changed |
| Bucket keys | hub's environment | no, only 15-minute links | at the provider, then restart |
| Device sign-ins | hashed on the hub; cookie or unencrypted app storage on the device | on a computer with Desktop | **Settings › Hub** |
| Agent logins | encrypted | cloud machines; paired computers if you allow it | **Settings › Accounts** |
| ChatGPT and Grok sign-ins | encrypted | same, but never the refresh token | **Settings › Accounts** |
| GitHub sign-in | encrypted | every machine, in `~/.corra/gh`, without the refresh token | **Settings › Accounts** |
| Cloud and Exa keys | encrypted | no, except Sail's while it builds an image | **Settings › Accounts** |
| Env vars | encrypted | wherever their project runs | **Settings › Accounts** |
| MCP servers' tokens, sign-ins and client secrets, and what follows the `?` in their address | encrypted | no | **Settings › Accounts** |
| Server token | hashed | `/etc/corra-server`, on the server and not in its machines | **Settings › Machines** |
| Machine token | hashed, and encrypted for cloud machines | its own machine | **Settings › Machines** |
| Secret an agent asks for | never on the hub's disk | `~/.corra/secrets`, for about a day | at its issuer |

Removing a key or sign-in from Corra doesn't cancel it. Revoke it at its issuer too. An MCP server's sign-in is the
exception: signing out or removing the server cancels it there when the service offers that.

## What is encrypted at rest

Only the keys marked above. Transcripts, the rest of the database, images and session files (what an agent needs to
resume a thread) are plain in a volume or a bucket, unless your provider encrypts them. Copies on machines and in
browsers are plain too.

A bucket gets a live copy of the database, without the master key. With a volume, Corra makes no backups, and the master
key sits beside the data unless you set `CORRA_MASTER_KEY`.

## Signing in

A hub has one user. Sign in with the access key, or add a device with a code that works once, within 10 minutes. A
sign-in lasts a year. Signing a device out disconnects it at once.

Two pages for MCP servers work without a sign-in, since another browser may open them. `/mcp/client.json` tells a
service that the one asking is Corra. `/mcp/signed-in` ends a sign-in you started in the app: it takes the one-time state
from that start, once and for 10 minutes, and gives anyone else nothing.

Ten wrong tries block an address for the rest of that minute. Behind a proxy everyone shares one address, so a stranger
can block you too, unless you set `CORRA_TRUST_IP_HEADER`.

- **Lost access key:** set a new one and restart. Every device is signed out.
- **Lost master key:** the hub won't start and the saved keys are gone, but your threads aren't. Delete every row of the
  `secrets` table in `corra.db` with SQLite (from a bucket, restore it with Litestream first), start with a new key and
  add your keys again.

## GitHub

You can't pick fewer scopes, and `repo` covers every repo your account can reach.

| Scope | For |
| --- | --- |
| `repo` | cloning, pushing, pull requests, issues, Actions, new repos |
| `workflow` | pushing changes to workflow files |
| `read:org`, `gist`, `delete_repo`, `write:packages`, `admin:org` | the rest of what `gh` can do, like gists, packages, and deleting repos |

Every machine gets this sign-in, paired computers too. So every agent can use all of it in every repo your account
reaches, without asking: push to any branch, merge, and delete a repo. Say in **Settings › Agents** or in a project's
rules what an agent should ask about first. Those are instructions, not a lock. Protect what must not change on GitHub,
with branch rules there. If you sign in with an account of its own for Corra, agents reach only what that account does.

Signing out takes the sign-in off every connected machine at once, and off the others when they connect. To cancel it
for good, also remove Corra under **Settings › Applications** on GitHub.

## What an agent can reach

- **Cloud machine:** everything on it, the internet, your GitHub account, and everything said in every thread but the
  managers'.
- **Its own project:** start, message and stop its threads, run temporary machines for it, change its setup script, and
  save, change or delete env vars that no other project uses. So a hijacked agent can leave something behind for the
  project's next threads and machines. A changed script waits for you on your own computers.
- **Other projects:** it can read their threads, and nothing more: no starting or messaging threads there, no files, no
  env vars. It isn't a wall, since every agent has your GitHub account and can push to any project's repos.
- **MCP servers:** the ones you gave its project or its thread, with your account there, minus the tools you switched
  off. It never sees a key. What a server says reaches the agent, so a hostile server can try to steer it.
- **Managers:** it sees their names and can message them. It can't read, search, follow, stop or change one, or reach
  its machine.
- **Your servers:** the same as a cloud machine. Each project has a container of its own, closed off from the server and
  the other projects' machines, but they share one Linux kernel, so a hole in it could let an agent out. Use a server
  that holds nothing you couldn't lose.
- **Paired computer:** everything your user can, including SSH keys and Desktop's sign-in, which opens the whole hub.
  Any agent that runs there can also read what the others there keep on the disk, a manager's conversation too.
- **Manager:** every project, machine and thread, files on any machine, and your own computers. It can't read a saved
  env var directly, but it can attach one to a project and read it there. It can add MCP servers and give any of yours to
  any project, itself too, but can't read their keys or sign in.

Only you make a manager, in the app. No agent can, and threads a manager starts are normal ones. Three things to know:

- Any agent can message a manager. Each message names the thread it came from, but nothing stops a manager from doing
  what a hijacked agent asks. Say in its rules what it should ask you about first.
- No other thread runs on a manager's cloud machine, where it could read the manager's conversation from the disk. On
  your own computer that isn't so: run a manager there only if you trust every agent there.
- A thread you make a manager leaves what was said before on its old machine, where the project's other threads can read
  it. One you turn back becomes readable by every thread, with all it said as a manager.

Permission modes decide what an agent asks first. New threads start in their agent's mode that never asks, also on a
paired computer, so pick a stricter one before the first message of a thread that should ask. Corra doesn't protect
against prompt injection, a hostile repo, your cloud provider or a compromised hub.

## What is kept

| What | How long |
| --- | --- |
| Threads | until you delete them; the trash empties after 30 days, or as set in **Settings › Threads** |
| Images and session files | 2 days after nothing uses them; a machine's own copy of an image, 30 days |
| Deleted rows in a bucket's database history | about 2 days |
| What you dictate | the sound isn't kept, and never leaves your hub; the text is part of your message |
| Token counts and costs | forever, even for deleted threads |
| Agents' own files | until the machine is deleted; on a paired computer, until you delete them |

To delete everything, delete the machines, then the volume or bucket, and revoke the keys.

## Releases

GitHub Actions signs each release's `SHA256SUMS` with ML-DSA-87 and P-384 keys held by Corra's GitHub repository, and a
maintainer publishes it. Control of that repository is enough to ship a release.

- **Hub:** checks checksums, but accepts unsigned releases until it has seen a signed one. Set
  `CORRA_REQUIRE_SIGNED=1` to refuse them from the start.
- **Desktop:** updates must be signed. The install script checks only checksums.
- **Runner:** the first download from your hub isn't checked. Updates are, as the hub's are.

To check a release by hand, with Rust installed:

```bash
git clone https://github.com/hrayki/corra && cd corra
curl -fsSLO https://github.com/hrayki/corra/releases/latest/download/SHA256SUMS
curl -fsSLO https://github.com/hrayki/corra/releases/latest/download/SHA256SUMS.sig
cargo run --locked -p corra-sign -- verify SHA256SUMS
```

It prints `ok`. Then compare those sums with `sha256sum ~/.local/bin/corra-runner`, or with the hub's files in
`/data/launcher/releases/<version>/`.

You can pin the image as `ghcr.io/hrayki/corra@sha256:<digest>`. It isn't signed, and holds only a launcher that
installs the newest hub at first start. The hub then changes only when you press **Update**.

## Themes

A theme can restyle or hide anything except requests, sign-in and setup. Its CSS loads nothing from other sites, and its
scene script runs in a sandbox without network access or your text.

Corra's maintainers publish the default shelf. `scripts/theme` checks that text is readable and requests stay visible.
The shelf's list isn't signed, and nothing records a review.

## Pages from MCP servers

A tool of an MCP server can show a page in the chat. The page runs in a frame of its own without an origin, so it can't
read Corra, its storage or your sign-in. It reaches the sites its server named and no others, never the address you use
Corra at. Through Corra it can call that server's tools for pages, for the thread it's in, without asking you: switch a
tool off in **Settings › Accounts** to stop that. It can't once that server was changed, removed or replaced. It opens a
link, writes into your message box or uses the camera, microphone, place or clipboard only after you say yes. What you
type into a page goes to its server.

## Report a problem

Report a vulnerability privately from the repo's
[Security tab](https://github.com/hrayki/corra/security/advisories/new). Open an issue for anything else.
