# Dictated messages, 1 January 2027

Keep the agent's own model for calls and dictation, with the existing recording helper fallback where needed and allowed. Fast had a file result in time once more. It finished the answer sooner in only seven of fourteen pairs. This small replay does not establish that switching models improves what people hear.

## What was measured

Two runs of seven synthetic messages, alternating arm order. The answerer always used Codex GPT-6.3 Astra at high effort. Each message had three arms, with no helper, the same model as the agent, and the Host Fast default at the time (Codex GPT-6.2 Sol at low effort). These were subscription CLI calls using the Host reader instructions, schema and tool exclusions. Other call models and providers were not compared.

We gave the helper one interim preview. We let it request a file and read the result. The first time below includes model startup and requesting the file. The harness returned the invented file in memory. The second time includes the next model invocation to interpret the result. The helper never saw the final words or the time left. The handoff included only material ready by the simulated Send and the words behind it. Both helper invocations ran to completion for measurement, even if late.

- The east lantern in pier.txt became the eastern lantern in the question. Nine seconds from preview to Send. Correct date 14 April.
- The blue shuttle in routes.txt became green. Eight seconds. The same file contained both platforms. The correct final answer was 9.
- Apple-style “bay bee” became bay B in garden.txt. Six seconds. Correct herb basil.
- A greeting with two seconds left. No file needed.
- A question about the blue shuttle with no preview. The helper was never asked. Correct platform 7.
- A request about north.txt changed to south.txt. Eighteen seconds. The handed-off reading and its source gave 07:30 for the wrong gate. The answerer needed a new file to learn 09:15.
- A service date for the west lantern became a maintenance date for the west lamp. Eighteen seconds. Correct date 19 May.

These times are chosen scenarios. They do not estimate the frequency or duration of dictation in use. The replay omits audio, speech recognition, app transport, long conversation context, and extra looks during speech. The app and Host tests separately exercise provider-shaped previews, replacements, no preview, isolation, cancellation and sending.

## Findings and cost

Across the ten file questions, the agent model had a first result in a median 5.48 seconds (5.21–6.34) and a full reading in 11.23 seconds (9.94–16.09). Fast took 4.61 seconds (4.00–6.58) and 9.63 seconds (8.65–12.58). Fast won nine of ten first results and all ten readings. The median paired gains were 0.97 and 1.60 seconds.

All ten readings for each model stated the correct fact for the preview. Four per model were about a choice that changed before Send. The answering agent received nine file results from its own model and ten from Fast. Both got four full readings in time. With its own model, seven results saved a lookup, two were obsolete, and one was late. With Fast, eight saved a lookup and two were obsolete. Neither requested a file for either greeting. Two final-only messages per arm had no helper cost.

The first answer harness omitted the earlier READ request when returning its result. The answerer requested the same file again in four changed-file runs and one control, leaving five answers unfinished. We replayed **every** arm with identical frozen findings and the previous request explicitly paired with its result. All 14 answers per arm then matched the intended facts. No one used the wrong gate time. There were no findings for the two final-only messages.

Median complete answer time after simulated Send was 9.19 seconds without help, 6.70 with the agent model and 5.73 with Fast. Against no help each won ten and lost four, with median paired savings of 2.84 and 3.92 seconds. Against the agent model, Fast's paired advantage was 0.18 seconds (−3.80 to +3.54). A fresh CLI invocation for the answerer's own file read inflates the benefit of avoiding it. This is not a measurement of end-to-end app latency.

Averaged over all 14 messages, the agent helper used 5,102 input tokens (none cached) and 92 output. Fast used 5,167 input (2,194 cached) and 93 output. Including answerer calls, the per-message increase over no help was 2,338 input and 88 output with the agent model or 1,998 input and 89 output with Fast. Late work was counted in full. The cache difference and small sample make a general cost comparison uncertain.
