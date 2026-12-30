#!/usr/bin/env python3
"""Idempotently merge MyPulse Claude Code hooks into a settings.json file.

Usage: python3 integrations/claude-code/merge_hooks.py [settings.json] [--objective TEXT]
Default target: .claude/settings.json
"""
import json
import shutil
import sys
from pathlib import Path

EVENTS = ["SessionStart", "SessionEnd", "UserPromptSubmit", "Stop"]


def main() -> int:
    args = sys.argv[1:]
    objective = None
    if "--objective" in args:
        i = args.index("--objective")
        objective = args[i + 1]
        del args[i:i + 2]
    target = Path(args[0]) if args else Path(".claude/settings.json")
    command = "mypulse hook claude-code"
    if objective:
        command += f' --objective "{objective}"'
    data = {}
    if target.exists():
        shutil.copy2(target, target.with_suffix(target.suffix + ".bak"))
        data = json.loads(target.read_text())
    hooks = data.setdefault("hooks", {})
    changed = False
    for event in EVENTS:
        entries = hooks.setdefault(event, [])
        exists = any(
            h.get("command") == command
            for entry in entries
            for h in entry.get("hooks", [])
            if isinstance(h, dict)
        )
        if not exists:
            entries.append({"hooks": [{"type": "command", "command": command}]})
            changed = True
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(json.dumps(data, indent=2) + "\n")
    print(f"{'updated' if changed else 'already configured'}: {target}")
    if target.with_suffix(target.suffix + ".bak").exists():
        print(f"backup: {target}.bak")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
