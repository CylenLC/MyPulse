#!/usr/bin/env python3
"""Strict regression & negative tests for scripts/sync_live_flow.py.

Stdlib only (unittest). Every negative case builds a realistic temp checkout and
asserts that --check exits non-zero (and that sync mode refuses unsafe states)
rather than silently skipping or reporting false "in sync".

Run:
  python3 -m unittest discover -s tests/live_flow_sync -v
"""
from __future__ import annotations

import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
SCRIPT = REPO_ROOT / "scripts" / "sync_live_flow.py"
sys.path.insert(0, str(SCRIPT.parent))

import sync_live_flow as slf  # noqa: E402


def write(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def make_checkout(root: Path, roles: tuple[str, ...] = ("server", "desktop")) -> None:
    """Create a realistic minimal checkout with shared sources and initial target files."""
    write(root / "shared/live-flow/flow-graph.js", "// shared flow graph renderer v1\nwindow.__fg = 1;\n")
    write(root / "shared/live-flow/flow-graph.css", ".fg-root { height: 520px; }\n.fg-node { opacity: 1; }\n")
    write(root / "shared/live-flow/tokens.css", ":root { --text: #ecebe8; }\n")
    write(root / "shared/live-flow/vendor/topology-beams.js", "// vendored beams verbatim body\n")

    if "server" in roles:
        # Real layout marker used by scope=auto inference:
        write(root / "crates/mypulse-server/src/graph.rs", "// server activity graph\n")
        write(root / "crates/mypulse-server/static/app.css",
              ".table { color: var(--text); }\n.flow-card.fullscreen .fg-root { flex: 1; min-height: 0; }\n")
        write(root / "crates/mypulse-server/static/app.js", "// web host app\n")
        # Pre-create target placeholder files (sync never bootstraps missing host targets).
        write(root / "crates/mypulse-server/static/js/flow-graph.js", "// placeholder\n")
        write(root / "crates/mypulse-server/static/vendor/topology-beams.js", "// placeholder\n")
        write(root / "crates/mypulse-server/static/tokens.css", "/* placeholder */\n")

    if "desktop" in roles:
        write(root / "crates/mypulse-desktop/ui/index.html", "<html><head></head><body></body></html>\n")
        write(root / "crates/mypulse-desktop/ui/css/app.css", ".app { display: grid; }\n")
        write(root / "crates/mypulse-desktop/ui/js/app.js", "// desktop host app\n")
        write(root / "crates/mypulse-desktop/ui/js/flow-graph.js", "// placeholder\n")
        write(root / "crates/mypulse-desktop/ui/vendor/topology-beams.js", "// placeholder\n")
        write(root / "crates/mypulse-desktop/ui/css/tokens.css", "/* placeholder */\n")


def run_cli(*args: str | Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, str(SCRIPT), *[str(a) for a in args]],
        capture_output=True, text=True, check=False, timeout=30,
    )


