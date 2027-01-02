#!/usr/bin/env python3
"""Strictly sync and verify MyPulse's shared Live Flow renderer across Web and Desktop.

Single source of truth (read from --repo-root, default: this checkout):
  shared/live-flow/flow-graph.js
  shared/live-flow/flow-graph.css
  shared/live-flow/tokens.css
  shared/live-flow/vendor/topology-beams.js

Targets per checkout role (all paths explicit — never guessed via str.replace):
  server:  crates/mypulse-server/static/{js/flow-graph.js, vendor/topology-beams.js,
                                        tokens.css, app.css}
  desktop: crates/mypulse-desktop/ui/{js/flow-graph.js, vendor/topology-beams.js,
                                     css/tokens.css, css/app.css}

Guarantees (Round 7 hardening, after the Round 4 silent-CSS-skip regression):
  - Every target in scope must exist on disk. Missing target file/directory fails
    immediately in BOTH sync and --check modes (never silently skipped).
  - CSS injection only replaces the unique BEGIN..END marker span; it never deletes
    or rewrites rules outside markers. Duplicate, missing or inverted markers fail.
  - --check verifies byte-exact equality for JS, vendor beams and tokens.css, exact
    block equality for app.css, byte-idempotency (running sync changes zero bytes),
    and ZERO orphan `.fg-*` rules or `@keyframes fg*` outside the marker block
    (including orphans inside @media blocks).
  - Consecutive sync runs are byte-identical (idempotent).
  - Without --target, also checks sibling git worktrees on live-flow visual branches
    (never touches unrelated development worktrees or divergent main checkouts).

Usage:
  python3 scripts/sync_live_flow.py                    # sync this repo (+ live-flow sibling worktrees)
  python3 scripts/sync_live_flow.py --check            # strict verification, exit 1 on any drift
  python3 scripts/sync_live_flow.py --target /path/wt  # explicit roots only (repo-root + --target)
  python3 scripts/sync_live_flow.py --target /path --scope all --check
"""
from __future__ import annotations

import argparse
import hashlib
import re
import subprocess
import sys
from pathlib import Path

BEGIN = "/* BEGIN shared live-flow (synced by scripts/sync_live_flow.py) */"
END = "/* END shared live-flow */"
BLOCK_PATTERN = re.compile(re.escape(BEGIN) + r".*?" + re.escape(END), re.S)

SOURCES = {
    "js": "shared/live-flow/flow-graph.js",
    "beams": "shared/live-flow/vendor/topology-beams.js",
    "tokens": "shared/live-flow/tokens.css",
    "css": "shared/live-flow/flow-graph.css",
}

TARGETS = {
    "server": {
        "js": "crates/mypulse-server/static/js/flow-graph.js",
        "beams": "crates/mypulse-server/static/vendor/topology-beams.js",
        "tokens": "crates/mypulse-server/static/tokens.css",
        "css": "crates/mypulse-server/static/app.css",
    },
    "desktop": {
        "js": "crates/mypulse-desktop/ui/js/flow-graph.js",
        "beams": "crates/mypulse-desktop/ui/vendor/topology-beams.js",
        "tokens": "crates/mypulse-desktop/ui/css/tokens.css",
        "css": "crates/mypulse-desktop/ui/css/app.css",
    },
}

# Automatic cross-worktree discovery is restricted to live-flow visual branches so
# unrelated development worktrees (e.g. feat/coding-activity) are never read or modified.
# Prefixes of live-flow shared-component branches eligible for sibling auto-discovery.
# "main" is deliberately excluded: git never allows two worktrees on the same branch,
# so including "main" only ever matched a divergent main checkout when running from
# an unmerged feature branch (causing false cross-branch drift or overwriting main).
LIVE_FLOW_BRANCH_PREFIXES = ("feat/live-flow", "feat/desktop-live-flow", "refactor/live-flow")

# Host-owned layout selectors that intentionally reference .fg-root outside the shared
# block (fullscreen stretch inside the Web flow card). Any other bare .fg-* selector
# outside the markers is an orphan/drift and fails --check.
ALLOWED_HOST_FG_SELECTORS = frozenset({".flow-card.fullscreen .fg-root"})


