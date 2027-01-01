# Installed functions · contract 364

The owner can preview a local folder or zipped .podplugin with
`pod-admin plugin preview PATH`. `pack FOLDER OUT.podplugin` makes the file.
Use explicit administrator credentials outside a turn. Review the digest,
all files and instructions, added access and differences. The digest covers
sorted file paths and original bytes, each prefixed by a big-endian u64 length.
The same files in a folder or ZIP have the same digest. Only the manifest,
a Markdown prompt and ordinary PNG, JPEG or WebP assets are supported.
No code, command, remote source or automatic update is installed.

Use `install DIGEST REVISION` to accept the preview. Installation starts off.
Use `list`, `show ID`, `source DIGEST`, `enable ID REVISION` or
`disable ID REVISION`. Use `settings ID REVISION JSON` to patch interval_seconds,
backend, model, effort or a map under options. Use `instructions ID KEY REVISION FILE`
or `restore ID KEY REVISION` for the prompt alone. On conflict read the current
revision and review again. `update ID DIGEST REVISION` and `rollback ID DIGEST REVISION`
change only the package. Off suspends queued wakes. Removal requires
`remove ID REVISION --keep-data` or `--delete-data`. Retained data is private
until the owner explicitly reinstalls with `--reuse-data`.

## API

GET /functions and /functions/{id} combine existing modules and installed functions.
The Host assigns origin. Draw common controls once, using current_config, default_config
and the hooks. Render ordered options by type. Use display_value and “Update Pod to
change this” for unknown kinds. Use the advertised settings_route. The existing janitor configure route takes POST with expected_revision and an options map. Restore its instructions by passing default_config.prompt as options.instructions. Follow-up's
chat_exclusions picker accepts stable personal agent IDs. Use ordinary Decision cards
in the janitor's chat for a request requiring approval. A package cannot supply a form,
grant access or issue an external action. The first reader offers only notebook and
scheduled-message output.

Under /plugins, POST preview accepts files (relative names to base64 contents)
or archive (base64 ZIP). GET source/{digest} returns files and decoded text.
POST install takes digest and revision. POST {id}/update or rollback takes the same
fields. POST {id}/enable or disable takes revision. PATCH {id}/settings and
{id}/janitors/{key} take revision and changed fields. Null prompt restores the
current default. DELETE {id} requires revision and keep_data query parameters.
GET {id}/scheduled lists pending messages. DELETE {id}/scheduled/{key} requires revision.

## Follow-up

The Host uses the scheduled janitor's Deep subscription model in an empty workspace
with tools disabled. Unsupported readers fail closed. The Host filters by personal
chat, privacy, organization, exclusions, Lockdown and proactive quiet hours. It commits
the private notebook, cursors and scheduled messages together in plugins.db. A delayed
wake references an original message and quotes the model's short note. The receiving
agent decides whether it still helps. A quote cannot guarantee what an agent will say.

For a separately authorized migration pause and drain the previous reviewer. Check
the private notebook and state are in scope. While the replacement is off use
`import ID REVISION NOTEBOOK STATE --paused --allowed-only` once. Enable it only after
verifying the import. The first reading sees legacy timers. Existing timers keep
their original sender. Nothing imports them as new scheduled messages.
