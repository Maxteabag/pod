"""Takes the names a transcription should know from the chat that is open."""

import re

TURNS = 10


def pull(turns):
    """The capitalised words of the last ten turns, newest first, each once. No model is asked."""
    names = []
    for turn in reversed(turns[-TURNS:]):
        for word in re.findall(r"\b[A-ZÆØÅ][\wæøå-]+", turn):
            if word not in names:
                names.append(word)
    return names[:40]
