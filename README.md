# Corra

<img src="web/public/favicon.svg" width="56" alt="">

A personalized ADE. I don't recommend you use it; it's only public in case someone has the same workflow as mine. You
can open issues or PRs, but I don't promise anything. Report a security issue from the repo's Security tab.

Corra is a simple idea: an always-on hub in the cloud that creates and manages cloud sandboxes to run agents with the
repos and tools they need.

You use the hub from its PWA or the browser. Pick repos from your GitHub, and the hub starts a sandbox, clones the
repos, sets them up, starts the agent harness and then wraps around it. Corra isn't a harness itself. Sandboxes sleep
when they're idle and wake with the next message, their whole disk as it was.

The hub holds a GitHub key and gives agents an MCP server with access scoped to the repos they need. Pushing to the
default branch or a tag, and merging, wait for your approval unless you allow them for the project.

Corra drives harnesses through interfaces that aren't all documented, so an update to one can break it. It was built by
AI with close to no supervision, and so were most of these docs.

## Docs

- [Self-hosting](docs/self-hosting.md): running the hub, its settings, machines of your own and the setup repo.
- [Providers](docs/providers.md): the harnesses and sandboxes corra supports, and the ones it doesn't.
- [Architecture](docs/architecture.md): how it fits together and what it protects.
- [Development](docs/development.md): working on corra.

MIT licensed.
