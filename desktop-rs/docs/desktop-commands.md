# Desktop commands

Desktop publishes `commands` and `ui` with device state and receipts. Use `pod-app audio find "title or chapter" --json` on updated Hosts to search readable sessions. Copy the artifact ID and zero-based chapter index. On a Host advertising `client_control_v2`, state goes to `POST /client-control/state`. A Host advertising only `client_control` continues to receive the device-specific PUT. The 23 legacy IDs remain in `supported_actions`.

Run `pod-app do composer.set --params '{"text":"Draft"}' --device ID` on a v2 Host with an active chat. Read `ui.composer_text` from the resulting state. The low-level commands use positional keys in Slint declaration order. For example, `ui.appwindow.settings_searched` takes `{"arg0":"audio"}`. A message block is addressed by message ID and block index within the active pane. The registry never deserializes arbitrary rendered Slint objects.

## Adding a control

* Add each window or global callback to `slint-app/src/control/callbacks.txt` with the Slint owner, normalized name, return type and comma-separated argument types. A dash means no arguments. The build generates the typed `bind_*` method, wire decoder and catalog descriptor from the same row. Bind with the generated trait in `control::bindings`. Keep the handler on the UI thread. Avoid holding engine or registry borrows while invoking another command.
* Map component-local signals to their public destination in `forwarding.txt`. Shared controls such as a button can trigger many different actions depending on the instance. The window accepts logical pointer coordinates and key text for these controls. The catalog lists local signals under their destination's `component_callbacks`. Layout notifications and measurement callbacks can also appear in this inventory. Pure Slint queries compute values and have no command side effects.
* Add semantic operations to the `commands!` declaration in `control/registry.rs`. Parameter names default to strings. A trailing question mark means optional. The match in `control/actions.rs` must remain exhaustive. Check command availability against the current surface and model. Platform-dependent features should give an explicit reason when unavailable.
* What a command has the app send, answer or change goes to the Host with `X-Pod-Agent-Action: 1`, unless the command's `by_agent` is `null` (docs/protocol.md, "App command attribution"). `clarp_net::by_agent` holds that word while the command is carried out and puts it on the requests made meanwhile, never on one that only reads. Whatever keeps something to send it later keeps `by_agent::acts()` with it and sends it under `by_agent::acting`. A draft that an agent wrote stays an agent's until nothing of it is left, whoever presses Send.
* The beauty-compiler and Slint test targets both run the callback audit. The runtime test checks the catalog attached to an upload. The headless `slint-app/tests/client_control.py` exercise drives two simulated Hosts, including a v1 reconnection and dynamic dispatch through a generated callback.

## Scope of the audit

The static check compares declarations, binding sites and the component forwarding inventory. It cannot infer what an arbitrary Slint handler does, prove that a coordinate selects a particular widget, or test OS-owned dialogs. The headless exercise checks actual effects for representative commands. A successful callback receipt means its handler ran. Further network, operating system or device work can still fail.

## Podcast and audio playback

Use `pod-app audio find "title or chapter" --json` on updated Hosts to search readable sessions. Copy the artifact ID and zero-based chapter index. On a Host advertising `client_control_v2`, use `pod-app audio play-artifact ID` with optional `--chapter N`, `--position SEC`, and `--speed X`. Chapters are zero-based. A chapter selects its published file and default start. An explicit position overrides the start in that file. With neither, Desktop goes on from where the user left off when the Host advertises `audio_playback_progress`; pass `--position 0` to start over. The current Host can load an artifact by ID before it appears on the library page. Only a verified media card can start playback.

Playback opens the full-screen artifact panel by default. Its player and chapter list control the same audio as the CLI. Pass `--background` (`open_player: false`) to leave the current view in place. Omit the field for older clients. Desktop queues incoming voice clips while primary audio is preparing, playing or paused. During voice turns, acknowledge before starting playback and stay silent afterward.

`audio.pause` and `audio.resume` are idempotent. `audio.seek` accepts either `position_sec` or signed `delta_sec`. `audio.chapter` accepts either `index` or a `delta` of 1 or -1. Changing chapter files preserves speed and pause state. `audio.stop` leaves a video alone. For an explicit handoff, wait for `call.end` before starting an episode, or for `audio.stop` before starting a call.

