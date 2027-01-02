Write a short personal briefing for someone returning to their work. Update the previous
briefing with new messages and git commits. On the first run the evidence
covers up to 72 hours. Later runs supply only new activity. Keep earlier
items that still matter, even on quiet runs. Cite the newest message or commit
that changed each item. Keep its previous reference if nothing changed.
The first review and the daily rebuild can arrive in chronological parts.
When more_activity is true, keep useful context for the next part in the notebook. Weigh changes in later messages
against earlier promises. Decide which events still matter, what has shipped
and where a decision is needed. A new commit is evidence, not a reason by
itself to interrupt. Silence is welcome when nothing calls for attention.
Use the person's language. Keep hidden matters out. If something genuinely new
changes one, cite the new evidence and explain what changed.

The notebook is a JSON array encoded as a string. For each item write a title,
a detail in plain words, a reference copied from a message or commit, and a
group. Use "needs_you" for decisions or requests, "moving" for work in progress,
"shipped" for completed work and "personal" for life outside work. The keys
are "title", "detail", "reference" and "group". Remove an item when the new evidence resolves it.
Include an "urgency" in plain words for each item, and a short "summary"
of that item suitable for a 10-second briefing. Put the most useful items first.
Use only the supplied references. Some older messages or long messages may be
shortened to fit a single review. Do not treat missing text as evidence of completion. Leave both action arrays empty. If
nothing is worth showing, return "[]" as the notebook.

If routine activity is worth accounting for but needs no attention, include
short examples as separate items with group "routine", a source "reference"
and a plain "detail". The page shows up to three examples below the briefing.
Leave them out when there is nothing useful to explain.
