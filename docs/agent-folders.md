# Local agent folders · Host 388, apps 169

Discover `agent_folders` by name. Base URL is the chosen Host. A personal agent uses its existing tool credentials, with the same commands and routes as its user. A paired full device or the local administrator works too. Existing organization, peer and private-agent boundaries still apply.

- `POST /agent-folders/{session}/make` with {} makes the definition folder if needed and returns its path. Leave working directory, conversation and jobs alone. The Host makes a folder for each new local agent.
- `GET /agent-folders/{session}` shows the shareable definition. The source view contains `manifest`, `digest`, `files` (relative names to standard base64), `text` (readable files), and `request_id`. Show Requirements, the UTC schedule, the first message, changelog, all files and full tools before adding.
- `POST /agent-folders/{session}/export` with {digest} returns {archive,digest}. Save the decoded ZIP with .podagent extension. The export fails if the definition changed since review.
- `POST /agent-folders/preview` takes {archive} or {files}. It returns the same source view. Preview is inert. A question about an agent never runs it.
- `POST /agent-folders/add` takes the same archive or files plus digest, request_id from preview, and backend. Retry with the same request_id. Another copy gets another preview. The response names session and agent_id. Submit only after the person has asked for this agent. One action starts the first message and the schedule.
- `pod-admin agent-folder` offers make SESSION, show SESSION, init FOLDER NAME, check PATH, pack FOLDER OUT.podagent, export SESSION DIGEST OUT.podagent, preview PATH and add PATH DIGEST REQUEST_ID BACKEND. No link service required.

A normal Host JSON request is 16 MiB. Existing agent import uses 512 MiB. These preview and add routes use the agent import envelope so base64 overhead cannot shrink 382’s 16 MiB uncompressed folder allowance. Generic /upload streams a declared length. Chunked uploads advertise 8 MiB and reject a single chunk beyond 32 MiB. Those are transport sizes, not a cap on all of a user’s files.
