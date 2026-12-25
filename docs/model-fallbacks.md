# Model retry for background calls

**Conversation agents never switch provider.** When an agent's account runs out
of usage, its turn ends with the provider's own message and the agent keeps its
persona, native session, voice and model until the quota resets. Clarp does not
start a different model behind the agent's back: a switch would carry none of
the native conversation and the agent would answer without its history.

What still retries is a *background* question that carries no conversation: the
message delegator's, which places a message you spoke without naming an agent.
It is one read-only call (`server-rs/crates/clarp-host/src/router.rs`, through
`model_fallbacks::execute`). When it fails because the **provider** failed, it is
asked once of each next model of the chain, then the app asks you which agent
was meant.

## What counts as a provider failure

A usage limit, a connection that failed, a timeout, a program that could not be
started or ended badly, and an answer that is not one. A refusal (permission
denied, approval required, configuration changed) is never retried on another
model. A tool that cannot be asked read-only is passed over without being
started.

## Where the chain comes from

Only from the global Janitor model policy (`/janitor-policy`, the Janitor models
screen). A delegator that does not inherit the policy, and every conversation
agent, stays on its own model. Where every tool in the chain is one that cannot
be asked read-only, another of the Host's tools is asked, as for a delegator that
is set to such a tool itself.

A policy that changes while a model is being asked ends that request: its answer
is thrown away and the app asks you instead.

## Once-only receipts

Each retry keeps a `model-fallback-attempt` receipt before it runs, so a restart
or a duplicated request cannot make the same retry twice. A message that arrives
while the delegator is at another one is asked of the first model only.

## History

Earlier releases let any agent carry a per-agent fallback chain (endpoint
`/agent-fallbacks`, table `agent_model_fallbacks`) that ran a failed turn on a
different provider. That was removed; schema version 101 drops the table and
the endpoint no longer exists, so an old app calling it gets a plain 404.
Conversation history that already contains a `Clarp fallback context` block is
still hidden from the chat by the transcript importer.

## Verifying background retry

The Host test `inherited_models_retry_only_the_isolated_question_and_record_the_actual_model`
goes through all of the above with stand-in tools.
