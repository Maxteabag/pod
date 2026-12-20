"""Check the Desktop callback ABI against Slint and the Rust binding sites."""
from pathlib import Path
import collections
import re

APP = Path(__file__).resolve().parents[2] / "slint-app"
SRC = APP / "src"
ABI = SRC / "control" / "callbacks.txt"

def declarations():
    for path in sorted((APP / 'ui').rglob('*.slint')):
        # Remove quoted text before comments so URLs cannot hide declarations.
        source = re.sub(r'"(?:\\.|[^"\\])*"|/\*.*?\*/|//[^\n]*', '', path.read_text(), flags=re.S)
        chunks = re.split(r'\b(global|component)\s+([\w-]+)([^{}]*)\{', source)
        for kind, owner, base, body in zip(chunks[1::4], chunks[2::4], chunks[3::4], chunks[4::4]):
            parsed = 0
            for match in re.finditer(r'\b(pure\s+)?callback\s+([\w-]+)\s*(?:\(([^)]*)\)\s*(?:->\s*([\w\[\]-]+))?|<=>[^;]*)\s*;', body):
                parsed += 1
                pure, name, args, ret = match.groups()
                if not pure:
                    yield (kind == 'global' or 'inherits Window' in base, owner, name.replace('-', '_'), (args or '').replace(' ', '').replace('\n',''), ret or 'void')
            if parsed != len(re.findall(r'\bcallback\s+[\w-]+', body)):
                raise AssertionError(f"{path}: unsupported callback syntax in {owner}")


def compare(expected, actual, label):
    missing = collections.Counter(expected) - collections.Counter(actual)
    extra = collections.Counter(actual) - collections.Counter(expected)
    if missing or extra:
        raise AssertionError(f"{label}: missing {missing}, unexpected {extra}")


def audit():
    rows = sorted(declarations())
    public = [f"{o} {n} {r} {a or '-'}" for exposed, o, n, a, r in rows if exposed]
    compare(public, ABI.read_text().splitlines(), "Slint command bindings")
    local = [f"{o}.{n} {a or '-'} {r}" for exposed, o, n, a, r in rows if not exposed]
    routes = [line.rsplit(" ", 1) for line in ABI.with_name("forwarding.txt").read_text().splitlines()]
    compare(local, [source for source, _ in routes], "component forwarding")
    names = collections.Counter(n for public, _, n, _, _ in rows if public)
    sites = []
    for path in SRC.rglob("*.rs"):
        if "e2e" in path.parts or "check" in path.parts:
            continue
        source = path.read_text()
        # The dictation state machine has an unrelated state.on_cancel().
        source = source.replace(".state.on_cancel(", "(")
        for prefix, name in re.findall(r"\.\s*(on|bind)_(\w+)\s*\(", source):
            if name in names:
                if prefix == "on":
                    raise AssertionError(f"{path}: direct Slint callback {name}")
                sites.append(name)
        if path.name != 'registry.rs' and re.search(r'\bdispatch::run\s*\(', source):
            raise AssertionError(f"{path}: direct shortcut dispatcher call")
    compare(names, sites, "Rust bindings")
    registry = ABI.with_name("registry.rs").read_text()
    variants = re.search(r"enum DesktopCommand\s*\{([^}]+)\}", registry)[1]
    compare(["Callback(usize)", "Shortcut", "$($variant", ")*"],
            [part.strip() for part in variants.split(",")], "DesktopCommand enum")
    declared = re.findall(r'^\s*(\w+) "([\w.]+)" "[^"]*";', registry, re.M)
    executors = registry.split("pub(super) fn execute(")[1] + ABI.with_name("actions.rs").read_text()
    for variant, command in declared:
        if not re.search(rf"\b{variant}\b", executors):
            raise AssertionError(f"no executor for {command}")
    print(f"{len(public)} bound callbacks, {len(local)} component routes, {len(declared)} named commands")


if __name__ == "__main__":
    audit()
