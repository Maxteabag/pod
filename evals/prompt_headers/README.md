# Prompt headers

Whether an agent still keeps the rules of Conversation view and of hidden turns when the Host tells
them in full once in a tool's session and by one line after that (`clarp-kernel/src/chat_view.rs`,
`hidden_coordination.rs`; when it does so: `clarp-actor/src/turn_run`).

```bash
python3 evals/prompt_headers/run_chat.py --arm once    # as the Host does it
python3 evals/prompt_headers/run_chat.py --arm full    # the whole rules on every turn
python3 evals/prompt_headers/run_chat.py --arm never   # the control: it must fail tell and handoff
```

- **Real:** the texts, read from the source, and Claude Code with its model.
- **Not real:** the project, the other agent, and the Pod tools, which only write down their call.
- Each run is one session of 14 messages, 13 of them checked by what the agent ran, not by its words.
- It runs in `bwrap`, without the Pod tools, skills and settings of the machine. Keep it so: agents of
  a run without it made goals and jobs on the live Host.
- A wording is only shown to work if `never` fails beside it. An earlier chat that named the tools and
  the waiting times passed in every arm and showed nothing.

30 Dec 2026, `claude-opus-5-6` at low effort, arms in random order: `full` 128 of 130, `once` 130 of 130,
`never` 27 of 39. A shorter line that only said "keep yourself free: hand off what may take more than
about 5 seconds" got 87 of 91: agents ran the long command themselves in 4 of 14 cases.
