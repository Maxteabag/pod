# Pod 🐋 — Leave your desk. Keep your agents working.

[![Host release](https://img.shields.io/github/actions/workflow/status/Maxteabag/pod/host-release.yml?branch=main&style=flat-square&label=host%20release)](https://github.com/Maxteabag/pod/actions/workflows/host-release.yml)
[![Host](https://img.shields.io/badge/host-Linux%20%7C%20macOS-2f6feb?style=flat-square)](#1-install-the-host)
[![Apps](https://img.shields.io/badge/apps-iPhone%20%7C%20Linux%20%7C%20macOS%20%7C%20Windows-2f6feb?style=flat-square)](#3-open-desktop-or-pair-your-iphone)
[![App Store](https://img.shields.io/badge/App%20Store-Pod%20--%20AI%20Agents-0d96f6?style=flat-square&logo=apple)](https://apps.apple.com/app/id6777478543)
[![License](https://img.shields.io/badge/license-PolyForm%20Shield%201.0.0-informational?style=flat-square)](LICENSE.md)

Pod runs Claude Code, Codex, Gemini, Grok and OpenCode as agents on your own computer. You talk to them from a desktop app or your iPhone, and they keep working after you close it.

[![Pod Desktop with two agents side by side: Mike has fixed a checkout bug and Nova is reviewing the fix](docs/readme-media/desktop.png)](docs/readme-media/desktop.mp4?raw=true)

[Watch the Desktop demo](docs/readme-media/desktop.mp4?raw=true) or [the iPhone demo](docs/readme-media/ios.mp4?raw=true), 8 seconds each. Both show the real apps with sample data.

## Install

You need a Mac or Linux computer that can stay on. Pod calls it the **Host**. Your projects, the agents and the conversations live there. The three steps take about five minutes, plus downloads.

### 1. Install the Host

Run this as your normal user. It checks the download against its checksums and needs no sudo.

```bash
curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash
export PATH="$HOME/.local/bin:$PATH"   # add this line to your shell profile too
pod-admin doctor
```

Look for `OK    Host`. `doctor` says `Not ready` until step 2 is done. Its `Next:` line tells you what to do next.

<details>
<summary>Requirements, Linux servers and troubleshooting</summary>

- The Host runs on x86-64 and Arm64. You need Bash, curl and Python 3. Linux also needs a systemd user session and glibc 2.34 or newer. On macOS the Host is a launchd user agent.
- On a Linux server, run `loginctl enable-linger "$USER"`, or ask an administrator to run `sudo loginctl enable-linger <you>`. Without it, systemd stops the Host and every running agent when you log out. `pod-admin doctor` warns while linger is off, and `pod-admin doctor --fix` turns it on where your system allows it.
- If the Host does not answer, check that port 7690 is free.
- You can [read the installer](server-rs/tools/install-from-release) before you run it. Run it again to update. See [updates, rollback and recovery](docs/personal-host.md).

</details>

### 2. Sign in to one agent CLI

Pod runs the CLIs you already use, with your own accounts. If one is installed and signed in, skip to creating an agent. Otherwise, start with Claude Code:

```bash
curl -fsSL https://claude.ai/install.sh | bash
claude auth login
```

<details>
<summary>Codex, OpenCode, Gemini or Grok instead</summary>

**Codex** needs a ChatGPT account or API key, and Node.js 16 or newer (`sudo apt install nodejs npm` on Ubuntu and Debian).

```bash
npm install -g --prefix ~/.npm-global @openai/codex
export PATH="$HOME/.npm-global/bin:$PATH"   # add this line to your shell profile too
codex login --device-auth
```

**OpenCode** has free models that need no account. Pod supports OpenCode 1.x, not 2.x, so install this version:

```bash
curl -fsSL https://opencode.ai/install | bash -s -- --version 1.18.33
export PATH="$HOME/.opencode/bin:$PATH"   # add this line to your shell profile too
opencode models | grep -E 'free|big-pickle'   # the free models
```

The free models have a usage limit. When you reach it, the turn ends and the chat says so.

**Gemini** runs through [Antigravity](https://antigravity.google/docs/getting-started/) (`--backend agy-acp`), and **Grok** through [Grok Build](https://docs.grok.com/build/overview) (`--backend grok`).

</details>

Run `pod-admin doctor` again. It shows each CLI's version and sign-in, with the command that fixes what is missing, and ends with `Ready` once an agent can answer. The Host finds a new CLI by itself, so there is nothing to restart. Then give an agent a name and a project you trust:

```bash
cd ~/my-project
pod-admin agent create Atlas --backend claude --cwd "$PWD"   # or codex, opencode, agy-acp, grok
pod-admin sessions                                           # Atlas is in the list
```

With an OpenCode free model, use `--backend opencode --model opencode/big-pickle`.

### 3. Open Desktop or pair your iPhone

**Desktop on the same computer** finds the Host by itself.

- **macOS, Apple silicon:** [Pod-aarch64-macos.dmg](https://github.com/Maxteabag/pod/releases/download/desktop-builds/Pod-aarch64-macos.dmg) ([checksum](https://github.com/Maxteabag/pod/releases/download/desktop-builds/Pod-aarch64-macos.dmg.sha256))
- **Linux, x86-64:** use the commands below.
- **Windows, x64:** download the newest `x86_64-windows.zip` from [desktop builds](https://github.com/Maxteabag/pod/releases/tag/desktop-builds), extract all of it and run `pod-desktop.exe`. The files are unsigned. The Host does not run on Windows, so pair with a Host on a Mac or Linux computer.

<details>
<summary>Linux Desktop commands</summary>

```bash
sudo apt install libwebkit2gtk-4.1-0 libgtk-3-0 libasound2t64 libxkbcommon-x11-0  # Ubuntu 24.04; 22.04 and Debian 12: libasound2
# Fedora: sudo dnf install webkit2gtk4.1 gtk3 alsa-lib libxkbcommon-x11
# Arch:   sudo pacman -S webkit2gtk-4.1 gtk3 alsa-lib libxkbcommon-x11
url=$(curl -fsSL https://api.github.com/repos/Maxteabag/pod/releases/tags/desktop-builds | python3 -c 'import json,sys; a=[x for x in json.load(sys.stdin)["assets"] if x["name"].endswith("x86_64-linux.gz")]; print(max(a,key=lambda x:x["updated_at"])["browser_download_url"])')
curl -fsSLO "$url" && curl -fsSLO "$url.sha256" && sha256sum -c "${url##*/}.sha256"
gunzip -c "${url##*/}" > pod-desktop && chmod +x pod-desktop && ./pod-desktop
```

</details>

**iPhone.** Install [Pod - AI Agents](https://apps.apple.com/app/id6777478543) (iOS 26 or later). The phone must be able to reach the Host. The simplest way is [Tailscale](https://tailscale.com/download) on both. Then run this on the Host, and approve Serve if Tailscale asks:

```bash
tailscale serve --bg 7690
pod-admin pair create
```

In the app, add your computer and choose **Scan pairing QR code**. The code works once. A Desktop on another computer pairs with the same command: paste the link into **Pairing code**. You can also pair over [your own Wi-Fi, HTTPS proxy or relay](docs/personal-host.md#connect-another-device).

Android is coming soon.

Now open **Atlas** and ask: “Where does this project define its tests? Show me the path and one command. Leave the files unchanged.” Open the same chat on your other device and carry on from there.

## What you can do with it

A new iPhone install shows Chats and Updates. Turn on Calls, Goals and Dashboards under **Settings → Features**. On the Host they are already on.

### Talk instead of typing

Hold to speak in any chat, or call an agent from the iPhone and talk hands-free. Add a second agent to the call and each one answers in its own voice. Replies can use the iPhone's own voice, a speech provider you have a key for, or the paid Pod Voice subscription.

> “Mike, checkout fails about one time in five. Can you find out why?”

### Let an agent bring in helpers

Ask for something big and the agent can start **sub-agents**: one to write the code, one to test it, one to review. Each is a real chat under its parent. You can read every command it ran, or step in and redirect it. Helpers can run on a different CLI from the agent that started them, so Codex can review what Claude wrote.

### Hand over a goal

A **goal** records what finished means, what the agent must not do, and the current plan. It is stored on the Host. If a turn fails, Pod wakes the agent to continue from its last checkpoint. The goal closes when each criterion has evidence, such as a test run.

### Answer only what needs you

When an agent needs your call, it sends a **decision**: a question with buttons, on your phone and in Desktop. Work that does not depend on the answer carries on.

### Ask for a dashboard

“Make me a dashboard for checkout failures.” The agent writes it and the Host serves it to your phone and Desktop. A dashboard can run a command on the Host for live numbers, and its buttons can message an agent.

### Change CLI, keep the conversation

Agents on different CLIs sit side by side. In Desktop, press **Ctrl+Alt+V** to split the window. To move an agent and its conversation to another CLI:

```bash
pod-admin agent transit --session SESSION --backend codex
```

## How it works

```mermaid
flowchart LR
    phone["iPhone app"]
    desk["Desktop app"]
    subgraph host["Your computer"]
        pod["Pod Host<br/>chats, goals, decisions, dashboards"]
        cli["Claude Code, Codex, Antigravity,<br/>Grok, OpenCode"]
        files["Your project folders"]
        pod --> cli --> files
    end
    phone -- "Tailscale, Wi-Fi,<br/>your proxy or relay" --> pod
    desk -- "local, or paired" --> pod
    cli --> model["The model provider<br/>you signed in to"]
```

The Host is one Rust service. It starts the CLIs, stores the conversations on disk and sends updates to the apps. Close every app and the work goes on, as long as the computer is awake.

**What leaves your computer.** Self-hosting decides where Pod runs. The model, speech and tool providers you choose still receive the data they process, and push notifications to the phone pass through [Pod's push relay](docs/push-relay.md) and Apple. The relay does not store or log their text.

**Pair only devices you trust.** Agents run commands with your user account's rights. The Host listens on `127.0.0.1:7690` unless you change it. Keep pairing links private and [revoke lost devices](docs/personal-host.md#connect-another-device). A connection relay ends the TLS connection and can read the traffic, so run your own.

## Pod for a team

[Pod Organizations](org-rs/README.md) is a separate service you host yourself. It gives each member an isolated workspace, and gives administrators one place for sign-in, models and budgets. You bring an OpenID Connect provider, such as Entra ID or Okta, and your own infrastructure and model endpoints.

- [Members, invitations and offboarding](org-rs/member-api.md)
- [Workspaces for each member](org-rs/docs/host-lifecycle.md)
- [Usage and budgets](org-rs/docs/usage.md) per member or group. Calls already running can still cost money after a hard limit is reached.
- [Model routing by region](org-rs/deploy/enterprise-pilot/README.md). Check the actual endpoints, because a region name alone does not guarantee where data goes.
- [Tool approvals and the MCP gateway](contract/org/SPEC.md)
- [`pod-ctl`](org-rs/docs/pod-ctl.md), the administrator's command line

## Development

Read [Contributing](CONTRIBUTING.md) to build and test, and [Architecture](ARCHITECTURE.md) for the map of the code. To write a client, start with the [protocol](docs/protocol.md) and [compatibility history](docs/compatibility.md).

[Agent skills](skills/), [wire fixtures](contract/README.md), [demo recordings](docs/readme-media.md), [security policy](SECURITY.md) and [contributor agreement](CLA.md).

## License

Pod is source-available under [PolyForm Shield 1.0.0](LICENSE.md): use it, read it and change it, but not to compete with Pod. [Commercial licensing](COMMERCIAL_LICENSE.md) is available.
