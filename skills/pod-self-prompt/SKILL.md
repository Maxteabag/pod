---
name: pod-self-prompt
description: Send a prompt to a Pod agent immediately or on a schedule. Use for continuations, reminders, and durable agent wakeups.
---

# Pod Self Prompt

Use the installed helper:

```bash
pod-admin prompt --to SESSION --text "Continue the task"
pod-admin prompt --to SESSION --text "Check again" --delay 30m
```

A recurring prompt is a schedule (`pod-admin schedule`, see `pod-agent-admin`). To change one, use
`pod-admin schedule edit SCHEDULE_ID` (Host contract 319) instead of removing it and adding another.

For a watcher, detached/systemd/nohup worker or other process that outlives this
turn, use [pod-background-jobs](../pod-background-jobs/SKILL.md) for visible
purpose, status, output and cancellation; a scheduled wake alone is not tracking.

Target the intended session explicitly. Scheduled prompts are automation
messages, not messages authored by the user.

On a Host with `multi_org` (contract 346), a `--delay` prompt to or from an agent that works for an
organization has to be set from a turn of the agent that sends it, and reaches only whom that agent
may write to.

For a durable outcome commitment, prefer `pod-goal checkpoint` with an
agent-authored timer/event continuation attached to the same goal. It atomically
retains progress, evidence and next work, fences stale wakes and exposes delivery
and recovery state. Generic scheduled prompts remain useful for reminders and
older Hosts; do not create a competing recurring loop for an enrolled goal.

With `host_delayed_prompts` (contract 377), the Host saves each new delayed
prompt with a fixed deadline and prints `id=...`. Use `pod-admin prompt --list`
to see your pending, sending and failed IDs and `pod-admin prompt --cancel ID`
to remove a pending prompt or clear a failure. Cancellation can be refused
once delivery starts. A delayed message to another agent identifies the
sending turn even without `--from`. A self-wake remains housekeeping. It delivers due prompts after a restart on Linux
and macOS. Scheduling confirms storage. Check the recipient history for delivery.
Linux timers armed before upgrading still call the installed tool. Leave them
in place and do not schedule a second copy.

With `personal_agent_commands` (contract 387), a verified personal agent
can list and cancel other personal agents’ readable one-offs too. For old
Linux timers and terminal prompts look at `sender_verified`. When false,
a name does not prove who sent the message. Use the exact ID to cancel.
Earlier Linux timers still run in place. Their IDs begin with
`clarp-prompt-`. A name on an old timer does not prove which agent set it.
If the listing includes a warning, check the old timers before replacing
anything. A failed delivery stays listed with its recipient, a preview and
the reason. Check whether it arrived before sending it again.

A pending prompt with a reason is waiting for the local Host to accept it.
It retries under the same message ID until delivered or cancelled. Do not
schedule it again. A send to another Host gets only one attempt.