class SyncError(RuntimeError):
    """Fatal sync or verification configuration/target error."""


def canonical_block(css_src: str) -> str:
    return BEGIN + "\n" + css_src.strip() + "\n" + END


def marker_bounds(text: str, label: str = "stylesheet") -> tuple[int, int]:
    b_count = text.count(BEGIN)
    e_count = text.count(END)
    if b_count != 1 or e_count != 1:
        raise SyncError(f"{label}: marker count invalid (BEGIN={b_count}, END={e_count}; expected exactly 1 each)")
    start = text.index(BEGIN)
    end = text.index(END)
    if end < start:
        raise SyncError(f"{label}: END marker appears before BEGIN marker")
    return start, end + len(END)


def find_orphan_fg_rules(text: str) -> list[str]:
    """Return all .fg-* selectors / fg* keyframes outside BEGIN..END markers (including @media)."""
    try:
        start, end = marker_bounds(text)
        outside = text[:start] + "\n" + text[end:]
    except SyncError:
        outside = text
    # Strip CSS comments so commented-out rules never false-positive (and vice versa).
    clean = re.sub(r"/\*.*?\*/", "", outside, flags=re.S)
    problems: list[str] = []
    for m in re.finditer(r"@keyframes\s+(fg[\w-]*)", clean):
        problems.append("@keyframes " + m.group(1))
    for m in re.finditer(r"([^{}]+)\{", clean):
        selector = " ".join(m.group(1).split())
        if not selector or selector.startswith("@"):
            continue
        if re.search(r"\.fg[\w-]*", selector):
            parts = [" ".join(p.split()) for p in selector.split(",")]
            bad = [p for p in parts if p not in ALLOWED_HOST_FG_SELECTORS]
            if bad:
                problems.append(", ".join(bad))
    return sorted(set(problems))


def inject_css(existing: str, css_src: str) -> str:
    """Replace ONLY the unique marker block. Refuses duplicate/unclosed markers or markerless legacy orphans."""
    b_count = existing.count(BEGIN)
    e_count = existing.count(END)
    block = canonical_block(css_src)
    if b_count == 0 and e_count == 0:
        orphans = find_orphan_fg_rules(existing)
        if orphans:
            raise SyncError(
                "refusing first-time injection into stylesheet with legacy .fg-* rules outside markers: "
                + "; ".join(orphans[:6])
            )
        return existing.rstrip() + "\n\n" + block + "\n"
    if b_count != 1 or e_count != 1:
        raise SyncError(f"cannot inject CSS: marker count invalid (BEGIN={b_count}, END={e_count})")
    start, end = marker_bounds(existing)
    return existing[:start] + block + existing[end:]


def load_sources(repo_root: Path) -> dict[str, str]:
    sources: dict[str, str] = {}
    for key, rel in SOURCES.items():
        p = repo_root / rel
        if not p.is_file():
            raise SyncError(f"missing shared source file: {p}")
        sources[key] = p.read_text(encoding="utf-8")
    return sources


def resolve_roles(root: Path, scope: str) -> list[str]:
    if scope in ("server", "desktop"):
        return [scope]
    if scope == "all":
        return ["server", "desktop"]
    has_server = (root / "crates/mypulse-server/src/graph.rs").is_file()
    has_desktop = (root / "crates/mypulse-desktop/ui/index.html").is_file()
    roles: list[str] = []
    if has_server:
        roles.append("server")
    if has_desktop:
        roles.append("desktop")
    if not roles:
        raise SyncError(
            f"{root}: cannot infer live-flow scope (neither crates/mypulse-server/src/graph.rs "
            "nor crates/mypulse-desktop/ui/index.html exists); pass --scope explicitly or fix --target"
        )
    return roles


def expected_target_paths(root: Path, scope: str) -> list[tuple[str, str, Path]]:
    out: list[tuple[str, str, Path]] = []
    for role in resolve_roles(root, scope):
        for kind, rel in TARGETS[role].items():
            out.append((role, kind, root / rel))
    return out


