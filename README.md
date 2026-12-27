# <img src="web/public/favicon.svg" width="40" align="top" alt=""> Corra

![Corra with a thread open: an agent is adding tides to a harbour map](docs/corra.webp)

Corra is a home for coding agents. It runs Claude Code, Codex, OpenCode and Antigravity on machines in the cloud or your
own, and they carry on when you close the laptop.

*Corra* is the Irish word for herons. See it at [corra.build](https://corra.build).

## What it does

- **Keeps every thread in one place.** You host a hub that stays on. The desktop app, your phone and any browser show
  the same threads, and a notification tells you when an agent needs you.
- **Gives every project a machine.** The machine has the project's repos, tools and setup. It wakes when you send a
  message and sleeps when the work is done, with its disk as you left it. Machines run on Modal, Sail, Sprites, Daytona,
  E2B or Agent37, on your own server split between projects, or on any Linux computer you pair.
- **Runs the agents you already use.** Sign in with the plans you have, or add API keys. Each thread has its own agent,
  model and permission mode, and an agent can start threads of its own.
- **Asks before it touches main.** Agents reach GitHub through the hub, and only the repos you give the project. Pushing
  to the default branch or a tag, and merging, wait for your approval. You can turn that off for a project.
- **Works without a connection.** When the hub is out of reach, the desktop app keeps running agents on your own
  computer and syncs once the hub is back.
- **Takes dictation.** Tap the microphone and talk. Your own hub turns it into text, spells your project's names right,
  and doesn't keep the sound.
- **Wears themes.** A theme can change anything you see, down to moving scenes.

## Install the desktop app

On Linux x64:

```bash
curl -fsSL https://github.com/hrayki/corra/releases/latest/download/install-desktop.sh | bash
```

It checks its downloads and updates from the **Update** button. It needs no `sudo`, except on Ubuntu 23.10 and newer,
which asks for your password once to let the app open. You can use it without a hub, with the agents and logins already
on your computer.

On macOS and Windows, open your hub in the browser. Agents need Linux, so they run on cloud machines or a Linux computer
you pair.

## Run a hub

The hub is one container. The [quick start](docs/quickstart.md) takes about ten minutes: a few commands to paste on a
small Linux server, then one line on the computer your agents will work on. Open its address in any browser to use it,
and add it to your phone's home screen to get it as an app.

## Docs

- [Quick start](docs/quickstart.md): from nothing to a first answer.
- [Your own computer](docs/own-computer.md): what changes on a computer you pair.
- [Security and privacy](docs/security.md): what connects where, and where your keys go.
- [Self-hosting](docs/self-hosting.md): every setting of the hub, storage and projects.
- [Providers](docs/providers.md): the agents and sandboxes Corra supports.
- [Themes](docs/themes.md): make a theme.
- [Architecture](docs/architecture.md): how Corra fits together and what it protects.
- [Development](docs/development.md): work on Corra.

Issues and pull requests are welcome. Report a security problem from the repo's **Security** tab.

MIT licensed.