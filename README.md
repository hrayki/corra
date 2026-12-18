# Corra

<img src="web/public/favicon.svg" width="56" alt="">

A personalized ADE. I don't recommend you use it; it's only public in case someone has the same workflow as mine. You
can open issues or PRs, but I don't promise anything. Report a security issue from the repo's Security tab.

Corra is an always-on hub in the cloud that runs agents on cloud sandboxes and on your own computer with the repos and
tools they need.

You use it from the desktop app, the PWA or the browser. Pick repos from your GitHub, and the hub starts a sandbox,
clones the repos, sets them up, starts the agent harness and wraps around it. Corra isn't a harness itself. Cloud
sandboxes sleep when idle and wake with the next message, their whole disk as it was.

The hub holds a GitHub key and gives agents an MCP server with access scoped to the repos they need. Pushing to the
default branch or a tag, and merging, wait for your approval unless you allow them for the project.

## Desktop app

Install Corra Desktop and `corra-runner` on Linux x64 without `sudo`:

```bash
curl -fsSL https://github.com/hrayki/corra/releases/latest/download/install-desktop.sh | bash
```

It installs into `~/.local/share/corra/desktop` with launchers in `~/.local/bin`, verifies downloads against
`SHA256SUMS`, and updates itself from the Update button. At launch it starts `corra-runner`, first installing its own
release's runner if the computer has none, has one too old for it, or has an unpaired one from another release; the hub
keeps a paired runner up to date. It pairs the computer with its hub on its own, once per hub. If you remove the
computer in Settings › Machines, pair it again from Settings › Hub. When the hub is unreachable, local threads on
your computer keep running through `corra-runner` and sync back when the hub returns.

Corra drives harnesses through interfaces that aren't all documented, so an update to one can break it. It was built by
AI with close to no supervision, and so were most of these docs.

## Docs

- [Self-hosting](docs/self-hosting.md): running the hub, its settings, machines of your own and projects.
- [Providers](docs/providers.md): the harnesses and sandboxes Corra supports, and the ones it doesn't.
- [Architecture](docs/architecture.md): how it fits together and what it protects.
- [Development](docs/development.md): working on Corra.
- [Themes](docs/themes.md): how a theme plugs into the app, and how to add one.

MIT licensed.
