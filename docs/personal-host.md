# Run a personal Pod Host

The [three install steps](../README.md#install) use prebuilt binaries. The Host runs under your OS account and keeps working while the client is disconnected. Closing the laptop can still suspend the Host.

On Linux the installer tries to enable user lingering so the service survives logout. Where it may not (a minimal VPS or container without polkit), it says so and carries on. Run `loginctl enable-linger "$USER"`, or have an administrator run `sudo loginctl enable-linger <user>`. Until then, systemd stops the Host and its running agents when your last session ends, and `pod-admin doctor` warns. `pod-admin doctor --fix` tries again to turn it on.

## Install and maintain the Host

[Read the release installer](../server-rs/tools/install-from-release) before running it. It downloads the Host, shim, skills and tools for one release. The SHA-256 sums travel with the binaries. They detect incomplete or corrupted downloads. You still trust the publisher and delivery channel.

Run the same installer to update an existing Host. It retains the CLI paths and other options previously selected. To name the machine on first install, pass `--name Studio` after `bash -s --` in the install pipeline. See the [installer options](../server-rs/tools/install-host) for the listen address, explicit CLI paths, speech, relay settings and rollback. For source builds, follow [the contributing guide](../CONTRIBUTING.md) and [Host build notes](../server-rs/REBUILD.md).

The installer writes the owner CLI under `~/.local/bin`. If the command is missing in a new terminal, add that directory to your shell’s PATH. Run `pod-admin paths` to find this installation’s configuration, database, logs, service and tools. The share directory holds binaries under `bin/`, conversations and SQLite state under `data/`, and rollback files under `releases/`. Protect the configuration and data as you would the projects themselves.

On macOS, agents need your approval for folders such as Documents, Desktop and Downloads. macOS asks the first time an agent opens one. The published `clarp-host` and `clarp-shim` are signed with Pod's Developer ID under fixed identifiers, so the approval lasts through Host updates. Hosts released before January 2027 were not signed, so macOS asks once more after the first update to a signed one. A Host you build yourself is not signed this way, and macOS asks again after each build.

If `pod-admin doctor` cannot reach the service, check the installer output, user session and chosen port. A healthy Host can still lack a usable agent CLI. `doctor` shows each backend: whether its CLI is found, whether its version is supported and whether it is signed in, with the exact command that fixes it, and ends with the one step to take next. The Host looks for CLIs each time it starts a turn, in `~/.local/bin`, `~/.npm-global/bin`, `~/.opencode/bin`, `~/.bun/bin`, nvm’s Node directories, `/usr/local/bin`, `/opt/homebrew/bin` and your login shell’s PATH. A CLI installed after the Host works without reinstalling it. To pin one program, pass its path to the installer, for example `--codex ~/bin/codex`.

On a Host with one user, the apps’ **Sign in** button runs the CLI’s own sign-in (`claude auth login`, `codex login --device-auth` and so on) and shows its link and code. You can also sign in from a terminal as the user that runs the Host.

## Accounts and switching

The Linux and Mac downloads include a private [Hotseat](https://github.com/Maxteabag/hotseat)
beside the Host, with its licence. It follows Host upgrades and rollbacks.
The installer keeps an explicit `--seats-tool PATH` or `--seats-tool off`.
Otherwise it chooses an existing `hotseat` from the owner's PATH before
the private copy so one tool manages the profiles. If that choice fails,
Pod reports it in Accounts and keeps the choice.

In Accounts, choose **Add another account** for Codex or, on Linux, Claude.
The new sign-in uses a separate folder. Pod also saves the account you use
now so you can switch back. If the browser signs you into the same account,
sign out in the browser or use a private window. The name comes from the
address. Rename it on the account’s page. Changing that label leaves the
profile directory and login unchanged.

The private copy stays idle for a service with fewer than two saved profiles.
Opening Accounts can read quotas for services with several saved profiles.
Choose **Turn on switching** to allow account changes on this computer.
An existing Hotseat switcher can resume then. A Host following another
Host cannot take over its logins. Signing in to a CLI alone does not save a
named profile. On Mac, switching is unavailable for both providers. Claude uses one Keychain sign-in and Codex lacks a shared activation lock.

## Work with agents

Choose a backend with `--backend` when creating an agent. Use `claude` for Claude Code, `codex` for Codex, `agy-acp` for Gemini through Antigravity, `grok` for Grok Build or `opencode` for OpenCode. The Host also accepts `deepseek` through OpenCode and `muse` through Muse Code.

Without `--backend`, a new agent gets Claude Code, or the first CLI found on the computer where Claude Code is not installed. The built-in janitors choose the same way until you set their defaults in Settings.

Use `pod-admin sessions` to find a session. `pod-admin agent fork --help` shows how to branch a conversation. `pod-admin agent transit --help` shows how to change backends. Review which conversation data the destination provider will receive before a move. `pod-admin schedule list` lists recurring prompts.

Local transcription needs a Python environment with faster-whisper and model files. The installer accepts an explicit Python path with `--whisper`. Cloud transcription and spoken replies use separately configured providers. Available adapters include ElevenLabs, Deepgram and Google for speech input and Cartesia, ElevenLabs, Deepgram, Gemini and Google for output. See [speech architecture](architecture/s7-voice.md).

## Connect another device

Create a new pairing for each device. Desktop on the Host’s own machine needs none: it connects to the local Host by itself. A phone cannot reach a computer at the phone’s own loopback address, so it needs one of these routes:

- **Tailscale (recommended).** Install Tailscale on both devices, then run `tailscale serve --bg 7690` and `pod-admin pair create` on the Host. The pairing uses the HTTPS address Serve gives the Host.
- **Your own HTTPS proxy.** Point it at `127.0.0.1:7690` and run `pod-admin pair create --url https://pod.example.com`.
- **Same Wi-Fi, plain HTTP.** The Host listens on the loopback only by default, so reinstall it listening on all interfaces, then pair with its LAN address. `--allow-local` (or its alias `--allow-loopback`) lets `pair create` accept a private address. Traffic is unencrypted on your network, so use this only on a network you trust.

  ```bash
  curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash -s -- --listen 0.0.0.0:7690
  pod-admin pair create --url http://192.168.1.20:7690 --allow-local
  ```

- **A relay you run.** Deploy the [connection relay](../relay/README.md) to your own Cloudflare account, turn it on with the installer’s `--relay on`, then run `pod-admin pair create --relay`. The installer leaves the relay off by default, and Pod does not run a public relay for you.

Keep the QR code and its one-use link private. After pairing, the device has its own token. Use `pod-admin pair list` to find the device ID and `pod-admin pair revoke` with that ID to withdraw access. See [authentication boundaries](security/relay-authentication.md#authentication-boundaries) before choosing a relay operator.

## Before changing a running installation

Review `pod-admin backup create --help` and `pod-admin backup verify --help`. Keep a verified backup outside the machine. Review the [rollback procedure](../server-rs/tools/install-host) before an upgrade. An older binary may need its matching database state.