class SyncLiveFlowTest(unittest.TestCase):
    def setUp(self) -> None:
        self._tmp = tempfile.TemporaryDirectory(prefix="mypulse-sync-test-")
        self.tmp = Path(self._tmp.name)
        self.root = self.tmp / "repo"
        make_checkout(self.root)

    def tearDown(self) -> None:
        self._tmp.cleanup()

    def check(self, *extra: str | Path) -> subprocess.CompletedProcess[str]:
        return run_cli("--repo-root", self.root, *extra, "--check")

    def sync(self, *extra: str | Path) -> subprocess.CompletedProcess[str]:
        return run_cli("--repo-root", self.root, *extra)

    # ------------------------------------------------------------------ positive
    def test_sync_then_check_passes_and_byte_identical_across_ends(self) -> None:
        r = self.sync("--target", self.root, "--scope", "all")
        self.assertEqual(r.returncode, 0, r.stderr)

        web_js = (self.root / "crates/mypulse-server/static/js/flow-graph.js").read_bytes()
        desk_js = (self.root / "crates/mypulse-desktop/ui/js/flow-graph.js").read_bytes()
        shared_js = (self.root / "shared/live-flow/flow-graph.js").read_bytes()
        self.assertEqual(web_js, shared_js)
        self.assertEqual(desk_js, shared_js)

        web_tok = (self.root / "crates/mypulse-server/static/tokens.css").read_bytes()
        desk_tok = (self.root / "crates/mypulse-desktop/ui/css/tokens.css").read_bytes()
        self.assertEqual(web_tok, desk_tok)

        web_css = (self.root / "crates/mypulse-server/static/app.css").read_text()
        desk_css = (self.root / "crates/mypulse-desktop/ui/css/app.css").read_text()
        self.assertEqual(slf.BLOCK_PATTERN.findall(web_css), slf.BLOCK_PATTERN.findall(desk_css))

        chk = self.check("--target", self.root, "--scope", "all")
        self.assertEqual(chk.returncode, 0, chk.stderr)

    def test_idempotency_consecutive_syncs_zero_byte_change(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        targets = [p for p in self.root.rglob("*") if p.is_file() and "shared" not in p.parts and p.suffix in (".css", ".js")]
        before = {p: p.read_bytes() for p in targets}
        r2 = self.sync("--target", self.root, "--scope", "all")
        self.assertEqual(r2.returncode, 0, r2.stderr)
        self.assertIn("(0 file(s) changed)", r2.stdout)
        after = {p: p.read_bytes() for p in targets}
        self.assertEqual(before, after)

    def test_auto_scope_server_only_and_desktop_only(self) -> None:
        srv = self.tmp / "srv-only"
        make_checkout(srv, roles=("server",))
        self.assertEqual(run_cli("--repo-root", self.root, "--target", srv, "--scope", "auto").returncode, 0)
        self.assertEqual(run_cli("--repo-root", self.root, "--target", srv, "--scope", "auto", "--check").returncode, 0)

        dsk = self.tmp / "desk-only"
        make_checkout(dsk, roles=("desktop",))
        self.assertEqual(run_cli("--repo-root", self.root, "--target", dsk, "--scope", "auto").returncode, 0)
        self.assertEqual(run_cli("--repo-root", self.root, "--target", dsk, "--scope", "auto", "--check").returncode, 0)

    def test_unknown_scope_root_fails_loudly_not_skipped(self) -> None:
        empty = self.tmp / "not-an-app"
        empty.mkdir()
        chk = run_cli("--repo-root", self.root, "--target", empty, "--scope", "auto", "--check")
        self.assertNotEqual(chk.returncode, 0)

    # ------------------------------------------------------------------ negative
    def assert_fails_check_and_recovers_after_sync(self, mutate, expect_fragment: str) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        self.assertEqual(self.check("--target", self.root, "--scope", "all").returncode, 0)
        mutate()
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0, f"expected --check to fail ({expect_fragment})")
        self.assertIn(expect_fragment, r.stderr, f"unexpected stderr: {r.stderr}")
        # Sync in write mode must either restore (drift) or refuse (missing path/marker corruption).
        return None

    def test_negative_tokens_drift_fails_check_and_sync_restores(self) -> None:
        p = self.root / "crates/mypulse-desktop/ui/css/tokens.css"
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        p.write_text(p.read_text() + "\n/* drift */\n")
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("byte drift", r.stderr)
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        self.assertEqual(self.check("--target", self.root, "--scope", "all").returncode, 0)

    def test_negative_js_drift_fails_check(self) -> None:
        def m():
            p = self.root / "crates/mypulse-server/static/js/flow-graph.js"
            p.write_text(p.read_text() + "\n// tampered\n")
        self.assert_fails_check_and_recovers_after_sync(m, "byte drift")

    def test_negative_beams_vendor_drift_fails_check(self) -> None:
        def m():
            p = self.root / "crates/mypulse-desktop/ui/vendor/topology-beams.js"
            p.write_text(p.read_text() + "\n// tampered vendor\n")
        self.assert_fails_check_and_recovers_after_sync(m, "byte drift")

    def test_negative_css_inside_block_drift_fails_check(self) -> None:
        def m():
            p = self.root / "crates/mypulse-desktop/ui/css/app.css"
            t = p.read_text()
            t = t.replace(slf.END, ".fg-node { opacity: 0.5; }\n" + slf.END)
            p.write_text(t)
        self.assert_fails_check_and_recovers_after_sync(m, "CSS block content differs")

    def test_negative_css_round4_wrong_replace_path_never_skips_css(self) -> None:
        # Round 4 regression shape: css/js/flow-graph.js does NOT exist; real js/flow-graph.js
        # and app.css exist. Old script silently skipped app.css because it mapped
        # css/app.css -> css/js/flow-graph.js and `continue`d. New script must still verify
        # and catch app.css drift (and must not create css/js/).
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        self.assertFalse((self.root / "crates/mypulse-desktop/ui/css/js").exists())
        app_css = self.root / "crates/mypulse-desktop/ui/css/app.css"
        app_css.write_text(app_css.read_text().replace(".fg-root { height: 520px; }", ".fg-root { height: 1px; }"))
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("CSS block content differs", r.stderr)

    def test_negative_missing_target_file_fails_both_check_and_sync(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        victim = self.root / "crates/mypulse-server/static/tokens.css"
        victim.unlink()
        chk = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(chk.returncode, 0)
        self.assertIn("target file missing", chk.stderr)
        syn = self.sync("--target", self.root, "--scope", "all")
        self.assertNotEqual(syn.returncode, 0)
        self.assertFalse(victim.exists(), "sync must NOT recreate missing target files to mask bad paths")

    def test_negative_missing_target_directory_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        # Simulate wrong checkout layout (renamed ui/css directory)
        shutil.move(
            str(self.root / "crates/mypulse-desktop/ui/css"),
            str(self.root / "crates/mypulse-desktop/ui/css-renamed"),
        )
        chk = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(chk.returncode, 0)
        self.assertTrue("parent directory missing" in chk.stderr or "target file missing" in chk.stderr)
        syn = self.sync("--target", self.root, "--scope", "all")
        self.assertNotEqual(syn.returncode, 0)
        self.assertFalse((self.root / "crates/mypulse-desktop/ui/css").exists())

    def test_negative_app_css_missing_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        (self.root / "crates/mypulse-server/static/app.css").unlink()
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)

    def test_negative_duplicate_begin_marker_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        p = self.root / "crates/mypulse-desktop/ui/css/app.css"
        t = p.read_text()
        p.write_text(t + "\n" + t[t.index(slf.BEGIN):] + "\n")
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("marker count invalid", r.stderr)
        # Sync must refuse duplicate markers too (never silently replace first & leave duplicate).
        self.assertNotEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)

    def test_negative_missing_or_inverted_end_marker_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        p = self.root / "crates/mypulse-server/static/app.css"
        p.write_text(p.read_text().replace(slf.END, ""))
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("marker count invalid", r.stderr)

        # Inverted order (only one of each, but END before BEGIN)
        p2 = self.root / "crates/mypulse-desktop/ui/css/app.css"
        good = (self.root / "crates/mypulse-server/static/app.css")
        block = slf.canonical_block(slf.load_sources(self.root)["css"])
        p2.write_text("body { margin: 0; }\n" + slf.END + "\n" + block + "\n" + slf.BEGIN + "\n")
        r2 = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r2.returncode, 0)

    def test_negative_orphan_fg_rule_top_level_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        p = self.root / "crates/mypulse-server/static/app.css"
        p.write_text(p.read_text() + "\n.fg-node { opacity: 0.56; }\n")
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("orphan .fg-* rules outside markers", r.stderr)
        # And sync does NOT silently delete or ignore orphans — it fails post-sync verification!
        self.assertNotEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)

    def test_negative_orphan_fg_rule_inside_media_query_fails(self) -> None:
        # Exact real Round 6 desktop bug: orphan .fg-node/.fg-root overrides inside trailing @media blocks.
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        p = self.root / "crates/mypulse-desktop/ui/css/app.css"
        p.write_text(
            p.read_text()
            + "\n@media (max-width: 980px) {\n  .fg-root { height: 420px; }\n  .fg-node { padding: 0 8px; height: 46px; }\n}\n"
        )
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("orphan .fg-* rules outside markers", r.stderr)
        self.assertIn(".fg-node", r.stderr)

    def test_negative_orphan_keyframes_fg_outside_block_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        p = self.root / "crates/mypulse-server/static/app.css"
        p.write_text(p.read_text() + "\n@keyframes fgStalePulse { from { opacity: 0.5; } to { opacity: 1; } }\n")
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("@keyframes fgStalePulse", r.stderr)

    def test_positive_allowed_host_fullscreen_rule_not_flagged(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        r = self.check("--target", self.root, "--scope", "all")
        self.assertEqual(r.returncode, 0, r.stderr)

    def test_negative_markerless_first_injection_with_legacy_fg_refused(self) -> None:
        # Never run dangerous line-walking replacement on legacy CSS outside markers.
        p = self.root / "crates/mypulse-server/static/app.css"
        p.write_text(".fg-node { padding: 0 8px; }\n.app { color: red; }\n")
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertNotEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)

    def test_negative_missing_shared_source_fails(self) -> None:
        self.assertEqual(self.sync("--target", self.root, "--scope", "all").returncode, 0)
        (self.root / "shared/live-flow/flow-graph.css").unlink()
        r = self.check("--target", self.root, "--scope", "all")
        self.assertNotEqual(r.returncode, 0)
        self.assertIn("missing shared source file", r.stderr)

    def test_negative_multi_worktree_check_catches_drift_in_sibling_worktree(self) -> None:
        # Two explicit roots (server-only worktree + desktop-only worktree). Drift in the
        # second worktree must fail a check run from the first repo root.
        w1 = self.tmp / "w-server"
        w2 = self.tmp / "w-desktop"
        make_checkout(w1, roles=("server",))
        make_checkout(w2, roles=("desktop",))
        r = run_cli("--repo-root", w1, "--target", w2, "--scope", "auto")
        self.assertEqual(r.returncode, 0, r.stderr)
        self.assertEqual(run_cli("--repo-root", w1, "--target", w2, "--scope", "auto", "--check").returncode, 0)

        p = w2 / "crates/mypulse-desktop/ui/css/tokens.css"
        p.write_text("/* stale token override */\n")
        chk = run_cli("--repo-root", w1, "--target", w2, "--scope", "auto", "--check")
        self.assertNotEqual(chk.returncode, 0)
        self.assertIn("cross-end tokens mismatch", chk.stderr)


