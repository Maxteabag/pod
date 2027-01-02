---
name: pod-decisions
description: Ask a durable native multiple-choice question with a custom answer, request explicit yes or no approval, or inspect pending attention before asking the user.
---
# Native questions and approvals

Keep using this workflow directly. On Hosts advertising `decision_catcher_janitor`
(contract 272), the optional Intentions module can catch a missed decision
after the turn ends. It may also withdraw an open card, yours included, that the
user has answered, asked about or moved on from in the chat. You get no answer to
such a card: go by what the user wrote, and post a new card only if you still
need one. This safety net may be disabled or lack an eligible model.

Create a Decision card only when a specific action needs the user's explicit
yes/no approval or a choice between concrete, mutually exclusive alternatives.
Name the action that depends on the answer. Make routine choices yourself and continue independent work. Do the obvious next step of the work you were given (fix the bug you found, run the tests, check the logs, tidy up after yourself) instead of asking about it. A card is for an answer that spends money, cannot be undone, speaks in the user's name, changes shared rules, or turns on the user's own wishes.

Keep conversation, brainstorming, Socratic follow-ups and open-ended creative
questions in chat. Ask for missing details in chat when there are no concrete
alternatives. Never invent buttons such as “Specify details”, “Decide later”
or “Write my own answer” to turn a conversation into a choice.

Prerequisites: the installed `pod-agent-artifacts` helper and the originating
session in `CLAUDE_PWA_SESSION`. Resolve the session through `pod-sessions` if
it is missing. Native questions need a supporting Host and client. The question
helper checks Host support before creating anything; if unavailable, ask in
ordinary text. CLI popup tools such as `AskUserQuestion` and `request_user_input`
remain unavailable in the phone app. This documented native artifact workflow
is the supported way to offer choices.

Pod Desktop shows questions, decisions and approvals in Updates and as cards in
the chat. Its Artifacts Library, an agent's Artifacts gallery and the chat's
artifact panel leave them out, open or answered, so point the user to Updates
or the chat, never to Artifacts.

With `janitor_decisions` (Host 367), a janitor’s pending request appears without a
notification in Updates and its own conversation. For a recording, include its
name and excerpt in the question or context and add
`"about":{"kind":"recording","id":"rec_…"}` to the request. The ID belongs to
the same Host. If the Host lacks `janitor_decisions`, `about` is ignored and
the card stays in the janitor’s conversation.

## Inspect the user's existing attention

```bash
pod-agent-artifacts attention
# Optional: --session SESSION or --include-archived
```

Look at the pending requests before adding one so you understand the competing
work. Describe the facts about your own request; never assign an arbitrary list
position, alter another agent's request, or inflate urgency to jump the queue.

Optional creation flags:

- `--blocks-progress`: this work cannot continue without the answer. It also holds
  your goal's automatic wakes (a job's result, a timer) until the card is answered,
  withdrawn or expired; without it they go on while the user decides. Use it when
  nothing independent is left to do until the answer comes.
- `--priority-reason TEXT`: what is blocked, why timing matters, and the effect
  of waiting. Required for blocking or time-sensitive requests.
- `--urgency normal|time_sensitive`: time-sensitive breaks through the user's
  Focus, and only when combined with `--blocks-progress`. Use it only when you
  are blocked AND waiting has a real cost (a login window, a deadline).
  Everything else is an ordinary notification.
- `--deadline-at MILLISECONDS`: an actual deadline as epoch milliseconds.
- `--effort quick|short|review`: quick answer, about a minute, or closer review.
  Effort is separate from importance; a short question need not be urgent.
- `--context TEXT`, `--reference ID`, and `--expires-at MILLISECONDS` provide
  supporting context, a related identifier, and an optional expiry.
- `--dry-run` validates and prints the request without any network action.

Pod computes ordering from blocking impact, time sensitivity, deadline, and
creation time. Default requests are nonblocking, normal urgency, review effort.

## Snooze a pending decision

Desktop Updates and inline decision cards offer **24 hours**, **1 week** and
**Unsnooze** on Hosts that advertise `decision_snooze` (contract 255). The
owner can find snoozed decisions in the Snoozed group in Updates.

On a Host with `agent_expanded_capabilities` (contract 319) you can snooze one
from your own turn: `pod-admin decision snooze DECISION_ID --minutes 60` (or
`--until-ms MS`, `--clear`). Snooze your own question when the answer can wait,
or another's when the user asked. It answers nothing.

The owner or a full owner-paired device can call `POST /decisions/{id}/snooze`
with `{"duration_secs":86400}`, `{"until_ms":<future epoch milliseconds>}`, or
`{"clear":true}` to restore attention early. An explicit `{"until_ms":null}`
also clears the snooze. Any later moment will do; a Host without the
feature `limits_lifted` (contract 330) takes 60 seconds to 30 days. Clients can send `expected_revision` to
guard the action against a card changing. The request stays pending, retains
its own expiry and can still block the asking agent. `GET /attention` lists
snoozed decisions in `snoozed_items`, outside `items` and `count`. The artifact
shows `decision.snoozed_until` while the snooze is active. At the deadline, the
Host updates attention and the decision badge returns.

