# Pod 🐋 — Leave your desk. Keep your agents working.

[![Host release](https://img.shields.io/github/actions/workflow/status/Maxteabag/pod/host-release.yml?branch=main&style=flat-square&label=host%20release)](https://github.com/Maxteabag/pod/actions/workflows/host-release.yml)
[![Release](https://img.shields.io/github/v/release/Maxteabag/pod?include_prereleases&style=flat-square&label=release)](https://github.com/Maxteabag/pod/releases)
[![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20macOS%20%7C%20iOS-2f6feb?style=flat-square)](#install-in-three-steps)
[![App Store](https://img.shields.io/badge/App%20Store-Pod%20--%20AI%20Agents-0d96f6?style=flat-square&logo=apple)](https://apps.apple.com/app/id6777478543)
[![License](https://img.shields.io/badge/license-PolyForm%20Shield%201.0.0-informational?style=flat-square)](LICENSE.md)

Pod is a self-hosted workspace for AI coding agents. Start a fix on Desktop, ask a second agent to review it, then pick up the same conversations by voice or text on your iPhone.

With **Personal Pod**, run Claude Code, Codex, Gemini via Antigravity, Grok and OpenCode in your own project directories. With **[Pod Organizations](#pod-organizations)**, give each teammate an isolated workspace and manage sign-in, models and budgets together.

Self-host today; managed hosting is coming.

[![Pod Desktop showing Mike’s checkout fix alongside Nova’s review of a late price response](docs/readme-media/desktop.png)](docs/readme-media/desktop.gif)

**See the fix and the review** · [Desktop GIF, 8 seconds](docs/readme-media/desktop.gif) · [Desktop MP4](docs/readme-media/desktop.mp4?raw=true) · [iPhone screenshot](docs/readme-media/ios.png) · [iPhone GIF](docs/readme-media/ios.gif) · [iPhone MP4](docs/readme-media/ios.mp4?raw=true)

The desktop recording uses scripted conversations in the native app. The iPhone recording uses the app’s built-in demo. Both use sample data.

## Install in three steps

Pick the Mac or Linux machine where your projects live. This is your **Host**. It keeps the files, runs the agent CLIs and saves the conversations when you disconnect. The three steps take about five minutes, plus download time.

### 1. Install the Host (about 1 minute)

The Host runs on x86-64 and Arm64. You need Bash, curl and Python 3. Linux also needs a systemd user session and glibc 2.34 or newer. On macOS, Pod runs as a launchd user agent.

Run this as your regular user, not root. The [installer](server-rs/tools/install-from-release) checks the [release](https://github.com/Maxteabag/pod/releases/tag/host-builds) checksums and starts the Host without sudo.

```bash
curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash
export PATH="$HOME/.local/bin:$PATH"   # add this line to your shell profile too
pod-admin doctor
```

Look for `OK    Host`. `doctor` says `Not ready` until step 2 is done, and its `Next:` line is always the one thing to do next. On a Linux server, also run `loginctl enable-linger "$USER"` (or ask an administrator to run `sudo loginctl enable-linger <you>`). Without it, systemd stops the Host and every running agent when you log out. `pod-admin doctor` warns while linger is off, and `pod-admin doctor --fix` turns it on where your system allows it.

If the Host is unavailable, check that port 7690 is free. See [installation details, updates and recovery](docs/personal-host.md).

### 2. Install and sign in to one agent CLI (about 2 minutes)

Pod runs the agent CLIs you already use, with their own accounts. Install **one** of these as the same user that runs the Host. The Host finds a CLI installed after it, in `~/.local/bin`, `~/.npm-global/bin`, `~/.opencode/bin` and the other usual places. You do not need to reinstall the Host.

**Claude Code** (Claude subscription or API key):

```bash
curl -fsSL https://claude.ai/install.sh | bash
claude auth login
```

**Codex** (ChatGPT account or API key). It needs Node.js 16 or newer. On Ubuntu or Debian, `sudo apt install nodejs npm` provides it. Install Codex under your home directory, so it needs no sudo:

```bash
npm install -g --prefix ~/.npm-global @openai/codex
export PATH="$HOME/.npm-global/bin:$PATH"   # add this line to your shell profile too
codex login --device-auth
```

**OpenCode** (no account needed for its free models). Pod supports OpenCode 1.x. OpenCode 2.x is not supported yet, so install the pinned release:

```bash
curl -fsSL https://opencode.ai/install | bash -s -- --version 1.18.33
export PATH="$HOME/.opencode/bin:$PATH"
opencode models | grep -E 'free|big-pickle'   # the free models
```

The free models have a usage limit. OpenCode 1.x also often stalls in the middle of a turn, and then uses a full CPU core and many gigabytes of memory. Pod ends such a turn after 90 seconds of silence and says so; send the message again. On a small server, use Claude Code or Codex instead.

Run `pod-admin doctor` again. It lists each backend as installed, its version and whether it is signed in, with the exact command that fixes anything missing. It ends with `Ready` once an agent can answer. If you skip the sign-in, the apps can do it for you: on a Host with one user, the **Sign in** button in Desktop or iOS starts the CLI’s own sign-in.

Now give one agent a project you trust. Use the backend you installed (`claude`, `codex` or `opencode`):

```bash
cd ~/my-project
pod-admin agent create Atlas --backend claude --cwd "$PWD"
# OpenCode free model: --backend opencode --model opencode/big-pickle
pod-admin sessions
```

Look for **Atlas** in the list. If the CLI is missing or signed out, the agent’s chat says so at once and shows the command to run.

### 3. Connect Desktop or your iPhone (about 2 minutes)

**Desktop on the Host.** Download the app from [desktop builds](https://github.com/Maxteabag/pod/releases/tag/desktop-builds) and open it. It finds the Host on the same machine by itself, so no pairing is needed.

- **macOS (Apple silicon):** [Pod-aarch64-macos.dmg](https://github.com/Maxteabag/pod/releases/download/desktop-builds/Pod-aarch64-macos.dmg) ([checksum](https://github.com/Maxteabag/pod/releases/download/desktop-builds/Pod-aarch64-macos.dmg.sha256)).
- **Linux (x86-64):** install the system libraries, then fetch and check the newest build:

```bash
sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libasound2t64 libxkbcommon-x11-0  # Ubuntu 24.04; 22.04 and Debian 12: libasound2
# Fedora: sudo dnf install webkit2gtk4.1 gtk3 alsa-lib libxkbcommon-x11
# Arch:   sudo pacman -S webkit2gtk-4.1 gtk3 alsa-lib libxkbcommon-x11
url=$(curl -fsSL https://api.github.com/repos/Maxteabag/pod/releases/tags/desktop-builds | python3 -c 'import json,sys; a=[x for x in json.load(sys.stdin)["assets"] if x["name"].endswith("x86_64-linux.gz")]; print(max(a,key=lambda x:x["updated_at"])["browser_download_url"])')
curl -fsSLO "$url" && curl -fsSLO "$url.sha256" && sha256sum -c "${url##*/}.sha256"
gunzip -c "${url##*/}" > pod-desktop && chmod +x pod-desktop && ./pod-desktop
```

**iPhone.** Install [Pod - AI Agents](https://apps.apple.com/app/id6777478543) from the App Store (iOS 26 or later). The phone needs a route to the Host. The simplest is [Tailscale](https://tailscale.com/download) on both devices. Run these on the Host, approving Serve if prompted:

```bash
tailscale serve --bg 7690
pod-admin pair create
```

In the app, choose **Connect a Server → Scan pairing QR code** and scan the one-use QR code. Without Tailscale, pair over [the same Wi-Fi, your own HTTPS proxy or a relay you run](docs/personal-host.md#connect-another-device). A Desktop on another computer pairs the same way: paste the one-use link into **Pairing code**.

An Android app is coming. It is not released yet.

Open **Atlas** and ask “Where does this project define its tests? Show me the path and one command. Leave the files unchanged.” Then open the same chat on your second device and ask “Which test would you run first?”

## Personal Pod

Keep the Host awake during a long job. To compare a patch and a review like the ones above, open one agent on Desktop, press **Ctrl+Alt+V** to split the window, then select another agent. Run different backends side by side or [move a conversation between backends](docs/personal-host.md#work-with-agents). Each CLI uses the accounts and permissions you give it.

Speak through a local speech recognizer or configure a speech service. Self-hosting controls where Pod runs. The model, speech and tool providers you choose can receive the data they process.

**Pair only trusted devices.** Agents run commands with your OS account’s privileges. The Host listens on `127.0.0.1:7690` by default. Keep pairing links private and [revoke lost devices](docs/personal-host.md#connect-another-device). A relay terminates TLS and can read traffic.

## Pod Organizations

A team can run the [organization service](org-rs/README.md) on premises or in its own cloud. Bring an OpenID Connect (OIDC) provider such as Microsoft Entra ID or Okta, your own infrastructure and your own inference endpoints. No particular cloud or model vendor is required.

### Give a teammate a workspace

Use [Members and Invites](org-rs/member-api.md) to assign roles and groups. Configure your [provisioner](org-rs/docs/host-lifecycle.md) to give each member an isolated **Managed Host** with a private workspace. A team can share a room without sharing a shell, login or project directory.

[Offboarding](org-rs/member-api.md#offboard-a-member) revokes organization access immediately. Devices, tokens, invitations and memberships are revoked together. Host shutdown can finish later. Check pending stops and retire any independent credentials separately.

### Choose where work goes and what it costs

The [example policy](org-rs/deploy/enterprise-pilot/README.md) maps **Local** to private inference, **Europe** to an approved regional deployment and **Global** to worldwide processing. Customize the tiers and verify the actual endpoints, fallback routes and egress rules. A region name alone cannot enforce residency.

The [Usage Ledger and Budgets](org-rs/docs/usage.md) break down model calls, transcription, speech synthesis and live voice. Set monthly limits per member or group. Soft limits warn. Hard limits can refuse new work. In-flight calls can still incur charges.

### Operate from the CLI

An administrator or an authorized agent can manage a group’s invitations, approved tools and budget in one file. [The `pod-ctl` CLI](org-rs/docs/pod-ctl.md) previews the changes with `apply --dry-run`, checks the result of each write and returns JSON for automation.

The [Model Context Protocol (MCP) registry and gateway](contract/org/SPEC.md) scope tools to groups and can require approval for specific actions.

**Generic OAuth 2.1 MCP connectors** let each member authorize their own account in a browser. Agents use `pod-connectors` to discover and call tools without copying provider tokens into chat. This requires a connector-enabled build. Look for `/v1/connectors` on an organization service or the `oauth_connectors` feature in `/server-info` on a personal Host.

## Development

Start with [Contributing](CONTRIBUTING.md) for the build and focused tests, [Architecture](ARCHITECTURE.md) for the [Rust Host](docs/architecture/host-modularization.md) and [Desktop](docs/architecture/desktop-modularization.md), or the [protocol](docs/protocol.md) and [compatibility history](docs/compatibility.md) for a new client.

[Agent skills](skills/) · [Wire fixtures](contract/README.md) · [Record the demos](docs/readme-media.md) · [Security](SECURITY.md) · [Contributor agreement](CLA.md)

## License

Pod is source-available under [PolyForm Shield 1.0.0](LICENSE.md), which restricts competing products and services. [Commercial licensing](COMMERCIAL_LICENSE.md) is available.
