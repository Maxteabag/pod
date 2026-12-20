# Desktop commands

Desktop publishes `commands` and `ui` with device state and receipts. On a Host advertising `client_control_v2`, state goes to `POST /client-control/state`. A Host advertising only `client_control` continues to receive the device-specific PUT. The 23 legacy IDs remain in `supported_actions`.

Run `pod-app do composer.set --params '{"text":"Draft"}' --device ID` on a v2 Host with an active chat. Read `ui.composer_text` from the resulting state. The low-level commands use positional keys in Slint declaration order. For example, `ui.appwindow.settings_searched` takes `{"arg0":"audio"}`. A message block is addressed by message ID and block index within the active pane. The registry never deserializes arbitrary rendered Slint objects.

## Adding a control

* Add each window or global callback to `slint-app/src/control/callbacks.txt` with the Slint owner, normalized name, return type and comma-separated argument types. A dash means no arguments. The build generates the typed `bind_*` method, wire decoder and catalog descriptor from the same row. Bind with the generated trait in `control::bindings`. Keep the handler on the UI thread. Avoid holding engine or registry borrows while invoking another command.
* Map component-local signals to their public destination in `forwarding.txt`. Shared controls such as a button can trigger many different actions depending on the instance. The window accepts logical pointer coordinates and key text for these controls. The catalog lists local signals under their destination's `component_callbacks`. Layout notifications and measurement callbacks can also appear in this inventory. Pure Slint queries compute values and have no command side effects.
* Add semantic operations to the `commands!` declaration in `control/registry.rs`. Parameter names default to strings. A trailing question mark means optional. The match in `control/actions.rs` must remain exhaustive. Check command availability against the current surface and model. Platform-dependent features should give an explicit reason when unavailable.
* The beauty-compiler and Slint test targets both run the callback audit. The runtime test checks the catalog attached to an upload. The headless `slint-app/tests/client_control.py` exercise drives two simulated Hosts, including a v1 reconnection and dynamic dispatch through a generated callback.

## Scope of the audit

The static check compares declarations, binding sites and the component forwarding inventory. It cannot infer what an arbitrary Slint handler does, prove that a coordinate selects a particular widget, or test OS-owned dialogs. The headless exercise checks actual effects for representative commands. A successful callback receipt means its handler ran. Further network, operating system or device work can still fail.
