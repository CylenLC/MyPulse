#!/usr/bin/env python3
"""Sync the shared Live Flow renderer to Web Dashboard and Tauri Desktop.

Single source of truth:
  shared/live-flow/flow-graph.js
  shared/live-flow/flow-graph.css

Usage:
  python3 scripts/sync_live_flow.py                 # sync this repo + sibling desktop worktree
  python3 scripts/sync_live_flow.py --check         # verify all targets match (exit 1 if drift)
  python3 scripts/sync_live_flow.py --target /path/to/worktree   # sync a specific repo root

CSS is injected between BEGIN/END markers in each app's stylesheet, replacing any
legacy fg-* block when run for the first time.
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

BEGIN = "/* BEGIN shared live-flow (synced by scripts/sync_live_flow.py) */"
END = "/* END shared live-flow */"

JS_TARGETS = [
    "crates/mypulse-server/static/js/flow-graph.js",
    "crates/mypulse-desktop/ui/js/flow-graph.js",
]
TOKENS_TARGETS = [
    "crates/mypulse-server/static/tokens.css",
    "crates/mypulse-desktop/ui/css/tokens.css",
]
CSS_TARGETS = [
    "crates/mypulse-server/static/app.css",
    "crates/mypulse-desktop/ui/css/app.css",
]


def inject_css(existing: str, new_block: str) -> str:
    if BEGIN in existing and END in existing:
        start = existing.index(BEGIN)
        end = existing.index(END) + len(END)
        return existing[:start] + BEGIN + "\n" + new_block.strip() + "\n" + END + existing[end:]

    block = BEGIN + "\n" + new_block.strip() + "\n" + END + "\n"
    lines = existing.splitlines(keepends=True)
    start = None
    for i, ln in enumerate(lines):
        if re.match(r"^\.fg-root\s*\{", ln):
            start = i
            break
    if start is None:
        return existing.rstrip() + "\n\n" + block

    # Walk up over at most one adjacent comment header that is immediately above .fg-root.
    s = start
    prev = lines[s - 1].strip() if s > 0 else ""
    if prev.startswith("/*") and "flow" in prev.lower():
        s -= 1
        if s > 0 and lines[s - 1].strip().startswith("/* ---"):
            s -= 1

    # Find end: first line after start that begins a non-fg CSS rule.
    e = start
    in_rule = False
    while e < len(lines):
        ln = lines[e]
        st = ln.strip()
        if not ln.startswith((" ", "\t")) and st:
            if not (st.startswith(".fg") or st.startswith("html[data-theme") or st.startswith("/*") or st.startswith("*")):
                if not in_rule or "{" in st:
                    break
        if "{" in ln:
            in_rule = True
        if "}" in ln:
            in_rule = False
        e += 1
    return "".join(lines[:s]).rstrip() + "\n\n" + block + "\n" + "".join(lines[e:]).lstrip("\n")


def sync(root: Path, check: bool, js_src: str, css_src: str, tokens_src: str) -> list[str]:
    problems: list[str] = []
    for rel in TOKENS_TARGETS:
        dest = root / rel
        if not dest.parent.exists():
            continue
        if check:
            if not dest.exists() or dest.read_text(encoding="utf-8") != tokens_src:
                problems.append(f"{root.name}: tokens drift in {rel}")
        else:
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(tokens_src, encoding="utf-8")
    for rel in JS_TARGETS:
        dest = root / rel
        if not dest.parent.exists():
            continue
        if check:
            if not dest.exists() or dest.read_text(encoding="utf-8") != js_src:
                problems.append(f"{root.name}: JS drift in {rel}")
        else:
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_text(js_src, encoding="utf-8")
    for rel in CSS_TARGETS:
        dest = root / rel
        # Explicit mapping: css/app.css -> js/flow-graph.js in the same app folder
        # (a plain replace("app.css", ...) produced "css/js/..." and skipped CSS sync).
        js_rel = rel.replace("css/app.css", "js/flow-graph.js")
        if not dest.exists():
            continue
        if not (root / js_rel).exists():
            raise FileNotFoundError(f"missing renderer {root / js_rel} for stylesheet {dest}")
        if check:
            text = dest.read_text(encoding="utf-8")
            if BEGIN not in text or css_src.strip() not in text:
                problems.append(f"{root.name}: CSS drift in {rel}")
        else:
            updated = inject_css(dest.read_text(encoding="utf-8"), css_src)
            dest.write_text(updated, encoding="utf-8")
    return problems


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="verify shared components are identical")
    parser.add_argument("--target", action="append", type=Path, default=None, help="additional repo root to sync")
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent)
    args = parser.parse_args()

    roots: list[Path] = [args.repo_root.resolve()]
    if args.target:
        roots.extend(t.resolve() for t in args.target)
    else:
        sibling_desktop = args.repo_root.resolve().parent / "MyPulse-desktop"
        if sibling_desktop.exists() and sibling_desktop != roots[0]:
            roots.append(sibling_desktop)

    js_src = (args.repo_root.resolve() / "shared/live-flow/flow-graph.js").read_text(encoding="utf-8")
    css_src = (args.repo_root.resolve() / "shared/live-flow/flow-graph.css").read_text(encoding="utf-8")
    tokens_src = (args.repo_root.resolve() / "shared/live-flow/tokens.css").read_text(encoding="utf-8")
    problems: list[str] = []
    for r in roots:
        problems.extend(sync(r, args.check, js_src, css_src, tokens_src))
    if args.check:
        if problems:
            print("\n".join(problems), file=sys.stderr)
            return 1
        print("shared live-flow components are in sync across all targets")
        return 0
    print("synced shared live-flow to: " + ", ".join(str(r) for r in roots))
    return 0


if __name__ == "__main__":
    sys.exit(main())