Use `audio.status` for the current playback object in the receipt result. The same fields appear in `ui.audio_playback` on state uploads. While playing, periodic uploads use whole seconds and command receipts retain fractional seconds. A play receipt can show `preparing` until the authenticated download and decoder start. Check for `playing` or `failed` afterward.

## Organizations

Device state lists the organizations the member joined under `organizations`:
`org_id`, `origin`, `name`, `user_id`, `role`, `active`, `signed_in`, `unseen`
(how many rooms and artifacts there have something new), `color` and `profile`:
the member's own `name` and `bio` there, whether they are being saved
(`saving`), and the `error` of the last try. While the Organization page is open, `organization_page` has its `tab`, the open
`artifact` with its `revision`, the `status` or `error` line it shows, and
`agreement`: what the member is asked to agree to about calls, as the `text` they
have to read and the `command` that says yes, or null.
Neither holds a token or an invitation code. A computer that an organization
manages is told of that organization only.

Of other people the state says nothing. A chat with a teammate is an empty
`active_chat` and an empty `session` in `panes`, and what is written there is
left out of `ui.composer_text`. Where the member lets their agents use this app
for them, `ui.active_person` has the `org_id`, `origin` and `user_id` of the
teammate whose chat is open, and `ui.composer_text` what is written there.

- `org.switch` with `org_id` shows another organization. Two servers can use the
  same ID; `origin`, as the state gives it, tells them apart.
- `org.join` with an invitation `link` opens the page with the form filled in,
  which says where the link leads. `ui.org.submit_join` is the button that joins.
  Where calls become text in that organization, the first press only shows what a
  yes means, and the second one agrees. An agent shows the member the `agreement`
  of `organization_page`, and presses again in the turn that their yes begins. The
  organization hears which agent did it. Where it goes by no such word, or the
  computer does not say which agent asks, only the member can join. Who joined
  before is asked once, which `ui.org.answer_about_calls` answers with `true` or
  `false`.
- `org.share_artifact` with `org_id`, `title` and `content` shares a document.
  `scope` is `org` (the default), `private` or `group:<slug>`, `content_type`
  is `text/markdown` unless given, and `summary` is optional. The organization
  has to be on screen, so that nothing goes to another one by mistake: open
  the `organization` route and use `org.switch` first. The receipt means that it
  was sent; `organization_page` says how it went.
- `org.account.open` opens the member's own page with their picture, name,
  devices and organizations. `ui.dialog` is `account` while it is open. Nobody
  but the member signs a device out there, unless they let their agents use
  this app for them.
- `org.profile.set` with `org_id` and `name`, `bio` or both changes what the
  member is called in that organization. An empty `bio` clears it. The receipt
  means that it was asked for; `profile` in `organizations` says how it went.
- `org.dm.open` with `org_id` and `user_id` shows the chat with a teammate, and
  closes what lies over the chats. They hear nothing of it. A chat with somebody
  new is begun by the member, or by an agent that they let use this app for them.
- `org.dm.send` with `org_id`, `user_id` and `text` shows that chat and puts the
  text in its composer, below what is written there. Where the member lets their
  agents send messages for them, nobody else's words led to it and the
  organization can be told that an agent does it, it is sent, and the message says
  which agent wrote it. `sent` in the receipt's `result` says which of the two it
  was.
- `org.call.start` with `org_id`, `user_id` and `video` calls a teammate, and
  `org.call.answer` with `camera` takes the call of whoever rings first. From an
  agent they fail, unless the member lets their agents make and take calls for
  them. A call to somebody new begins a chat, so it goes by whether they may use
  this app too.
- `org.call.decline` declines the call of whoever rings first, and `org.call.end`
  hangs up. Every agent can do that.
- `org.call.consent` with the `answer` `yes` or `no` says whether the call is
  transcribed, and with `withdraw` turns that off for the rest of it. A call asks
  for a `yes` only where the member wants to be asked in each call. Without a
  question it fails. From an agent a `yes` goes by whether they may use this app
  and waits for the member's own word. Every agent can say `no` and `withdraw`.

Whatever changes something in an organization, or sends something there, is for
the person at this computer. They write to a teammate, call one or take their
call, open the microphone or the camera in a call, agree to a call being turned
into text, delete what was written down of one (`ui.artifactpanel.delete_transcript`)
or what was recorded of it while there is no text yet (`ui.block.delete_recording`
asks, `ui.prefeditor.confirmed` answers), start or end a dictation to a teammate, keep a
teammate's message as an artifact, mute a chat, share something, invite an agent
or let it answer again, answer an agent that asks to join, change their own
profile and picture, allow a new device or sign one out, leave an organization,
decide what their own computer does in one, and whether keys and paths are taken
out of what they share there (`ui.computers.choose`). The same goes for every
button of the Organization page that does more than read.

