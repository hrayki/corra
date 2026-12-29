FROM ubuntu:24.04
ENV DEBIAN_FRONTEND=noninteractive LANG=C.UTF-8 IS_SANDBOX=1 DISABLE_AUTOUPDATER=1 PATH=/root/.local/bin:/root/.local/share/mise/shims:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates curl git git-lfs build-essential pkg-config libssl-dev unzip xz-utils zip jq ripgrep fd-find less procps psmisc python3 python3-venv openssh-client && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL -o /usr/local/bin/mise https://github.com/jdx/mise/releases/download/v2026.12.21/mise-v2026.12.21-linux-x64 && echo '43f7f3f2176f0cbf5ff69345604c86d55d6dacf062a73c5a4805b952afe406c0  /usr/local/bin/mise' | sha256sum -c - && chmod 755 /usr/local/bin/mise
RUN curl -fsSL --create-dirs -o /etc/apt/keyrings/nodesource.asc https://deb.nodesource.com/gpgkey/nodesource-repo.gpg.key && echo 'b42e0321dabdc24e892115da705cf061167eac12a317f23d329862d0aa0a271d  /etc/apt/keyrings/nodesource.asc' | sha256sum -c - && echo 'deb [arch=amd64 signed-by=/etc/apt/keyrings/nodesource.asc] https://deb.nodesource.com/node_26.x nodistro main' > /etc/apt/sources.list.d/nodesource.list && apt-get update && apt-get install -y --no-install-recommends nodejs && rm -rf /var/lib/apt/lists/*
RUN curl -fsSL https://claude.ai/install.sh | bash && /root/.local/bin/claude --version
RUN git config --system user.name "corra agent" && git config --system user.email "agent@corra.invalid" && git config --system init.defaultBranch main
RUN mkdir -p /root/projects
WORKDIR /root
