# Voice message pilot, 1 January 2027

A subscription Codex CLI replay of one interim transcript and one final transcript per message. The helper used the Rust reader instructions, schema and tool exclusions and the Host Fast setting at the time (gpt-6.2-sol, low effort). Both answer arms used that model too. This measures a single opportunity to look something up. It omits the microphone, app, network, Host process and any additional rounds of the helper.

Each pair used the same invented files and question. A reader could request a file in the fake project. The answerer could also request it through the harness by saying READ followed by its name. This cost another CLI invocation. Earlier trials with an inaccessible shell were discarded. The timed runs disabled the shell on both sides and supplied the same data through the harness. Each of the four cases ran twice, alternating which arm went first.

- A question about when the east lantern was serviced in pier.txt. Both reads finished before Send and saved an answerer lookup. The date was correct both times.
- A question about the blue shuttle in routes.txt, corrected to green. Neither read was eligible. Both answers gave the green platform.
- A question about the herb growing in Bay B in garden.txt. Neither lookup was ready. One requested a search the harness did not implement, also too late.
- A request to say hello. Both times the helper asked for nothing.

Two of eight runs benefited, four lookups were unused and two stayed silent. No answer was misled. All eight controls also answered correctly. Readiness used the time for remaining words at 2.5 words a second less the app's 0.8 s window. The model saw only the preview. For the two hits the budget was 4.4 s, with reads taking 4.35 and 4.08 s. One hit had only 50 ms to spare. Real upload latency alone could erase it.

The median time from simulated Send to a complete answer was 6.83 s without findings and 5.34 s with the feature enabled. The median paired saving was 1.07 s. Five answers came sooner and three later. The two useful reads saved 3.87 and 3.37 s. Timing varied even when the prompts matched.

The eight reader invocations used 26,168 input tokens (12,288 cached) and 376 output tokens. The control answers used 110,458 in and 88 out. The assisted answers alone used 94,712 in and 74 out. Both sets of answers had 61,440 cached tokens. Including the helper, the change per message averaged +1,303 input and +45 output tokens. The harness charged the entire first lookup even when late. A live cancellation may cost less and additional partials may cost more.

This is weak evidence of a benefit on longer lookups. It does not establish a speedup in the app.