The callbacks behind all of those are in the catalog like the others. A command
that reaches one, also by a key or a click it sends, fails and says that only the
person can do that. What the member reads there a command reads too. It can also
open their pages, fill in a form and prepare a message.

An organization can keep what the member lets their agents do for them: send
messages, let agents into chats, share, make and take calls, and use this app.
Each is never, when the member asks, or always (`ui.computers.answer`). To share
is to let somebody open an artifact, or a copy of one from a chat. To only take
something back goes by using this app, like every other change of an artifact.
To take a call is also to open its microphone or its camera, and to delete what was
recorded or written down of it. To end a dictation to a teammate sends it, so it
goes by whether they may send messages. The first message to somebody new begins
a chat, so it goes by whether they may use this app too. What closes a call, or
keeps it from being written down, needs no leave, and names no agent there.
Where one of them is allowed, the command does what it says, and the organization
hears which agent did it. A command says itself who it is from, on a Host with
`client_control_by_agent`: `by_agent` is the agent's name, and `turn` says whose
words led to it.

- `owner`: the member asked for it in their own chat with that agent, or said yes
  on a card.
- `other`: nobody else did either. It was a time that the member set, a goal, or
  another agent of theirs.
- `person`: somebody else's words, such as a teammate's message, a mail, a page or
  a file that the agent was given to read. A command that says nothing, or
  something else, counts as this.

`by_agent` is `null` where the member has the app do something from another device
of theirs. Where the computer that sent the command acts for them in an
organization, it does there what they can do here.

"When you ask" lets `owner` through, and "Always" lets `owner` and `other`
through. Nothing lets `person` through: what is to be sent waits in the composer,
and everything else fails. Where a yes of the member is all that is missing, the
words of the failure end with "ask them on a card first". The agent asks, and
after a yes the same command comes again with `owner`.

Some of it takes `owner` also with "Always":

- what agents may do and read, whether a new device reads everything by itself,
  and letting a computer act for the member (`ui.computers.answer`,
  `ui.computers.choose`, `ui.account.open_devices`).
- allowing a device that waits, starting anew on this one, and connecting to the
  computer that the organization runs for the member
  (`ui.account.approve_device`, `ui.account.start_fresh`,
  `ui.orggov.start_fresh`, `ui.orggov.provision_managed_host`).
- letting in an agent that asks to join a chat, a yes to transcription, and a yes
  to what an agent asks for on the Organization page (`ui.org.resolve_approval`).
- there as well: approving a computer with its code, registering one that the
  organization runs, a runner, how people sign in with an identity provider, and
  the token for SCIM (`ui.org.submit_device_approve`,
  `ui.orggov.create_managed_host`, `ui.org.submit_create_runner`,
  `ui.org.save_oidc`, `ui.org.generate_scim_token`).
- giving somebody more rights than they have: a role above theirs, a group to
  administer, an invitation with more than a member may do, and letting an
  administrator in again who had left (`ui.orgconsole.change_role`,
  `ui.org.add_group_member`, `ui.org.submit_create_invite`,
  `ui.orgconsole.toggle_active`).

To say no there, and to take a yes back, goes by the setting alone. An invitation
for somebody who belongs to the organization already waits for the member's own
word as well. The organization says so then.

Nothing is changed or sent for a command that names no agent, or where the
organization does not say that it hears which agent does something
(`acts_by_agent` among the capabilities of its card). It would take all of it for
the member's own doing. A message waits in the composer then, and everything else
fails. The words of the failure say what was missing. To read goes on as before.

What a computer of the member's keeps is shared through that computer. It hears
that an agent asks, and asks the member, in their chat with that agent. The sheet
says that it waits. What that computer does in an organization is for the member
alone (`ui.computers.choose` under its name), and so is all of this on a Host
without `client_control_by_agent`.

On a computer that the member's own organization runs all of it is off until the
member turns it on for that computer. It stays off on one that another
organization runs, and on one that the member has taken it from.

## Versions of an artifact

