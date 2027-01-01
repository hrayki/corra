# Quick start

You'll run a hub on a small Linux server, add a computer for agents to work on, and get a first answer. It takes about
ten minutes and needs no accounts to begin with.

- The **hub** keeps your threads and shows them in any browser. It stays on.
- A **machine** is where agents run: a cloud machine the hub makes for you, or a Linux computer you pair with it.
- A **project** is a name, its repos and the machine it runs on. A **thread** is one conversation with one agent.

## What you need

- A Linux server that stays on, with an Intel or AMD processor and [Docker](https://docs.docker.com/engine/install/). ARM
  servers don't work yet. 1 CPU and 1 GB of memory is enough for one person, since agents run elsewhere.
- A domain name that points at the server, like `corra.example.com`, and ports 80 and 443 open. No domain? Use the
  server's IP address with dashes, like `203-0-113-7.sslip.io`.

macOS and Windows open the hub in a browser, and can't run agents themselves: agents need Linux, in the cloud or on a
computer you pair. On Linux you can also skip the hub and [install only the desktop
app](../README.md#install-the-desktop-app).

## 1. Start the hub

On the server, with your own domain in the first line. Run this as root, or as a user who can use Docker:

```bash
domain=corra.example.com
mkdir -p ~/corra && cd ~/corra
[ -s .env ] || cat > .env <<EOF
CORRA_ACCESS_KEY=$(openssl rand -hex 16)
CORRA_MASTER_KEY=$(openssl rand -base64 32)
CORRA_TRUST_IP_HEADER=x-real-ip
EOF
sed -i '/^CORRA_DOMAIN=/d; /^CORRA_PUBLIC_URL=/d' .env
cat >> .env <<EOF
CORRA_DOMAIN=$domain
CORRA_PUBLIC_URL=https://$domain
EOF
chmod 600 .env
cat > compose.yml <<'EOF'
services:
  corra:
    image: ghcr.io/hrayki/corra:latest
    restart: unless-stopped
    stop_grace_period: 60s
    env_file: .env
    volumes:
      - corra:/data
  caddy:
    image: caddy:2
    restart: unless-stopped
    command:
      - caddy
      - reverse-proxy
      - --from=${CORRA_DOMAIN}
      - --to=corra:8080
      - "--header-up=X-Real-IP: {remote_host}"
    ports:
      - 80:80
      - 443:443
    volumes:
      - caddy:/data
volumes:
  corra:
  caddy:
EOF
docker compose up -d
grep ACCESS_KEY .env
```

The last line prints the access key you sign in with. Copy `.env` somewhere safe: without the master key, the keys you
save in Corra can't be read again.

Open `https://corra.example.com` and sign in. If the page isn't there after a minute, `docker compose logs` says why.
The usual reason is a domain that doesn't point at the server yet. Wrong domain? Fix the first line and paste the block
again. Your keys stay the same.

If something else on the server already handles HTTPS, leave out the `caddy` part, give `corra` a port like
`127.0.0.1:8080:8080`, and send your domain there. WebSockets have to pass through.

## 2. Add somewhere to run agents

Pick one. You can add the other later.

- **A Linux computer you have.** Press **Pair a computer** and paste the line it shows into a terminal there. The server
  itself works too, but agents can then reach the hub's data, so use it only to try things.
  [Your own computer](own-computer.md) says what changes on it.
- **Cloud machines.** Under **Settings › Accounts**, add a key from a provider. Corra makes a machine for each project,
  puts it to sleep when it's idle and wakes it with your next message. [Providers](providers.md#sandboxes) compares
  them.

## 3. Send a first message

Press **New thread**, type something, and send it. With no login saved, Corra picks OpenCode, which has free models.

To use the plans you pay for, sign in to them under **Settings › Accounts**. For Claude Code, run `claude setup-token`
on any computer that has it and paste the token. For Codex and Grok Build, press **Sign in**. For Antigravity,
sign in from its first thread or paste a Gemini API key. A paired computer uses the logins it already has.

To work on a repo, press **Sign in** beside GitHub under **Settings › Accounts**, then **New project**.

## What it costs

Corra is free. You pay others for the server, the agents' plans or API use, and cloud machines, which bill you directly.
Cloud machines cost little while they sleep, but disks and running time differ by provider, and Corra sets no spending
limit: set one with the provider. **Usage** in the sidebar shows what your threads used, with an estimate of what it
would cost at API prices.

## Next

- On a phone, open the hub's address and add it to the home screen. It opens as an app and can notify you.
- [Self-hosting](self-hosting.md) has every setting, keeping the data in a bucket, and updates.
- [Security and privacy](security.md) says what connects where, where keys go and what Corra doesn't protect you from.