def assert_targets_exist(root: Path, scope: str) -> None:
    """Pre-flight: every declared target path AND parent dir must exist before writing or checking."""
    missing = []
    for role, kind, dest in expected_target_paths(root, scope):
        if not dest.parent.is_dir():
            missing.append(f"{role}:{kind} parent dir missing: {dest.parent}")
        elif not dest.is_file():
            missing.append(f"{role}:{kind} target file missing: {dest}")
    if missing:
        raise SyncError("expected target paths missing (refusing to skip or recreate):\n  " + "\n  ".join(missing))


def verify_root(root: Path, sources: dict[str, str], scope: str = "auto") -> tuple[list[str], dict[str, list[str]]]:
    """Return (problems, collected_contents_by_kind) for one checkout root."""
    problems: list[str] = []
    collected: dict[str, list[str]] = {"js": [], "beams": [], "tokens": [], "css": []}
    try:
        roles = resolve_roles(root, scope)
    except SyncError as exc:
        return [str(exc)], collected

    for role in roles:
        for kind, rel in TARGETS[role].items():
            dest = root / rel
            label = f"{root.name}/{rel}"
            if not dest.parent.is_dir():
                problems.append(f"{label}: parent directory missing ({dest.parent})")
                continue
            if not dest.is_file():
                problems.append(f"{label}: target file missing")
                continue
            text = dest.read_text(encoding="utf-8")
            if kind in ("js", "beams", "tokens"):
                collected[kind].append(text)
                if text != sources[kind]:
                    problems.append(f"{label}: byte drift from shared source ({SOURCES[kind]})")
            else:
                try:
                    b_count = text.count(BEGIN)
                    e_count = text.count(END)
                    if b_count != 1 or e_count != 1:
                        problems.append(f"{label}: marker count invalid (BEGIN={b_count}, END={e_count}, expected 1/1)")
                        continue
                    start, end = marker_bounds(text, label)
                    block = text[start:end]
                    collected["css"].append(block)
                    want = canonical_block(sources["css"])
                    if block != want:
                        problems.append(f"{label}: CSS block content differs from shared flow-graph.css (not byte-exact)")
                    try:
                        if inject_css(text, sources["css"]) != text:
                            problems.append(f"{label}: CSS not idempotent under sync (running sync would change bytes)")
                    except SyncError as exc:
                        problems.append(f"{label}: CSS idempotency check failed: {exc}")
                    orphans = find_orphan_fg_rules(text)
                    if orphans:
                        problems.append(f"{label}: orphan .fg-* rules outside markers: " + "; ".join(orphans))
                except SyncError as exc:
                    problems.append(f"{label}: {exc}")
    return problems, collected


def sync_root(root: Path, sources: dict[str, str], scope: str = "auto") -> int:
    """Write all in-scope targets after strict pre-flight existence checks. Returns files written."""
    assert_targets_exist(root, scope)
    roles = resolve_roles(root, scope)
    written = 0
    # Write JS / beams / tokens first, then CSS block injection; verify root after all writes.
    for role in roles:
        for kind, rel in TARGETS[role].items():
            dest = root / rel
            if kind in ("js", "beams", "tokens"):
                new_text = sources[kind]
            else:
                new_text = inject_css(dest.read_text(encoding="utf-8"), sources["css"])
            if dest.read_text(encoding="utf-8") != new_text:
                dest.write_text(new_text, encoding="utf-8")
                written += 1
    post_problems, _ = verify_root(root, sources, scope)
    if post_problems:
        raise SyncError("post-sync verification failed:\n  " + "\n  ".join(post_problems))
    return written


