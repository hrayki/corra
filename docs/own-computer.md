# Add your own computer

Pair a Linux computer with your hub, and Corra can run agents on it. They run as your user, with your files and, unless
you change it, your own agent logins. A small program, `corra-runner`, does the work and connects out to the hub, so you
open no ports.

## Before you start

- The released `corra-runner` runs on Linux x64 only.
- The computer must reach your hub's address and, if the hub keeps its data in a bucket, the bucket's endpoint.
- It needs `git`, and systemd to keep the runner going in the background.
- You don't need any agent installed. Corra downloads its own copy of each from its maker when a thread first needs it.
  All four take up to about 2 GB.

Agents can reach whatever your user can, including SSH keys and saved logins. To keep your own files out of reach, log
in as a separate Linux user and do every step below as that user.

## With Corra Desktop

[Corra Desktop](../README.md#install-the-desktop-app) installs the runner and pairs the computer the first time it
connects to a hub. To check, open **Settings › Hub**, where **Local runner** should say "Running · paired with this
hub". If it says "not paired with this hub", press **Pair this computer**.

## Without Desktop

1. In Corra, open **Settings › Machines** and press **Pair a computer**. It shows one line to copy, which works once,
   within 10 minutes.
2. Paste it into a terminal on the computer, as the user the agents should run as, without `sudo`:

   ```bash
   curl -fsSL https://corra.example.com/pair/ABCD2345 | sh
   ```

It downloads `corra-runner` from your hub to `~/.local/bin`, pairs the computer and runs it in the background as a
systemd user service, which also starts after a restart without anyone logging in. **Settings › Machines** then shows
the computer as **Awake**. Open the address in a browser first if you want to read the script.

To check on it, run `~/.local/bin/corra-runner service status`, or `journalctl --user -u corra-runner` for its log. On a
system without systemd the runner starts too, but only until you log out or restart.

To give the computer another name than its hostname, or to pair one that already has `corra-runner`, run
`corra-runner pair --hub https://corra.example.com --code ABCD2345 --name NAME --service` with the code from that line.

## Run something on it

Pairing makes a project named after the computer, whose folder is your home folder. Start a thread there, or pick the
computer under **Runs on** when you make another project. That project's folder is `~/projects/<name>`.

If you used agents on it before, Corra offers to bring those threads in. Each goes to the project with its repo, where it
continues on that project's machine with the code you've pushed, or to the computer's own project. **Bring in threads**
in **Settings › Machines**, under the computer's name, does the same later.

Corra never starts the computer, stops it or puts it to sleep. While it's off or offline, **Settings › Machines** says
**Not answering**, and messages to its threads wait until it's back.

## What changes on the computer

Pairing and running threads add these:

| Path | What it is |
| --- | --- |
| `~/.config/corra/token` | the computer's hub token, readable only by you |
| `~/.config/systemd/user/corra-runner.service` | the service that runs the runner |
| `~/.local/share/corra/copy.db` | a copy of the hub's threads, projects and machines, which Desktop uses offline |
| `~/.corra/` | the runner's files: attachments, thread worktrees, and the agents Corra installed |
| `~/.local/bin/codex`, `~/.local/bin/opencode` | links to Corra's copies, made only if you have no such command |
| `~/projects/<name>/` | a project's folder, with its repos cloned into it |

In use, you'll also notice:

- **Repos go through the hub.** A clone Corra makes has the hub as its `origin`, not GitHub. If the folder already holds
  a clone, Corra uses it, and a GitHub `origin` stays as it is. Either way, Corra saves a token for the hub in the
  clone's `.git/config`.
- **Each turn leaves snapshots in git.** They are refs under `refs/corra/` in the thread's repo, or in every repo
  directly inside the thread's folder. Your branches and staged changes aren't touched, and Corra doesn't delete the
  refs.
- **The hub keeps your threads.** It stores each thread's messages and the agent's session files.
- **The runner updates itself** from the hub, once nothing has used it for two minutes.
- **Corra runs its own copies of the agents.** It keeps them up to date by itself. If you had an agent before, Corra uses
  yours until its own copy has arrived, within the hour. It never changes yours, and both share the same sign-in,
  settings and sessions.
- **You sign in to Claude Code from Corra** if it isn't signed in here: the thread shows a link and takes the code. That's
  Claude Code's own sign-in, and its login stays on this computer.

Your agents' own settings files stay as they are. The hub's shared rules and agent settings, and a project's rules and
env vars, still reach every thread Corra runs here.

## Choose what the hub may do here

Both settings are off when you pair. Find them in **Settings › Machines**, under the computer's name.

**Use the hub's agent logins** gives threads here the logins and API keys saved in the hub. While it's off, agents use
the logins on the computer.

**Apply Corra's setup on this computer** lets Corra:

- install each project's tools with `mise`, which you must have installed;
- install its system packages with `apt-get`, which needs root or `sudo` without a password;
- run its setup script as your user;
- put the hub's shared skills in `~/.corra/agents/`, with links in `~/.agents/skills` and `~/.gemini/skills`.

While it's off, Corra still clones a project's repos. If you have `mise`, it also trusts each repo's own mise config,
such as `mise.toml`, and installs the tools it names.

Turning it off removes the shared skills. Tools, packages and anything a setup script did stay.

## Pair again, or with another hub

Pairing the same computer again keeps its threads, projects and settings, and replaces its token. The service connects
to one hub at a time, so pairing with another hub moves the computer there.

## Remove it

1. Push or copy any work you want from `~/.corra/worktrees/`.
2. In **Settings › Machines**, open the computer and press **Remove from Corra**. This stops its agents and revokes
   its token. Its threads keep their history but take no new messages, and its projects need another place to run.
3. If you use Desktop on this computer, stop here, because Desktop needs the runner. Otherwise stop the runner, which
   would keep trying to connect:

   ```bash
   ~/.local/bin/corra-runner unpair
   ```

4. Delete the runner and its files. Projects in `~/projects` stay.

   ```bash
   rm -r ~/.local/bin/corra-runner ~/.config/corra ~/.corra ~/.local/share/corra
   ```

   If `~/.local/bin/codex` or `~/.local/bin/opencode` links into `~/.corra/`, delete the link too.

A clone Corra made can no longer fetch or push through the hub. Point it at GitHub:

```bash
git remote set-url origin https://github.com/OWNER/REPO.git
```

If you pair the computer again after removing it, it comes back as a new one, without its old threads.
