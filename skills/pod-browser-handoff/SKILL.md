---
name: pod-browser-handoff
description: Hand the browser you are driving to the user, live, from the chat, when a page stops you at something only a person can pass - a CAPTCHA or other human check, an approval on their phone (BankID, a sign-in prompt), a one-time code you could not read yourself, a consent only they may give. They see the page in the Pod app, use it with their own pointer and keyboard and press Done; you go on in the same browser. Not for typing passwords. Use instead of asking the user to do the step on their own machine.
---

# Hand your browser to the user

Needs a Host with contract 335 (`browser_handoff` in `GET /server-info`). Pod
Desktop draws the card with **Open live browser**, **Done** and **Cancel**, and
shows the browser inside the app. An iPhone or iPad needs an app version that
supports live browsers; an older app shows a plain card and cannot open it.
Dragging a slider and pressing and holding work on Desktop, and on an iPhone or
iPad whose live browser says "Drag with one finger" below the page. One that says
"Pinch to zoom" there can only tap: ask the user to update it, or to use Desktop.

## What it is for, and what it is not

For a CAPTCHA, a press-and-hold, an approval the user gives on their phone, a
consent. For a one-time code only when you could not read it yourself with a
skill that reaches the user's messages, mail or phone.

**Not for passwords or other lasting secrets.** Away from home the stream goes
through the Pod relay, which ends the encryption and could read what is shown
and typed. Fill the user name and the password in yourself first, from
where they are kept, and hand over at the check that is
left. The keyboard works, for an e-mail address or a code that is worthless a
minute later.

## Before you ask

- Get as far as you can yourself. Hand over at the page that needs a person,
  not at the start.
- The browser must run on the same machine as the Host, on a private display
  that a VNC server shows **on loopback only** (`127.0.0.1` or `::1`), on a port
  from 1024 up, **without a VNC password**. The Host refuses any other address,
  and the Host is what checks that it is the user who is looking.
- Show the private display only. Never point it at the user's own desktop.
- People often come half an hour later or more. The browser and its VNC server
  must outlive your turn (start them detached) and stand for as long as the card.

This needs a Linux Host with `wayvnc` or `x11vnc`. For a browser in a private
Wayland compositor, use that compositor's own `XDG_RUNTIME_DIR` and
`WAYLAND_DISPLAY`, never the ones your shell inherited:

```bash
XDG_RUNTIME_DIR=... WAYLAND_DISPLAY=... setsid nohup wayvnc 127.0.0.1 5911 </dev/null >wayvnc.log 2>&1 &
```

For a private X display (`Xvfb :N`):

```bash
setsid nohup x11vnc -display :N -localhost -rfbport 5911 -nopw -forever -shared </dev/null >x11vnc.log 2>&1 &
```

Use a free port for each browser, and check that nothing listened there before:
an older server on the port would show the user another browser.

## Ask

```bash
pod-admin browser-handoff create \
  --title "Pass the human check" \
  --reason "The ticket office wants a person. Tick the box, then press Done." \
  --vnc-port 5911
```

It puts the card in the chat your user reads and prints JSON with the
`handoff_id`. The reason is all the user reads before they open it: say what is on
the screen, what to do, and where to stop. The card stands for an hour unless you
give `--expires-in` (30 to 3600 seconds).

**If you are a helper**, your user does not read your chat. On a Host with
`browser_handoff_parent_chat` (contract 345) the card goes to the agent you work
for by itself, or to the one above that if it is a helper too. You are still the
one who is told when the user is done. Leave `--session` out, and check
`card_session` in the JSON: it names the chat with the card. If it is your own,
no agent above you can show it, so tell the agent you work for. On an older Host, give
`--session` the session of the agent your user talks to: the card is then in that
chat, but that agent is told and not you, so stay with
`pod-admin browser-handoff wait`.

Then end your turn. You are told in a message when the user is done, cancels, or
does not come in time. Only when the user is there with you, wait for them:

```bash
pod-admin browser-handoff wait bh_... --timeout 300
```

- exit `0`: the user pressed Done. Look at the page to see what they did; Done
  means they are finished, not that it worked.
- exit `3`: it was cancelled, or the time ran out. Do not open it again at once.
  Say what is blocked and let them choose. On a Host with contract 343,
  `cancelled_by` in the JSON is `user` or the agent that did it (`agent:<session>`):
  another agent's cancel is not the user's no.
- exit `4`: your `--timeout` passed first. The handoff may still be open. Without
  `--timeout` it waits for as long as the card stands.
- exit `5`: they came, and your browser was not there. See below.

While it is open, leave the page alone: you and the user share one pointer.

## When the browser has closed

If the user opens the card and nothing answers at the port, they are told that
your browser has closed, and you get a message. Start the browser again at the
page that needs them, show it at **the same port**, and tell them it is ready.
The same card works again; do not make another one.

## Cancel a card nobody needs any more

On a Host with `agent_browser_handoff_cancel` (contract 343) that no organization
manages, you can cancel from your own turn:

```bash
pod-admin browser-handoff cancel bh_...
```

Do it when the step is no longer needed: you got past the gate another way, or
the task was dropped. It closes the browser for a user who is in it at that
moment, so don't cancel while they may be working there, and don't cancel only
to make a new card. You get no message about your own cancel.

You can cancel another agent's handoff too, if the user asks for it or that agent
does; it is told that you did it. A private agent's that you may not read is
refused (`bound_conversation`). On an older Host only the user can cancel.

## Afterwards

Carry on in the same browser; its session and cookies are as the user left them.
Stop the VNC server when no handoff needs it. Never ask what they typed, and
don't read, log or photograph the page while they are typing in it.

Only the user can open the live browser, work in it or press Done. All three are
refused to an agent (`owner_only`), with or without a verified turn.
