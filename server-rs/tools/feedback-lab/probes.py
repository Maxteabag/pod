"""Insert or remove the lab's timing points for a disposable build only."""
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2] / 'crates/clarp-host/src'
CLOCK = 'std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()'


def marker(kind, session):
    return ('if ' + session + '.starts_with("feedback-") { eprintln!("LAB {} '
            + kind + ' {}", ' + session + ', ' + CLOCK + '); }')


anchors = [
    ('edge/commands/mod.rs', '    let mut made = match made_by(&app, &principal, presented, &headers, &request).await {',
     '    ' + marker('send', 'request.session') + '\n', ''),
    ('agent/replies.rs', '    hub.publish(state, now);', '',
     '\n    if status.live.is_some() { ' + marker('busy', 'record.session') + ' }'),
    ('agent/lifecycle/spool.rs', '                .show(event, now, trace.zip(view.working.as_ref()));',
     '', '\n            if lab_running { ' + marker('live', 'self.setup.record.session') + ' }'),
    ('agent/lifecycle/spool.rs', '        for event in actor.take_shown(now) {', '',
     '\n            let lab_running = event["ops"].as_array().is_some_and(|ops| ops.iter().any(|op| op["op"] == "turn" && op["turn"]["status"] == "running"));')
]

if len(sys.argv) != 2 or sys.argv[1] not in ('add', 'remove'):
    raise SystemExit("usage: probes.py add|remove")
files = {}
for file, anchor, before, after in anchors:
    path = ROOT / file
    source = files.setdefault(path, path.read_text())
    old, new = anchor, before + anchor + after
    if sys.argv[1] == 'remove':
        old, new = new, old
    if source.count(old) != 1 or new in source and sys.argv[1] == 'add':
        raise SystemExit(f'Unexpected source at {file}: {anchor}')
    files[path] = source.replace(old, new)
for path, content in files.items():
    path.write_text(content)