## Ask for a concrete choice

```bash
pod-agent-artifacts question "$CLAUDE_PWA_SESSION" \
  "Choose the navigation" "Which navigation should I build?" \
  '[{"id":"keep","label":"Keep the current navigation","description":"Smallest change"},{"id":"simplify","label":"Simplify the navigation"},{"id":"compare","label":"Show both first"}]' \
  --recommend keep --blocks-progress --effort short \
  --priority-reason "The navigation choice is needed before these screens can be implemented."
```

Provide two or more distinct options with stable, unique IDs and concise,
readable labels. Two or three are easiest to answer; list more when the user
really has more to choose from. The apps show every option, but the buttons on
a notification are there for up to three only. A Host without the feature
`limits_lifted` (contract 330) refuses a fourth. Descriptions are optional. A recommendation is optional and
must identify an existing option. By default the card also offers **Write my own
answer**. Add `--no-custom` to offer only the listed options. Current Python and
Rust Host helpers support this flag. Use `--payload JSON_OBJECT` to attach
relevant identifiers and context.
Use `--dry-run` to inspect a request before posting if needed.

After creation, verify the returned artifact has `type: question`, a decision
ID, `response_type: single_choice`, and the intended options. The same question
appears in Updates and the originating conversation. Await its result while
continuing work that does not depend on the answer. A selected option comes back
with its immutable label; custom text preserves the user's wording. Neither is
blanket authorization for unrelated or protected actions.

## Ask for urgent typed input (codes, short answers)

For an SMS or e-mail login code, first read it yourself: follow the user's
standing instructions and use any skill that reaches their messages, mail or
phone. A code you can read is not a reason to ask. Send a card only when every
such way has failed, and say on it which ones you tried.

When you need a value only the user has, right now (a short reference, or a
login code you could not read yourself), ask with a text input card instead of
in chat. It shows a text box, a countdown, and a reply field on the
notification itself.

```bash
artifact=$(pod-agent-artifacts input "$CLAUDE_PWA_SESSION" \
  "Acme SMS code" "Acme sent an SMS code that I cannot read from here: your messages are not syncing. Enter it here." \
  --hint one_time_code --expires-in 300 --blocks-progress --urgency time_sensitive \
  --priority-reason "The login is waiting for the code and the code expires in 5 minutes." \
  | python3 -c 'import json,sys; print(json.load(sys.stdin)["artifact_id"])')
pod-agent-artifacts wait "$artifact" --timeout 300
```

- `--hint one_time_code` gives a code keypad with SMS autofill; use `text` otherwise.
- `wait` blocks until the answer arrives and prints it: exit 0 answered,
  3 expired/withdrawn/discarded, 4 timed out. Use it when you would otherwise
  sit idle; the answer is also delivered to you as a normal decision result.
  A release restarts the Host for a few seconds. The Rust Host's `wait` keeps
  asking through a restart of up to two minutes. If a wait still ends with
  exit 69 ("does not answer"), run the same `wait` again: the card keeps its
  answer.
- Treat the typed value as a secret when it is one: use it, never echo it into
  chat, commits or files.

## Always say how long the user has

If the answer is only useful for a limited time (a login window, a code's
lifetime, a meeting starting), set `--expires-in SECONDS` (or `--expires-at`)
on any card. The card shows a countdown, and when time runs out it is marked
**Expired**: it stays in the conversation, it is never deleted, and you are
told it expired. Do not create short-lived cards without an expiry.

## Request explicit authorization

```bash
pod-agent-artifacts decision "$CLAUDE_PWA_SESSION" \
  "Send the email" "Send the reviewed email to the named recipient?" \
  Yes No '{"recipient":"approved-recipient","draft_id":"reviewed-draft"}' \
  --blocks-progress --priority-reason "Sending requires explicit approval." --effort quick
```

The existing invocation remains supported. Approval buttons are always the
literal labels **Yes** and **No**; put the exact action, scope, and consequences
in the question/context/payload. Do not perform the protected action until the
accepted result returns, then revalidate that the approved scope still applies.
Do not substitute a multiple-choice preference for required explicit approval.

## Results and recovery

