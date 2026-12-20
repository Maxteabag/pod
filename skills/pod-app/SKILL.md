---
name: pod-app
description: Inspect and control paired Pod iOS and Desktop apps, their settings, saved Hosts, menu bar, navigation, audio, Oracle and workflow presets.
---

# Pod app control

Use on a Host advertising `client_control` (contract 273+) with an iOS or Desktop app that publishes device state. The CLI uses the current turn's Host and credentials. No approval step is needed.

**Inspect first.** Run `pod-app devices --json`, then `pod-app state --device ID --json` and `pod-app schema --device ID --json`. Use the actual device ID, setting paths, Host IDs and supported actions. Schema lists the Host vocabulary and the online clients' supported actions. State is the last report. Online means seen within 90 seconds. Ask for a new report with `pod-app do state.refresh --device ID`.

Use `--device ID` for one app. `ios`, `desktop` and `all` include offline devices. Without a selector, device commands use the most recently seen app. Devices, schema and history default to the fleet. All commands accept `--json`. Add `--wait-ms 5000` to wait for receipts (default 0, maximum 15000). Check each command ID and status. **Pending means queued**, including after a timeout. Check `pod-app history --device ID --limit 20` before repeating any action. Pending commands expire after 24 hours. On failure inspect the error and current state.

## Examples

Replace IDs, routes and values with those supported by the selected app.

```sh
pod-app get appearance.theme --device ID
pod-app set voice.hands_free true --device ID
pod-app patch '{"appearance":{"reduce_motion":true},"voice":{"speed":1.25}}' --device ID
pod-app theme list
pod-app theme get --device ID
pod-app theme set cobalt-pool --device ID
pod-app host list --device ID
pod-app host add https://studio.example --name Studio --pairing-code "$CODE" --device ID
pod-app host switch HOST_ID --device ID
pod-app host edit HOST_ID --name Studio --url https://studio.example --device ID
pod-app host remove HOST_ID --device ID
pod-app menubar get --device ID
pod-app menubar set chats,updates,oracle,settings --pinned-dashboards fleet --device ID
pod-app menubar add meetings --index 2 --device ID
pod-app menubar remove meetings --device ID
pod-app menubar reorder settings,chats,updates,oracle --device ID
pod-app menubar pin-dashboard fleet --device ID
pod-app menubar unpin-dashboard fleet --device ID
pod-app nav settings/appearance --device ID
pod-app chat open neon-fixer --host-id HOST_ID --device ID
pod-app audio mute --device ID
pod-app audio unmute --device ID
pod-app audio speed 1.25 --device ID
pod-app oracle start --fresh --contact CONTACT --device ID
pod-app oracle stop --device ID
pod-app do call.start --params '{"session":"neon-fixer"}' --device ID --wait-ms 5000
pod-app do call.end --device ID
pod-app do sheet.dismiss --device ID
```

`set` parses JSON or a plain string. Quote a JSON string such as `'"true"'` to preserve text. Host add also accepts `--token` instead of a pairing code and activates unless given `--no-activate`. Keep credentials out of chat and history. Host switch and remove also accept `--name`.

## Reversible workflows

```sh
pod-app snapshot --device ID
pod-app preset save focus '{"settings":{"voice":{"muted":true}},"route":"chats"}'
pod-app preset list
pod-app preset apply focus --device ID --wait-ms 5000
pod-app rollback --device ID --wait-ms 5000
pod-app preset delete focus
```

Saving without JSON captures one device's current settings. A preset can include `route` and `host_id` and applies in one `preset.apply` command. Each snapshot replaces the device's previous settings backup. Rollback sends those settings back to the app. It does not undo Host membership or navigation.
