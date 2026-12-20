#!/usr/bin/env python3
"""Two synthetic seats. No credentials, resets, or access to the machine default."""

import json
import sys
from pathlib import Path

action = sys.argv[1]
root = Path.home()
active = root / "switched"
if action in ("list", "codex"):
    print(
        json.dumps(
            {
                "accounts": []
                if action == "codex"
                else [
                    {
                        "alias": name,
                        "is_active": active.exists() == (name == "backup"),
                        "usage": {"used_5h": used, "used_7d": used},
                    }
                    for name, used in [("current", 0.99), ("backup", 0.1)]
                ]
            }
        )
    )
elif sys.argv[1:3] == ["switch", "backup"]:
    active.touch(exist_ok=False)
    print('{"switched":true}')
else:
    sys.exit(2)
