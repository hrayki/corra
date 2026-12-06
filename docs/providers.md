# Providers

Corra runs an agent harness on a sandbox. This is what it supports, and what it doesn't.

## Harnesses

- **Claude Code**: supported. The runner drives it through its stream-json interface, which isn't documented, so a
  Claude Code update can break corra. It signs in with `claude.token` or `anthropic.api_key`.
- **Antigravity** (`agy`): supported, through `agy`'s Agent Client Protocol server. Each machine signs in with Google
  through `agy`'s own login, or uses `gemini.api_key`. Google's terms (section 6, changed November 30, 2026) allow
  running the unmodified `agy` behind another UI over ACP, but not using its OAuth tokens outside `agy` or turning it
  into a raw model proxy, so corra only talks ACP to `agy` and never reads its credentials.

The runner keeps Antigravity up to date when it installed it itself, in `~/.corra/agy/`, and Claude Code on machines the
hub made. One you installed yourself is left alone; the project page says when it's behind.

## Sandboxes

- **Modal**: supported, as a VM (full Linux: Docker, FUSE, systemd) or a lighter gVisor container, picked per project. A
  machine asks for a quarter of a core and 1 GB and grows on demand up to the project's CPU and memory limits, so it's
  billed on what it uses. Asleep, it's a snapshot of its disk, which can wake as either kind. A machine lives 24 hours
  at most, so one still awake is put to sleep before then, even mid-turn. Modal rewrites `/etc/resolv.conf` on every
  boot and can't write through a link, so before a machine sleeps the helper turns that file back into a plain one.
- **Paired machine**: supported. Any Linux computer running the runner, paired with a one-time code as in
  [self-hosting.md](self-hosting.md#a-machine-of-your-own). Threads can pick any local folder, and Claude Code uses that
  computer's own binary and login by default. The hub never starts or stops it, and removing it in Settings revokes its
  token.

## Not supported

- **Codex**: not built.
- **DigitalOcean**: supported until 89779da, which removed it as unused.
- **Agent37**: supported until 89779da, which removed it as unused.
