"""Refresh the offline copy in the standalone pod-ctl executable."""
import json
from pathlib import Path

root = Path(__file__).resolve().parents[2]
catalog = root / "org-rs/crates/org-server/src/usage/compliance/guidance.json"
cli = root / "scripts/pod-ctl"
start = "return json.loads(r'''"
end = "''')"
before, rest = cli.read_text().split(start, 1)
_, after = rest.split(end, 1)
rows = json.loads(catalog.read_text())
# One record per line keeps generated diffs local.
body = ",\n".join(json.dumps(key) + ": " + json.dumps(row, ensure_ascii=False) for key, row in rows.items())
assert "'''" not in body
cli.write_text(before + start + "{\n" + body + "\n}" + end + after)