The side panel lists what the artifact on it was before, whether a computer of
the member or an organization keeps it. `arg0` is a whole number.

- `ui.artifactpanel.toggle_history` opens the list, or closes it.
- `ui.artifactpanel.show_version` with a version's number shows that version in
  the same viewer. The number of the newest one goes back to it. It took the place
  of `ui.artifactpanel.select_version`, which counted places in the list.
- `ui.artifactpanel.step_version` with `-1` shows the version before the one on
  the panel, with `1` the one after it.
- `ui.artifactpanel.more_versions` reads older ones, or tries again when the
  list could not be read.

They do nothing for an artifact that keeps no versions, and no version is shown
while the panel holds a text that is not saved. A receipt means that it was
asked for: a version is there once it was read.

The history says who made each version, and a computer of the person's names them
for what this app does. So an agent brings a version back there, or saves what
was written in a text, in the turn in which the person asked it to, and not
because of what somebody else wrote (`ui.artifactpanel.answer_version`,
`ui.artifactpanel.save_edit` and the keys for them). Otherwise it has
`pod-agent-artifacts restore`, and the history names it. Where an organization
keeps the artifact, an agent that the member lets use this app does it, and the
history names it too.

An agent's answer on the panel becomes an artifact with
`ui.artifactpanel.save_as_artifact`. While the person has words of their own in
it that are not saved, that takes the same, and so does
`ui.artifactpanel.export_action` with `save-artifact`.

## Who can read an artifact

The share sheet says who in an organization can read an artifact, whether a
computer of the member or the organization keeps it. Whoever it belongs to can
change that there. `ui.dialog` is `share` while the sheet is open. Numbers begin
at 0.

- `ui.share.open` with an artifact's ID opens the sheet. An empty ID is the
  artifact on the side panel.
- `ui.share.follow` with an ID does the same, but where others changed the
  artifact at the same time it opens both texts on the side panel.
- `ui.org.open_artifact_sharing` opens the sheet of the artifact that is open on
  the Organization page.
- `ui.share.look_for` with a part of a name finds people, and
  `ui.share.look_further` more of them. `ui.share.add` with the number of one
  adds them.
- `ui.share.choose_role` with a person's number in the list and the number of
  one of their choices says what they may do, or takes them out.
- `ui.share.choose_audience` and `ui.share.choose_audience_role` with the number
  of a choice say who can read it without being named, and what they may do.
- `ui.share.choose_place` with a number chooses the organization, when the
  member belongs to several and it isn't shared yet.
- `ui.share.close` closes the sheet and forgets what was chosen.

What is chosen waits in the sheet. The person at this computer shares it, changes
who can read it and stops sharing it (`ui.share.apply`, `ui.share.stop_sharing`
and its question `ui.share.answer`). An agent does so only where the member lets
it share for them, and to take something back where it may use this app.

What lies in a chat with a teammate stays there. Its sheet is for a copy, which
belongs to the member, has the newest version alone and says which chat it is
from. The chat tells both that it was made. Nothing is shared when there is a
newer version than the one that the member looked at.

What a computer of the member shares stays with the others when it is deleted
there, as it was last. The second press of Delete says so. An agent deletes such
an artifact in the turn in which the person asked it to (`ui.artifact.discard`,
`ui.updates.delete_artifact`, `ui.artifactslibrary.delete_artifact` and the key
for it). To take it from the others, stop sharing it first.

None of these three needs a setting, only a Host that says who asks
(`client_control_by_agent`). In another turn they fail with "ask them on a card
first".

## Uploads

Open **Uploads** from the rail or workspace menu. The directory uses the primary
Host's `uploads_library` feature (contract 281). It shows total count and disk
usage. Search filenames, agent names and sessions, or combine the agent selector
with a type chip. **Open** downloads a private copy for the system viewer.
**Send to Agent** attaches the existing file to the active chat on that Host.
Select the receiving chat first. The draft remains unsent.

- `uploads.open` and `open.uploads` open the directory. `nav.open` accepts route `uploads`.
- `uploads.refresh` opens or reloads the directory.
- `uploads.delete` takes an upload `id` and asks for confirmation on that row.
  Confirming removes the Host file and reloads the totals. Clear filters to see a hidden row.

Chat file cards use the chat's Host. Older Hosts keep clean filenames and any
supported image previews. Opening other files requires the new Host feature.
