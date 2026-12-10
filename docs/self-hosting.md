# Self-hosting

## Running the hub

The hub is one container, built from the `Dockerfile`. The image holds a small launcher and Litestream. The launcher is
bare bones: its job is to fetch the hub and update it when you press Update in Settings › Hub or the sidebar. A
version that doesn't come up is rolled back on its own, and Settings says why. The launcher itself, if changed (rare),
still needs a redeploy.

It needs:

- a health check on `/healthz`, allowing some time for the first start;
- an S3-compatible bucket for its data, or a volume at `/data`;
- for a deploy without downtime, the new container started and answering `/healthz` while the old one still runs, then
  SIGTERM to the old one with 30 seconds to finish.

Set:

- `CORRA_PUBLIC_URL`: its https address.
- `CORRA_ACCESS_KEY`: 16 or more characters you sign in with everywhere. Changing it signs everything out.
- `CORRA_MASTER_KEY`: from `openssl rand -base64 32`. It encrypts the keys the hub keeps and isn't in its backups. Never
  change it.
- `CORRA_STORAGE_ENDPOINT`, `CORRA_STORAGE_BUCKET`, `CORRA_STORAGE_ACCESS_KEY` and `CORRA_STORAGE_SECRET_KEY`: the
  bucket that holds the hub's data, so it needs no volume. `CORRA_STORAGE_REGION` (default `auto`) and
  `CORRA_STORAGE_PREFIX` (default `corra`) are optional.

And if you need them:

- `CORRA_LISTEN`: the address to listen on. Default `0.0.0.0:$PORT` when `PORT` is set, otherwise `127.0.0.1:7810`.
- `CORRA_DATA`: the data folder. Default `./data`; the image uses `/data`.
- `CORRA_IDLE_MINUTES`: how long an idle machine stays awake. Default 15.
- `CORRA_TRUST_IP_HEADER`: the header your proxy puts each visitor's address in, like `x-real-ip` on Railway, so wrong
  keys and pairing codes are rate limited per visitor rather than per proxy.
- `CORRA_RELEASES`: where to look for releases. Default is corra's GitHub releases; a folder made by `scripts/release all`
  works too.
- `CORRA_RELEASE_PUBKEY`: optional JSON public key overriding the built-in release signing key.
- `CORRA_REQUIRE_SIGNED`: set to `1` to reject unsigned releases even during migration.
- `CORRA_GITHUB_CLIENT_ID`: the client ID of the GitHub OAuth App that Sign in with GitHub uses, instead of corra's
  own. The app needs Device Flow on; corra sends no client secret. Set it empty to hide Sign in with GitHub and use only
  a token.

Open the address, sign in with the key, and in Settings add:

- `claude.token` (from `claude setup-token`), or `anthropic.api_key`.
- `gemini.api_key`, optional: without it each machine signs in to Antigravity with Google. OpenCode uses it too.
- `openai.api_key` or `codex.access_token` for Codex, optional: without either each machine signs in with
  `codex login --device-auth`. OpenCode uses `openai.api_key` too.
- `opencode.api_key` (OpenCode Zen) and `openrouter.api_key`, optional, for OpenCode. Without any key it runs free
  models.
- `exa.api_key`, optional: exposes Exa search MCP tools to every agent through the hub.
- GitHub: press Sign in with GitHub and enter the code it shows at github.com/login/device. It asks for the `repo` and
  `workflow` scopes, and the hub refreshes the sign-in on its own. Or add `github.token` instead: fine-grained, for your
  repos, with Contents, Pull requests and Issues read and write, Actions and Checks read. While you're signed in, the
  sign-in is used instead of the token.
- `modal.token_id` and `modal.token_secret` for Modal machines, `sprites.token` for Sprites, `daytona.api_key` (and
  optionally `daytona.api_url`) for Daytona, and `e2b.api_key` (and optionally `e2b.template` and `e2b.domain`) for E2B.
- The env vars your projects need, each saved once with a label and attached to the projects that use it.
- Your setup repo (see below).

## A machine of your own

Any Linux computer can be paired from Settings › Machines with a one-time pairing code: run
`corra-runner pair --hub URL --code CODE` (or pair directly from Corra Desktop). You can also add one from the hub CLI
with `corra-hub machine add NAME --token-file FILE` and start `corra-runner` with `CORRA_HUB` and `CORRA_TOKEN_FILE`
(or `CORRA_TOKEN`).

Paired machines use their own agent installs and logins by default; turn on "Use the hub's agent keys" per machine in
Settings › Machines to send them the hub's keys instead. Pass `--local-socket` (default `~/.corra/local.sock`) so Corra
Desktop can talk to the runner directly when offline. `CORRA_PARK_MINUTES` sets how long an idle Claude Code process
with nothing running in the background is kept (default 30), and `CORRA_CLAUDE_BIN` where to find it. Runner TLS rejects
P-256 CA chains, so custom certificates need an RSA, P-384 or Ed25519 CA. Settings › Machines removes a paired machine
and revokes its token.

## The setup repo

Any repo on your GitHub with a `corra/` folder. Machines get only that folder, and of its setups only their own
projects':

```
corra/
  shared/                  every machine
    AGENTS.md              Claude Code's rules
    skills/<name>/         its skills
    claude-settings.json   merged into its settings
    mcp.json               more MCP servers (optional)
    setup                  a script that runs first (optional)
  setups/<name>/           one kind of project
    setup                  what you'd otherwise do by hand on its machine
    repos                  its repos, one owner/name a line
    env                    the env vars it needs, one name a line
    AGENTS.md              rules its repos can't hold, like private ones for a public repo (optional)
```

A setup runs on a project's first machine and again after it changes, so it has to be safe to run twice. It gets
`CORRA_PROJECT` and `CORRA_PROJECT_DIR`. A new project runs no setup unless you pick one.
