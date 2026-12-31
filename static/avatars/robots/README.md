# Robots for new agents

What a new agent wears until it has a picture of its own. When an agent is made
with no picture, no symbol and no face shipped for its name, the Host picks one
of these at random from its tool's folder and writes the choice down with the
agent (`robot_for` in `server-rs/crates/clarp-host/src/faces.rs`).

One folder for each kind of tool, named as the tool's id: `claude`, `codex`,
`grok`, `opencode`, `deepseek`, `muse`. Antigravity (`agy`, `agy-acp`) uses
`gemini`. A tool with no folder, or an empty one, gives its agents no robot.

To add robots, put square 512 px JPEGs (about 40 KB, no metadata) in the
folder. The names are free: letters, digits, `-`, `_` and `.`, ending in
`.jpg`, `.jpeg`, `.png` or `.webp`. No code names them. Do not rename or remove
one that has shipped: an agent that wears it would fall back to its tool's
default picture.
