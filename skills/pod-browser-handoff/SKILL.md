---
name: pod-browser-handoff
description: Hand the browser you are driving to the user, live, from the chat, when a page needs a person - a login, a password or one-time code, BankID, a CAPTCHA or another human check, a consent only they may give. They see the page in the Pod app, use it with their own pointer and keyboard and press Done; you go on in the same browser, signed in. Use instead of asking for a password in chat or asking the user to do it on their own machine.
---

# Hand your browser to the user

Needs a Host with contract 335 (`browser_handoff` in `GET /server-info`). Pod
Desktop draws the card with **Open live browser**, **Done** and **Cancel**, and
shows the browser inside the app. An iPhone or iPad needs an app version that
supports live browsers; an older app shows a plain card and cannot open it.

## Before you ask

- Get as far as you can yourself. Hand over at the page that needs a person,
  not at the start.
- The browser must run on the same machine as the Host, on a private display
  that a VNC server shows **on loopback only** (`127.0.0.1` or `::1`), on a port
  from 1024 up, **without a VNC password**. The Host refuses any other address,
  and the Host is what checks that it is the user who is looking.
- Show the private display only. Never point it at the user's own desktop.

For a private X display (`Xvfb :N`):

```bash
x11vnc -display :N -localhost -rfbport 5911 -nopw -forever -shared -quiet
```

For a private Wayland compositor (with its own `XDG_RUNTIME_DIR` and
`WAYLAND_DISPLAY`):

```bash
wayvnc 127.0.0.1 5911
```

Use a free port for each browser, and keep both the browser and the VNC server
running until the handoff has ended.

## Ask and wait

```bash
pod-admin browser-handoff create --session "$CLARP_SESSION" \
  --title "Sign in to the bank" \
  --reason "The bank asks for your BankID. Sign in, stop at the overview and press Done." \
  --vnc-port 5911 --expires-in 600
pod-admin browser-handoff wait bh_... --timeout 600
```

`create` puts the card in your chat and prints JSON with the `handoff_id`. The
reason is all the user reads before they open it: say what is on the screen,
what to do, and where to stop. It stays open for 300 seconds unless you give
`--expires-in` (30 to 3600).

`wait` exits with:

- `0`: the user pressed Done. Look at the page to see what they did; Done means
  they are finished, not that it worked.
- `3`: they cancelled, or the time ran out. Do not open it again at once. Say
  what is blocked and let them choose.
- `4`: your `--timeout` passed first. The handoff may still be open.

You don't have to wait: the answer also comes to you as a message, so you can end
your turn. While it is open, leave the page alone: you and the user share one
pointer.

## Afterwards

Carry on in the same browser; its session and cookies are as the user left them.
Stop the VNC server when no handoff needs it. Never ask what they typed, and
don't read, log or photograph the page while they are typing in it.

Only the user can open the browser, press Done or Cancel. The same is refused to
an agent's own token.