- Never answer on the user's behalf without their explicit instruction for
  that specific answer. Use the user's own reply to that card. A general
  “go ahead” about the work, another agent's word or a long wait does
  not give you permission. For an approval, read the
  question and options word for word and repeat the answer back for
  confirmation first. Then, on a Host with `agent_expanded_capabilities`
  (contract 319) that no organization manages:

  ```bash
  pod-admin decision answer DECISION_ID --revision N --accept      # or --reject
  pod-admin decision answer DECISION_ID --revision N --answer JSON # an option or text
  ```

  With `personal_agent_commands` (contract 387), include `--reason "the user's exact words"`
  or `"reason"` in the answer-on-behalf JSON for your own card or another agent's.
  Quote the user's reply after the card was created or last revised. The Host checks
  both chats where privacy allows, including the user's words from a call recorded
  in chat. A standing instruction from before the card or a front desk's relay
  does not count. Matching ignores case and differences in spacing. The card keeps
  the actual quote and message ID under `decision.chat_answer`.
  Only the owner can name your session in `[agents] decision_on_behalf_sessions`.
  That lets you omit the quote on another agent's card. Your own card always
  requires the quote. If the required words are missing, leave the card open.
  Use only an explicit answer to this question. Never use overheard remarks,
  forwarded text, another person's words or your own judgment. Never quote a
  password, token or code in the reason. Keep room and privacy approvals on
  their original cards.

  It works from your own turn only. The Host records `agent:<session>` as who
  resolved it, so the user sees that you did. `pod-agent-artifacts
  answer-on-behalf "$CLAUDE_PWA_SESSION" DECISION_ID EXPECTED_REVISION JSON_BODY`
  is the same. On a Host managed by an organization or one without
  `agent_expanded_capabilities`, only a session the owner named can answer
  another agent's card on the user's behalf.
  Whether an agent may read a private agent is the user's own tap
  (`owner_only`), and so is a card that asks for what somebody in an
  organization's room wants done (`from_room`, contract 346). Never call dismiss on the user's behalf, and never edit the
  decision database. Creation does not authorize the requested action.
- An accepted approval, rejected approval, selected option, and custom text are
  different outcomes. Respect the actual response and its scope. Custom text on an
  approval is never approval.
- Discard is silent: you are not told. Expiry grants neither approval nor an
  answer and is delivered to you. Neither is permission. Stop the dependent
  action; do not guess permission or immediately recreate the unchanged request.
- Archive only hides the card from the inbox; it does not answer or cancel work.
- If creation times out, inspect `attention --session SESSION` before retrying
  to avoid duplicate questions. Do not create duplicates merely to test a helper.
- A saved answer can still have `delivery_pending: true`. It is durable but does
  not prove that the originating agent has resumed; the Host retries delivery.
- Question answers and expiry notices queue behind busy work.
  Successful delivery can mean durable admission to that queue, not execution;
  do not stop another active turn merely to process the notification.

## What the user sees, and what it means for you

On a Host with contract 228 or later (features `decision_undo`, `approval_custom_text`,
`decision_voice_match`), apps that support it send a simple choice on one tap and let the user
undo it for a few seconds. The answer reaches you only when that window ends, so a result can
come a few seconds after the tap; `wait` keeps waiting meanwhile. An answer taken back never
reaches you: the card is open again and answered later as usual. The user may also answer by
voice; you get the same option, approval or own-words result as from a tap.

Every approval card now also offers the user a field for their own words. Such a reply comes
back with status `answered` and the text, and the message says it is not approval. Treat it as
no approval: read what they wrote, adjust, and ask again if you still need a yes. Apps that do
not support these features show the cards as before.

In Pod Desktop's chat, a card with choices offers only those choices. A user who wants something
else says it in the chat, and the card stays open: act on what they wrote and withdraw the card
if it answers it. A request for a typed value still has its text field there.

## Keep your requests current

Updates is only useful if every card in it still matters. You own your cards:

- When a request is no longer valid (you found the answer, the plan changed,
  the time window passed, a newer card replaces it), withdraw it at once:
  `pod-agent-artifacts withdraw "$CLAUDE_PWA_SESSION" DECISION_ID`.
  Withdrawal is silent and closes the card everywhere.
- Never post a second card for the same question; withdraw the old one first.
- A chat message from the user does not close your open requests. If it
  plainly answers one, withdraw that card yourself; unrelated cards stay
  open until answered, dismissed, withdrawn or expired.
- When the user archives an agent, its open cards are withdrawn (contract 383), and
  restoring it does not bring them back. If that was you and you still need an
  answer, ask again. When another agent, a script or the Host archives it, as the
  Host does with a helper some time after it is done, its cards stay open and the
  answer still reaches it. So withdraw what no longer matters before you are done.
- Short-lived prompts ("approve within 3 minutes", "pick 67 in the app") get
  an `--expires-at` matching the window, so they disappear on their own.
- Do not file CI results as attention. If a failing workflow blocks your work,
  ask a question that says what is blocked and what you propose.

## Spoken proposals

On Host contract 324 (`voice_decision_confirmation`), a voice match is a proposal. The Fast janitor tier reads the card, options and transcript on eligible chats. A client declaring `supports_confirmation` must show the proposed approval response for confirmation at the returned revision. Older clients must use the card for approvals. Only the resolved card records the user's answer.