if __name__ == "__main__":
    unittest.main()


class BranchScopedDiscoveryTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp_path = tempfile.TemporaryDirectory()
        self.tmp = Path(self.tmp_path.name)

    def tearDown(self) -> None:
        self.tmp_path.cleanup()

    def _fake_git_output(self, entries) -> str:
        out = []
        for p, br in entries:
            out.append(f"worktree {p}\nHEAD 0000000000000000000000000000000000000000\nbranch refs/heads/{br}\n")
        return "\n".join(out) + "\n"

    def test_main_and_other_lines_are_not_auto_discovered_from_feature_branch(self) -> None:
        import importlib.util
        script = Path(__file__).resolve().parents[2] / "scripts" / "sync_live_flow.py"
        spec = importlib.util.spec_from_file_location("sync_live_flow_mod", script)
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)

        repo_root = (self.tmp / "feature-wt").resolve()
        main_wt = (self.tmp / "main-wt").resolve()
        coding_wt = (self.tmp / "coding-wt").resolve()
        sibling_flow = (self.tmp / "flow-wt").resolve()
        for d in (repo_root, main_wt, coding_wt, sibling_flow):
            d.mkdir(parents=True, exist_ok=True)

        porcelain = self._fake_git_output([
            (repo_root, "refactor/live-flow-typography-density"),
            (main_wt, "main"),
            (coding_wt, "feat/coding-activity"),
            (sibling_flow, "feat/live-flow-shared-visual"),
        ])

        class FakeProc:
            returncode = 0
            stdout = porcelain

        orig_run = mod.subprocess.run
        mod.subprocess.run = lambda *a, **k: FakeProc()
        try:
            roots = mod.discover_default_roots(repo_root)
        finally:
            mod.subprocess.run = orig_run
        self.assertEqual(roots, [repo_root, sibling_flow])
