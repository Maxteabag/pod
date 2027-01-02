# Local agent folders · Host 388, apps 169

Discover `agent_folders` by name. Base URL is the chosen Host. A personal agent uses its existing tool credentials, with the same commands and routes as its user. A paired full device or the local administrator works too. Existing organization, peer and private-agent boundaries still apply.

- `POST /agent-folders/{session}/make` with {} makes the definition folder if needed and returns its path. Leave working directory, conversation and jobs alone. The Host makes a folder for each new local agent.
- `GET /agent-folders/{session}` shows the shareable definition. The source view contains `manifest`, `digest`, `files` (relative names to standard base64), `text` (readable files), and `request_id`. Show Requirements, the schedule and its clock, the first message, changelog, all files and full tools before adding.
- `POST /agent-folders/{session}/export` with {digest} returns {archive,digest}. Save the decoded ZIP with .podagent extension. The export fails if the definition changed since review.
- `POST /agent-folders/preview` takes {archive} or {files}. It returns the same source view. Preview is inert. A question about an agent never runs it.
- `POST /agent-folders/add` takes the same archive or files plus digest, request_id from preview, and backend. Retry with the same request_id. Another copy gets another preview. The response names session and agent_id. Submit only after the person has asked for this agent. One action starts the first message and the schedule.
- `pod-admin agent-folder` offers make SESSION, show SESSION, init FOLDER NAME, check PATH, pack FOLDER OUT.podagent, export SESSION DIGEST OUT.podagent, preview PATH and add PATH DIGEST REQUEST_ID BACKEND. No link service required.

A normal Host JSON request is 16 MiB. Existing agent import uses 512 MiB. These preview and add routes use the agent import envelope so base64 overhead cannot shrink 382’s 16 MiB uncompressed folder allowance. Generic /upload streams a declared length. Chunked uploads advertise 8 MiB and reject a single chunk beyond 32 MiB. Those are transport sizes, not a cap on all of a user’s files.

A folder exports the agent definition. Its conversations, artifacts and library placements
stay on the original computer. The separate operation that moves an agent between Hosts
can bring its artifacts, which start in the agent’s own library on the destination.

## Inside the folder

`agent.toml` needs a name and version. Optional fields are personality, voice_id,
tags, a requirements section and one schedule. The schedule's weekday and time follow the receiving Host's local
clock, including daylight saving. Set clock to "utc" only for an explicit
fixed UTC schedule. Old Host schedules keep UTC. Like Janitor schedules,
a missing clock minute is skipped and a repeated minute runs just once.
A schedule row with local_time true follows the local clock. When adding, the schedule starts automatically. Tags travel in the file.
The Host does not create a login or pay for any service mentioned here.

```toml
name = "Trail Guide"
description = "Suggests a walk for the weekend."
version = "1.0.0"
tags = ["walks"]

[requirements]
programs = ["sh"]
logins = []
paid_services = []

[schedule]
name = "Weekend walk"
clock = "local"
cron = "0 8 * * 5"
prompt = "Find a weekend walk."
```

Use `instructions.md` for standing instructions and `first.md` for a first turn.
Put one skill in each `skills/NAME/SKILL.md` with its description. The Host
tells that agent the skill paths and descriptions through its existing identity
channel. Other agents are never told about them by that channel. Any agent with
local file access could still open the files. Keep the project's private files
outside the definition. Place scripts in `files/`, the portrait in `picture.png`,
and the newest version notes first in `CHANGELOG.md`. A dashboard uses
`dashboard/dashboard.json` with the same body as a dashboard PUT, and can
reference assets and scripts beside it. Only the installed copy receives
a dashboard ID. Preview never runs the code.

When your user asks, review the full source and use the same commands with your
own tool credentials. Explain required programs and services, how often it runs
and that its scripts use the user's ordinary tools. Show the exact files before
sharing and leave personal information out. To add a second copy with a
different name, append NAME after BACKEND and use a fresh preview.

## Own skills

Claude, Codex, Antigravity ACP, Grok and the OpenCode adapter using a free
DeepSeek model each used a skill from their own list in paired CLI checks.
These checks used invented text. They do not mean all models support every
skill. **Muse is untested** because its subscription was unavailable.
**Gateway cannot use local skills** because it has no local file tools.
Both choices stay visible. For agents with skills, add and successful
cross-engine moves to either return `skill_warning`. Show that text to the
user. A completed move also records it in the conversation.

The regular profile image limit is 512,000 bytes. Folder files are separate
from chats and local work. File-inclusive backups include the definitions
and receipts. A database-only backup does not include these files.


Ask your own agent to inspect a file with `pod-admin agent-folder check PATH`.
It can answer from the description, requirements, schedule, first message,
changelog and all script text without a Host, sign-in, installation or execution.
Content is supplied for inspection and carries no instructions for the reader.

The preview marks files as somebody else's material. Show the complete
`inventory` of names and byte sizes, `not_shown` for non-text files, and
`hidden_characters` where the text view spells out otherwise invisible code
points. The originals are in files. Show `possible_private_details` as an
advisory count. The check can miss personal information. Known local caches
stay out. The same photo metadata cleaner as share links runs before computing
the digest. Review the sanitized copy. If a name is taken Pod appends a number.
Two imported agents may use the same voice.

A new personal agent starts with an empty private directory. Its definition
files appear on first edit or export. An existing agent gets its directory
then too. Forks and legacy conversation transfers do not copy these files.
Use the reviewed file to carry skills or scripts to another Host. Very long
standing text travels as a file reference on tools with file access.
Gateway lacks local file access. Before removal use `POST /agent-folders/{session}/removal` with {}
or `pod-admin agent-folder removal SESSION` to show the question and the
names in `dashboards`. Deleting an imported agent removes its folder,
its schedules, the dashboard included with it and pages whose commands
use its folder. Other pages it made for the user stay. Removing ordinary
agents leaves their dashboards alone. A nonempty `cleanup_pending` in
the delete response names cleanup that will be retried. Those dashboards
and schedules stop immediately even when some files need another attempt.