def discover_default_roots(repo_root: Path) -> list[Path]:
    """Return repo_root plus sibling git worktrees checked out on live-flow visual branches."""
    roots: list[Path] = [repo_root.resolve()]
    try:
        proc = subprocess.run(
            ["git", "-C", str(repo_root), "worktree", "list", "--porcelain"],
            capture_output=True, text=True, timeout=15, check=False,
        )
    except Exception:
        proc = None
    if proc and proc.returncode == 0:
        current_path: Path | None = None
        branch = ""
        entries: list[tuple[Path, str]] = []
        for line in proc.stdout.splitlines() + [""]:
            if line.startswith("worktree "):
                current_path = Path(line[len("worktree "):]).resolve()
                branch = ""
            elif line.startswith("branch "):
                branch = line[len("branch "):].removeprefix("refs/heads/").strip()
            elif not line.strip() and current_path is not None:
                entries.append((current_path, branch))
                current_path = None
        for wt, br in entries:
            if wt in roots or not br.startswith(LIVE_FLOW_BRANCH_PREFIXES) or not wt.is_dir():
                continue
            roots.append(wt)
    else:
        # Non-git archive fallback: only this repo root (no silent skipping inside it).
        pass
    return roots


def sha256_short(text: str) -> str:
    return hashlib.sha256(text.encode("utf-8")).hexdigest()[:12]


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Sync/verify shared live-flow components (strict, never skips targets).")
    parser.add_argument("--check", action="store_true", help="verify byte identity & rules without writing (exit 1 on any drift)")
    parser.add_argument("--target", action="append", type=Path, default=None,
                        help="explicit checkout root to process (disables automatic sibling discovery; repeatable)")
    parser.add_argument("--repo-root", type=Path, default=Path(__file__).resolve().parent.parent,
                        help="root containing shared/live-flow sources (default: this script's repo root)")
    parser.add_argument("--scope", choices=["auto", "server", "desktop", "all"], default="auto",
                        help="target scope per checkout root (default auto: inferred from checkout app layout)")
    args = parser.parse_args(argv)

    repo_root = args.repo_root.resolve()
    try:
        sources = load_sources(repo_root)
    except SyncError as exc:
        print(f"ERROR: {exc}", file=sys.stderr)
        return 2

    if args.target:
        roots = [repo_root]
        for t in args.target:
            rt = t.resolve()
            if rt not in roots:
                roots.append(rt)
    else:
        roots = discover_default_roots(repo_root)

    # Cross-root drift map: kind -> {content_hash: [locations]} to report cross-end mismatches.
    hashes_by_kind: dict[str, dict[str, list[str]]] = {"js": {}, "beams": {}, "tokens": {}, "css": {}}
    problems: list[str] = []
    total_written = 0

    for r in roots:
        if not r.is_dir():
            problems.append(f"checkout root does not exist: {r}")
            continue
        if not args.check:
            try:
                total_written += sync_root(r, sources, args.scope)
            except SyncError as exc:
                problems.append(f"SYNC FAILED ({r}): {exc}")
                # Do not pretend sync succeeded for this root; keep checking others to surface full picture.
        p_list, collected = verify_root(r, sources, args.scope)
        problems.extend(p_list)
        for kind, texts in collected.items():
            for text in texts:
                h = sha256_short(text)
                hashes_by_kind[kind].setdefault(h, []).append(f"{r.name}:{kind}")

    # Explicit cross-end byte identity check (all collected copies of each shared resource identical).
    for kind, hmap in hashes_by_kind.items():
        if len(hmap) > 1:
            summary = "; ".join(f"{h} <- {', '.join(locs)}" for h, locs in hmap.items())
            problems.append(f"cross-end {kind} mismatch (Web and Desktop copies not byte-identical): {summary}")

    if problems:
        print("\n".join(problems), file=sys.stderr)
        return 1

    if args.check:
        scope_note = f"roots={len(roots)} (scope={args.scope})"
        print(f"shared live-flow components verified byte-identical across all targets [{scope_note}]: "
              f"js={sha256_short(sources['js'])}, css={sha256_short(sources['css'])}, "
              f"tokens={sha256_short(sources['tokens'])}, beams={sha256_short(sources['beams'])}")
        return 0

    print(f"synced shared live-flow to {len(roots)} checkout root(s) ({total_written} file(s) changed); verification passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
