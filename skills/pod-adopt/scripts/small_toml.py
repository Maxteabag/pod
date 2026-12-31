"""Reads the plain TOML of Pod's own configuration on a Python without tomllib (before 3.11).

Tables, and keys with a string, a whole number or a boolean. A value of another kind (a list, a
date, a text over several lines) is left out, not guessed at. Lines that are no TOML are refused.
"""

import json
import re


class TOMLDecodeError(ValueError):
    pass


_NAME = r"""(?:[A-Za-z0-9_-]+|"(?:[^"\\]|\\.)*"|'[^']*')"""
_PATH = rf"{_NAME}(?:\s*\.\s*{_NAME})*"
_TABLE = re.compile(rf"\[\s*({_PATH})\s*\]\s*(?:#.*)?")
_TABLES = re.compile(rf"\[\[\s*{_PATH}\s*\]\]\s*(?:#.*)?")
_PAIR = re.compile(rf"({_PATH})\s*=\s*(.+)")
_VALUE = re.compile(r"""("(?:[^"\\]|\\.)*"|'[^']*'|[+-]?\d+(?:_\d+)*|true|false)\s*(?:#.*)?""")
_QUOTED = re.compile(r'''"(?:[^"\\]|\\.)*"|'[^']*'|#.*''')


def _plain(word):
    if word[0] == "'":
        return word[1:-1]
    return json.loads(word) if word[0] == '"' else word


def _names(path):
    return [_plain(name) for name in re.findall(_NAME, path)]


def _inside(table, names):
    for name in names:
        table = table.setdefault(name, {})
        if not isinstance(table, dict):
            raise TOMLDecodeError(f"{name} is a value and a table")
    return table


def loads(text):
    whole = {}
    table = whole
    lines = iter(text.splitlines())
    for number, raw in enumerate(lines, 1):
        line = raw.strip()
        if not line or line[0] == "#":
            continue
        try:
            if found := _TABLE.fullmatch(line):
                table = _inside(whole, _names(found[1]))
                continue
            if _TABLES.fullmatch(line):
                table = {}  # a list of tables is left out
                continue
            found = _PAIR.fullmatch(line)
            if not found:
                raise TOMLDecodeError(f"not TOML near line {number}")
            *path, key = _names(found[1])
            said = found[2]
            value = _VALUE.fullmatch(said)
            if value and value[1][0] in "\"'":
                _inside(table, path)[key] = _plain(value[1])
            elif value:
                word = value[1]
                _inside(table, path)[key] = word == "true" if word in ("true", "false") else int(word)
            else:
                _pass_over(said, lines)
        except json.JSONDecodeError:
            continue  # an escape only TOML has: left out
    return whole


def _pass_over(said, lines):
    """Goes past the lines a value this does not read takes."""
    for quotes in ('"""', "'''"):
        if said.startswith(quotes):
            rest = said[3:]
            while quotes not in rest:
                rest = next(lines, None)
                if rest is None:
                    raise TOMLDecodeError("a text without its end")
            return
    depth = 0
    while said is not None:
        bare = _QUOTED.sub("", said)
        depth += sum(map(bare.count, "[{")) - sum(map(bare.count, "]}"))
        if depth <= 0:
            return
        said = next(lines, None)
    raise TOMLDecodeError("a list without its end")
