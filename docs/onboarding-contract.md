# Pod onboarding contract

This document fixes the ownership boundaries shared by the CLI, the Host and
the apps. User interfaces call these contracts; they do not
implement a second installer.

## Voice output

Voice output is scoped to one Computer. Supported choices are:

- `cartesia`: cloud streaming, recommended when an API key is configured.
- `elevenlabs`: cloud streaming.
- `deepgram`: cloud streaming.
- `clarp`: managed Pod Voice, routed through Audio Central instead of a
  Computer-local key.
- a custom adapter id: local or self-hosted synthesis you install yourself.
- `none`: no synthesized speech.

Fallback is an explicit second choice and defaults to `none`; Pod never
silently moves work to another paid provider. Agent voice values remain a
provider-to-voice mapping. A missing mapping is reported rather than charged to
an unrelated provider.

## Pairing

`pod-admin pair create` creates a random, single-use bootstrap code. Only a
SHA-256 digest is stored. The code expires after ten minutes by default and is
exchanged through the public `/pairing/exchange` endpoint for a random,
revocable device token. The QR/deep link contains the public URL, server
identity, requested access level, expiry, and bootstrap code. It never contains
the server administrator bearer token.

Device tokens are stored by iOS in Keychain. `full` devices may use every API;
`limited` devices may chat and read state but may not mutate Computer settings,
credentials, updates, skills, or pairing state. Revocation takes effect on the
next request.

## Networking

The Host listens on `127.0.0.1:7690` by default. Tailscale is optional. A device
reaches the Host through one of:

- Tailscale Serve: the loopback Host behind `tailscale serve --bg 7690`; `pod-admin
  pair create` finds the Serve address by itself.
- An operator's HTTPS reverse proxy: `pod-admin pair create --url https://…`.
- The LAN: the Host reinstalled with `--listen 0.0.0.0:7690`, paired with
  `pod-admin pair create --url http://<lan-ip>:7690 --allow-local`
  (`--allow-loopback` is the same flag). The Host does not advertise itself on
  Bonjour.
- A relay the user runs: the installer's `--relay on`, then `pod-admin pair create
  --relay`.
- None: Desktop on the same machine connects to the local Host without pairing.

Changing network exposure is explicit. Nothing in Pod modifies Serve, Funnel,
DNS, firewall, or public exposure without the user asking for it. Public Funnel
is not configured by Pod.

## Interfaces

- `pod-admin` subcommands are the automation and recovery authority.
  `pod-admin doctor` reports the Host, linger on Linux, and each backend's CLI,
  version and sign-in, with the command that fixes each, and ends with the one next
  step. `--fix` turns linger on where the system lets the user.
- The Host has no interactive setup interface; `pod-tui` is not part of it yet.
- A Host is installed on Linux or macOS with
  `curl -fsSL https://raw.githubusercontent.com/Maxteabag/pod/main/server-rs/tools/install-from-release | bash`,
  which runs `server-rs/tools/install-from-release`: it installs the newest
  `host-builds` release without asking anything, so it serves automation too.
  Options after `bash -s --` go to `server-rs/tools/install-host`.
- The iOS app owns QR scanning, Keychain credentials, local iPhone speech, and
  per-Computer presentation.
