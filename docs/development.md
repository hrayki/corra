# Working on corra

`mise install` sets up Rust and Zig. You also need Go for the Modal helper and pnpm for the app.

    scripts/build                                       # everything, as static binaries
    scripts/release DIR                                 # a release's files, as CI publishes them
    scripts/release-desktop DIR                         # desktop archive and installer, added to DIR
    cargo run -p corra-hub -- serve                     # a hub on 127.0.0.1:7810
    cd web && pnpm dev                                  # the app on :7820, against the hub at CORRA_HUB
    cargo test --workspace                              # the tests
    rm -rf web/src/proto && cargo test -p corra-proto   # the app's types, after changing the protocol

Before pushing, run what CI runs, and format:

    cargo fmt --all && cargo clippy --workspace --all-targets && cargo test --workspace
    cd web && pnpm build && pnpm test && pnpm format
    cd desktop && ELECTRON_SKIP_BINARY_DOWNLOAD=1 pnpm build && pnpm test && pnpm format
    cd helpers/modal && go vet ./... && go test ./...

The app's tests drive Chromium through Playwright; install it once with `cd web && pnpm exec playwright install chromium`.

For a local hub:

- `CORRA_DEV_NO_AUTH` skips signing in. It only works on a loopback address.
- `CORRA_RUNNER_BIN`, `CORRA_MODAL_HELPER` and `CORRA_LITESTREAM` point at the helper binaries when they aren't beside
  the hub's.

## Trying a change

    scripts/dev-hub up            # a throwaway hub, the app in front of it, and a runner with a scripted Claude
    scripts/dev-hub seed          # sample projects in every machine state, threads in every status, six weeks of usage, a swarm
    scripts/shots '#/' settings   # screenshots of app routes at 1440 and 390 wide, light and dark
    scripts/dev-hub down          # stops what up started

`up` builds what's out of date and starts everything in a new temporary folder, with the app talking only to that hub
whatever `CORRA_HUB` says. Its Claude is `scripts/dev/fake-claude.mjs`, which answers by keyword: `quick`, `question`,
`approve`, `agent`, `wait`, `echo TEXT`, `mcp TOOL JSON` to call a corra tool like `mcp swarm_status {}`, and anything
else gets eight tool steps. `up --no-runner` leaves the runner
out.

`scripts/shots` saves into a new folder, prints it, and flags page errors and anything wider than the screen. It takes
routes like `'#/'`, `settings` or `t/ID` (`scripts/dev-hub routes` lists the seeded ones), and `--app URL` with
`--key-file FILE` for another hub. `scripts/dev-hub status` shows what runs, and `reset-machines` puts the seeded
machines back.

The page never scrolls: `#root` clips, and each pane scrolls inside its own container. Give a scrolling container
`relative`, so absolutely positioned children such as `sr-only` labels stay inside it.

The runner makes its HTTP clients in crates/corra-runner/src/tls.rs: hub_http_client for the hub,
third_party_http_builder for anything else. Clippy refuses reqwest::Client::new and its relatives anywhere else in the
runner.

## Recordings

While `~/.corra/recordings/` exists on a machine, the runner records each Claude Code process it starts there: the app's
commands, what the runner wrote and what Claude Code printed. The runner's tests replay the recordings in
`crates/corra-runner/tests/replays/`. To record them again, run `cargo test -p corra-runner record_ -- --ignored` with
`CORRA_RECORD_TOKEN_FILE` pointing at a Claude token and `HOME` at an empty folder, so your own settings stay out.
