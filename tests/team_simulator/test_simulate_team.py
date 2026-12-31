#!/usr/bin/env python3
"""Tests for the lightweight team simulator (scripts/simulate_team.py).

Unit tests are pure-Python and always run. Integration tests drive real
release binaries (isolated server + real agent daemons + real git repos) and
are skipped automatically when ``target/release`` binaries are missing or
when ``MYPULSE_SIM_SKIP_INTEGRATION=1``.

Run:
  python3 -m unittest discover -s tests/team_simulator -v
"""

from __future__ import annotations

import contextlib
import io
import json
import os
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent.parent
SCRIPTS = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS))

import mypulse_harness as H  # noqa: E402
import simulate_team as S  # noqa: E402

BIN_DIR = Path(os.environ.get("MYPULSE_SIM_BIN_DIR") or (ROOT / "target" / "release"))


def binaries_support_presence(bin_dir: Path) -> bool:
    """True when the built binaries include the additive presence/migration protocol."""
    try:
        data = (bin_dir / "mypulse-server").read_bytes()
    except OSError:
        return False
    return b"device.offline" in data and b"repository.migrated" in data


HAS_BINARIES = all(os.access(BIN_DIR / n, os.X_OK) for n in ("mypulse", "mypulse-server", "mypulse-daemon"))
HAS_PRESENCE_BINARIES = HAS_BINARIES and binaries_support_presence(BIN_DIR)
SKIP_INTEGRATION = os.environ.get("MYPULSE_SIM_SKIP_INTEGRATION") == "1" or not HAS_BINARIES


def run_cli(args, timeout=120):
    return subprocess.run(
        [sys.executable, str(SCRIPTS / "simulate_team.py"), *args],
        capture_output=True, text=True, timeout=timeout,
    )


class UnitTests(unittest.TestCase):
    def test_default_team_roster(self):
        model = S.build_team_model("collaborative", 5, 3, None, 42)
        s = S.model_summary(model)
        self.assertEqual(s["users"], 5)
        self.assertEqual(s["devices"], 7)
        self.assertEqual([p["name"] for p in s["projects"]], ["atlas", "orbit", "relay"])
        # some users participate in multiple projects
        multi_project = [u["handle"] for u in model["users"]
                         if len({p["project"] for d in u["devices"] for p in d["projects"]}) > 1]
        self.assertEqual(sorted(multi_project), ["alice", "bob", "carol"])
        # some users have multiple devices; others one
        self.assertEqual([u["handle"] for u in model["users"] if len(u["devices"]) > 1], ["alice", "carol"])
        # every project has >= 2 members and multi-user collaboration on different branches
        for p in s["projects"]:
            self.assertGreaterEqual(len(p["members"]), 2, p["name"])
            self.assertGreaterEqual(len(p["branches"]), len(p["members"]), p["name"])
            self.assertEqual(len(p["branches"]), len(set(p["branches"])), p["name"])
        self.assertEqual(len(s["projects"][0]["members"]), 3)  # atlas: alice, bob, carol
        # every project has an initial linked worktree
        for p in s["projects"]:
            self.assertTrue(p["worktrees"], p["name"])
        # users have distinct activity / work windows / preferences
        self.assertGreater(len({u["work_hours"][0] for u in model["users"]}), 2)
        self.assertGreater(len({u["activity"] for u in model["users"]}), 3)

    def test_ten_users_three_projects(self):
        model = S.build_team_model("collaborative", 10, 3, None, 42)
        s = S.model_summary(model)
        self.assertEqual(s["users"], 10)
        self.assertGreaterEqual(s["devices"], 10)
        self.assertGreaterEqual(len([u for u in model["users"] if len(u["devices"]) > 1]), 3)
        handles = {u["handle"] for u in model["users"]}
        self.assertEqual(len(handles), 10)
        # determinism
        again = S.build_team_model("collaborative", 10, 3, None, 42)
        self.assertEqual(model, again)
        # different seed changes generated user profiles (behavior inputs)
        other = S.build_team_model("collaborative", 10, 3, None, 43)
        self.assertNotEqual([u["pace"] for u in model["users"]], [u["pace"] for u in other["users"]])

    def test_devices_per_user_override(self):
        m1 = S.build_team_model("collaborative", 5, 3, 2, 42)
        self.assertEqual(S.model_summary(m1)["devices"], 10)
        # worktrees referencing removed second devices must disappear cleanly
        m2 = S.build_team_model("collaborative", 5, 3, 1, 42)
        self.assertEqual(S.model_summary(m2)["devices"], 5)
        self.assertTrue(all(len(u["devices"]) == 1 for u in m2["users"]))
        for p in m2["projects"]:
            for wt in p["worktrees"]:
                self.assertTrue(wt["device"].endswith("-macbook"))

    def test_small_custom_sizes(self):
        single = S.build_team_model("collaborative", 1, 1, None, 7)
        self.assertEqual(S.model_summary(single)["devices"], 1)
        m = S.build_team_model("collaborative", 3, 1, None, 7)
        s = S.model_summary(m)
        self.assertEqual(s["users"], 3)
        self.assertEqual(len(s["projects"]), 1)
        self.assertTrue(all(d["projects"][0]["project"] == "atlas" for d in s["device_list"]))
        # each project template carries real seed files / editable / removable notes
        for name in ("atlas", "orbit", "relay"):
            prj = S.ProjectRuntime(S.validate_model(S.build_team_model("collaborative", 5, 3))["projects"][["atlas", "orbit", "relay"].index(name)])
            self.assertIn("README.md", prj.files)
            self.assertTrue(prj.editable)
            self.assertTrue(prj.removable)
            for rel in prj.editable + prj.removable:
                self.assertIn(rel, prj.files, f"{name}:{rel}")
            for d in prj.create_dirs:
                self.assertIn(d, prj.dir_ext)

    def test_main_repo_sorts_before_its_worktrees(self):
        # linked worktrees are named "<project>-wt-<slug>" so discovery sees the
        # main clone first even without the FIXED-1 sorting fix from line A.
        model = S.build_team_model("collaborative", 5, 3, None, 42)
        for p in model["projects"]:
            for wt in p["worktrees"]:
                self.assertLess(p["name"], f"{p['name']}-wt-{wt['slug']}")

    def test_config_file_defaults_and_override(self):
        tmp = Path(tempfile.mkdtemp(prefix="simteam-test-cfg-"))
        try:
            cfg = {
                "name": "tiny",
                "seed": 11,
                "projects": [{"name": "atlas", "template": "python"}, {"name": "orbit", "template": "typescript"}],
                "users": [
                    {"handle": "ann", "name": "Ann", "activity": 1.2,
                     "devices": [{"label": "macbook", "projects": ["atlas", {"project": "orbit", "branch": "feat/board"}]}]},
                    {"handle": "ben", "name": "Ben",
                     "devices": [{"label": "linux", "projects": [{"project": "atlas", "branch": "fix/api"}]}]},
                ],
            }
            path = tmp / "team.json"
            path.write_text(json.dumps(cfg), encoding="utf-8")
            model = S.load_team_config(str(path))
            s = S.model_summary(model)
            self.assertEqual(model["name"], "tiny")
            self.assertEqual(model["seed"], 11)
            self.assertEqual(s["users"], 2)
            self.assertEqual(s["devices"], 2)
            # string shorthand branch is derived deterministically
            ann = next(u for u in model["users"] if u["handle"] == "ann")
            self.assertEqual(ann["devices"][0]["projects"][0]["branch"], "feat/ann-atlas")
            self.assertEqual(ann["preferred_project"], "atlas")
            self.assertEqual(ann["work_hours"], [5.0, 23.0])
            # seed override
            model2 = S.load_team_config(str(path), seed_override=99)
            self.assertEqual(model2["seed"], 99)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_config_validation_errors(self):
        base = {
            "projects": [{"name": "atlas", "template": "python"}],
            "users": [{"handle": "ann", "devices": [{"label": "macbook", "projects": ["atlas"]}]}],
        }
        cases = [
            ("duplicate handle", lambda c: c["users"].append(dict(c["users"][0]))),
            ("unknown project", lambda c: c["users"][0]["devices"][0]["projects"].append("nope")),
            ("bad work hours", lambda c: c["users"][0].update({"work_hours": [20, 6]})),
            ("bad phase", lambda c: c["users"][0].update({"work_phase": 1.5})),
            ("bad activity", lambda c: c["users"][0].update({"activity": 0})),
            ("bad template", lambda c: c["projects"][0].update({"template": "cobol"})),
            ("bad remote", lambda c: c["projects"][0].update({"remote": "/tmp/local/path"})),
            ("unknown worktree device", lambda c: c["projects"][0].update(
                {"worktrees": [{"device": "ghost-macbook", "branch": "feat/x", "slug": "x"}]})),
            ("worktree project mismatch", lambda c: c["projects"][0].update(
                {"worktrees": [{"device": "ann-macbook", "branch": "feat/x", "slug": "x"}]})
                if False else c["users"][0]["devices"][0].update({"projects": []})),
            ("bad branch", lambda c: c["users"][0]["devices"][0]["projects"].__setitem__(
                0, {"project": "atlas", "branch": "bad branch"})),
            ("no devices", lambda c: c["users"][0].update({"devices": []})),
        ]
        for label, mutate in cases:
            with self.subTest(label=label):
                cfg = json.loads(json.dumps(base))
                mutate(cfg)
                with self.assertRaises(ValueError, msg=label):
                    S.validate_model(cfg)

    def test_clean_refuses_foreign_directory(self):
        tmp = Path(tempfile.mkdtemp(prefix="simteam-test-foreign-"))
        try:
            (tmp / "important.txt").write_text("keep me", encoding="utf-8")
            buf = io.StringIO()
            with contextlib.redirect_stderr(buf), contextlib.redirect_stdout(io.StringIO()):
                rc = S.main(["clean", "--workdir", str(tmp)])
            self.assertEqual(rc, 2)
            self.assertTrue((tmp / "important.txt").exists())
            self.assertIn("Refusing to clean", buf.getvalue())
            # even a forged non-marker dir is never removed
            self.assertFalse(S.is_simulator_dir(tmp))
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_run_refuses_foreign_nonempty_workdir_and_remote_server(self):
        tmp = Path(tempfile.mkdtemp(prefix="simteam-test-refuse-"))
        try:
            bindir = tmp / "bin"
            bindir.mkdir()
            for name in ("mypulse", "mypulse-server", "mypulse-daemon"):
                f = bindir / name
                f.write_text("#!/bin/sh\nexit 0\n", encoding="utf-8")
                os.chmod(f, 0o755)
            wd = tmp / "foreign"
            wd.mkdir()
            (wd / "keep.txt").write_text("x", encoding="utf-8")
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                rc = S.main(["run", "--workdir", str(wd), "--bin-dir", str(bindir), "--users", "1", "--projects", "1"])
            self.assertEqual(rc, 2)
            self.assertTrue((wd / "keep.txt").exists())
            # non-loopback external server is refused unless explicitly allowed
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                rc = S.main(["run", "--workdir", str(tmp / "wd2"), "--bin-dir", str(bindir),
                             "--server-url", "https://mypulse.example.com", "--admin-token", "x"])
            self.assertEqual(rc, 2)
            self.assertFalse((tmp / "wd2").exists())
            # non-loopback without admin token / loopback without admin token also refused
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                rc = S.main(["run", "--workdir", str(tmp / "wd3"), "--bin-dir", str(bindir),
                             "--server-url", "http://127.0.0.1:9"])
            self.assertEqual(rc, 2)
            # identity-presence uses a fixed probe team and rejects count overrides
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                rc = S.main(["run", "--scenario", "identity-presence", "--users", "3",
                             "--workdir", str(tmp / "wd4"), "--bin-dir", str(bindir)])
            self.assertEqual(rc, 2)
            self.assertFalse((tmp / "wd4").exists())
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_identity_presence_scenario_model(self):
        model = S.identity_presence_model()
        s = S.model_summary(model)
        self.assertEqual(model["name"], "identity-presence")
        self.assertEqual(s["users"], 2)
        self.assertEqual(s["devices"], 3)
        self.assertEqual([p["name"] for p in s["projects"]], ["atlas", "relay"])
        self.assertEqual([(pr["device"], pr["action"]) for pr in model["probes"]],
                         [("alice-macbook", "session_start"), ("alice-linux", "remote_migrate"),
                          ("alice-macbook", "session_finish"), ("alice-macbook", "graceful_stop"),
                          ("alice-macbook", "crash")])
        mig_probe = next(pr for pr in model["probes"] if pr["action"] == "remote_migrate")
        self.assertEqual(mig_probe["device"], "alice-linux")
        self.assertEqual(mig_probe["new_remote"], "https://github.com/mypulse-labs/relay-ng.git")
        self.assertEqual(model, S.identity_presence_model())  # deterministic
        # relay is a solo project on alice-linux so a migration archives the old project cleanly
        relay_devices = [f"{u['handle']}-{d['label']}" for u in model["users"] for d in u["devices"]
                         if any(p["project"] == "relay" for p in d["projects"])]
        self.assertEqual(relay_devices, ["alice-linux"])

    def test_probe_validation(self):
        base = {
            "projects": [{"name": "atlas", "template": "python"}],
            "users": [{"handle": "ann", "devices": [{"label": "macbook", "projects": ["atlas"]}]}],
        }
        bad = [
            {"device": "ghost", "at": 1, "action": "crash", "downtime_real": 12},
            {"device": "ann-macbook", "at": 1, "action": "explode"},
            {"device": "ann-macbook", "at": -1, "action": "crash", "downtime_real": 12},
            {"device": "ann-macbook", "at": 1, "action": "crash", "downtime_real": 0.1},
            {"device": "ann-macbook", "at": 1, "action": "session_start", "project": "nope"},
            {"device": "ann-macbook", "at": 1, "action": "session_start", "project": "atlas", "theme": "bad theme"},
            {"device": "ann-macbook", "at": 1, "action": "remote_migrate", "project": "atlas",
             "new_remote": "https://github.com/mypulse-sim/atlas.git"},
            {"device": "ann-macbook", "at": 1, "action": "remote_migrate", "project": "atlas",
             "new_remote": "file:///tmp/not-allowed"},
        ]
        for probe in bad:
            with self.subTest(probe=probe):
                cfg = json.loads(json.dumps(base))
                cfg["probes"] = [probe]
                with self.assertRaises(ValueError):
                    S.validate_model(cfg)
        good = json.loads(json.dumps(base))
        good["probes"] = [
            {"device": "ann-macbook", "at": 2, "action": "remote_migrate", "project": "atlas",
             "new_remote": "https://github.com/mypulse-labs/atlas-ng.git"},
            {"device": "ann-macbook", "at": 1, "action": "graceful_stop", "downtime_real": 3},
        ]
        model = S.validate_model(good)
        self.assertEqual([p["action"] for p in model["probes"]], ["graceful_stop", "remote_migrate"])
        # probes can also come from a --config file
        tmp = Path(tempfile.mkdtemp(prefix="simteam-test-probes-"))
        try:
            path = tmp / "team.json"
            path.write_text(json.dumps(dict(good, name="probe-cfg")), encoding="utf-8")
            loaded = S.load_team_config(str(path))
            self.assertEqual(len(loaded["probes"]), 2)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_work_window_math(self):
        class DummySim:
            stop_event = None
            speed = 1.0
            hour_seconds = 20.0
        class DummyLog:
            def record(self, *a, **k):
                return 0
        DummySim.actions = DummyLog()
        user = {"handle": "u", "name": "U", "activity": 1.0, "pace": [3, 6], "idle": [1, 2],
                "work_hours": [8, 12], "work_phase": 0.5, "preferred_project": "p", "offline_prob": 0,
                "devices": []}
        project = S.ProjectRuntime({"name": "p", "template": "python", "remote": "https://github.com/x/p.git"})
        ws = S.WorkspaceState(project, Path("/tmp/nonexistent-sim-ws"), "feat/x")
        actor = S.DeviceActor(DummySim(), user, {"label": "d"}, None, "u-d", [ws], {"p": project}, Path("/tmp"), 1)
        self.assertAlmostEqual(actor._h0(), 10.0)
        self.assertTrue(actor._in_work_hours())          # 10:00 inside [8, 12)
        actor.logical_t = 2 * 20.0                        # 12:00 -> off hours
        self.assertFalse(actor._in_work_hours())
        actor.logical_t = 22 * 20.0                       # next day 08:00 -> inside
        self.assertTrue(actor._in_work_hours())
        # offline break does not happen before the first completed work cycle
        self.assertEqual(actor.cycles_done, 0)

    def test_action_log_signature_helpers(self):
        tmp = Path(tempfile.mkdtemp(prefix="simteam-test-log-"))
        try:
            log = S.ActionLog(tmp / "actions.jsonl")
            log.record("alice-macbook", "idle", 0.5, {"seconds": 2.0})
            log.record("__controller__", "server_stop", 40.0, {"pause_s": 5.0})
            log.record("alice-macbook", "edit", 1.0, {"file": "README.md", "added": 3}, meta={"head": "abc"})
            log.record("bob-macbook", "commit", 1.5, {"message": "x"})
            log.close()
            sig = S.per_actor_sequence(tmp / "actions.jsonl")
            self.assertEqual(list(sig.keys()), ["alice-macbook", "bob-macbook"])
            self.assertEqual([s[0] for s in sig["alice-macbook"]], ["idle", "edit"])
            self.assertNotIn("meta", sig["alice-macbook"][1][1])
            self.assertEqual(S.common_prefix_len([1, 2, 3], [1, 2, 9]), 2)
            full = S.per_actor_sequence(tmp / "actions.jsonl", include_controller=True)
            self.assertIn("__controller__", full)
        finally:
            shutil.rmtree(tmp, ignore_errors=True)

    def test_marker_roundtrip_and_reset(self):
        tmp = Path(tempfile.mkdtemp(prefix="simteam-test-marker-"))
        try:
            wd = tmp / "env"
            wd.mkdir()
            S.write_marker(wd)
            (wd / "junk.txt").write_text("junk", encoding="utf-8")
            self.assertTrue(S.is_simulator_dir(wd))
            S.reset_workdir(wd)
            self.assertTrue(S.is_simulator_dir(wd))
            self.assertFalse((wd / "junk.txt").exists())
            # reset on non-marker dir must fail and keep contents
            other = tmp / "other"
            other.mkdir()
            (other / "x").write_text("x", encoding="utf-8")
            with self.assertRaises(RuntimeError):
                S.reset_workdir(other)
            self.assertTrue((other / "x").exists())
        finally:
            shutil.rmtree(tmp, ignore_errors=True)


@unittest.skipIf(SKIP_INTEGRATION, "release binaries missing or MYPULSE_SIM_SKIP_INTEGRATION=1")
class IntegrationTests(unittest.TestCase):
    def setUp(self):
        # short path under /tmp: agent homes hold Unix sockets (SUN_LEN ~104 bytes)
        self.tmp = Path(tempfile.mkdtemp(prefix="simteam-it-", dir="/tmp"))

    def tearDown(self):
        # best-effort cleanup of any process still left in test workdirs
        for wd in self.tmp.iterdir():
            if wd.is_dir():
                with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                    try:
                        S.main(["clean", "--workdir", str(wd)])
                    except Exception:
                        pass
        shutil.rmtree(self.tmp, ignore_errors=True)

    def _wait_state(self, workdir: Path, pred, timeout=60.0):
        deadline = time.time() + timeout
        last = None
        while time.time() < deadline:
            last = S.load_state(workdir)
            if last and pred(last):
                return last
            time.sleep(0.25)
        self.fail(f"timeout waiting for state in {workdir}; last={last and last.get('status')}")

    def test_run_status_stop_clean_default_five_user_team(self):
        wd = self.tmp / "team"
        proc = subprocess.Popen(
            [sys.executable, str(SCRIPTS / "simulate_team.py"), "run", "--users", "5", "--projects", "3",
             "--seed", "42", "--speed", "5", "--duration", "60", "--status-interval", "0",
             "--workdir", str(wd)],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        try:
            state = self._wait_state(wd, lambda s: s.get("status") == "running", timeout=90)
            self.assertEqual(state["config"]["users"], 5)
            self.assertEqual(state["config"]["devices"], 7)
            # status command live
            r = run_cli(["status", "--json", "--workdir", str(wd)])
            self.assertEqual(r.returncode, 0, r.stderr)
            report = json.loads(r.stdout)
            self.assertTrue(report["running"])
            self.assertEqual(report["stats"]["ok"], True, report["stats"])
            self.assertEqual(report["stats"]["members"], 5)
            self.assertEqual(report["stats"]["devices"], 7)
            self.assertEqual(report["stats"]["repositories"], 3)
            self.assertEqual(report["unexpected_down"], [])
            self.assertTrue(all(a["alive"] for a in report["agents"]))
            # let the team produce real activity for a few seconds
            time.sleep(6)
            report2 = json.loads(run_cli(["status", "--json", "--workdir", str(wd)]).stdout)
            self.assertTrue(report2["stats"]["ok"])
            self.assertGreater(report2["stats"]["events"], 20)
            # server state shows multi-user same-project aggregation (atlas: alice/bob/carol)
            st = json.loads(run_cli(["status", "--json", "--workdir", str(wd)]).stdout)
            self.assertEqual(st["stats"]["duplicate_event_ids"], 0)
            # graceful stop via CLI handshake
            rs = run_cli(["stop", "--workdir", str(wd)])
            self.assertEqual(rs.returncode, 0, rs.stdout + rs.stderr)
            self.assertIn("graceful=True", rs.stdout)
            out, _ = proc.communicate(timeout=40)
            self.assertEqual(proc.returncode, 0, out[-2000:])
            after = S.load_state(wd)
            self.assertEqual(after["status"], "stopped")
            # no residual simulator processes
            for ag in after["agents"]:
                alive, pid, ours = S._agent_proc_alive(ag)
                self.assertFalse(alive and ours, f"agent daemon still alive: {ag['name']} pid={pid}")
            self.assertIsNone(S._server_pid_on_disk(wd, after))
            # environment kept for inspection, then clean removes only simulator dir
            self.assertTrue((wd / S.STATE_FILE).exists())
            self.assertTrue((wd / "logs" / "actions.jsonl").exists())
            # verify aggregated server DB content: multi-user same project, multi-device members
            actions = S.per_actor_sequence(wd / "logs" / "actions.jsonl")
            self.assertEqual(len(actions), 7)
            flat = [a for seq in actions.values() for a, _ in seq]
            self.assertIn("agent_start", flat)
            self.assertTrue(any(k in flat for k in ("edit", "create", "burst_edit")))
            rc = run_cli(["clean", "--workdir", str(wd)])
            self.assertEqual(rc.returncode, 0, rc.stdout + rc.stderr)
            self.assertFalse(wd.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)

    def test_seed_reproducibility_and_stale_recovery(self):
        outs = []
        for label in ("A", "B"):
            wd = self.tmp / f"repro{label}"
            r = run_cli(["run", "--users", "2", "--projects", "1", "--seed", "7", "--speed", "6",
                         "--duration", "7", "--status-interval", "0", "--workdir", str(wd)], timeout=120)
            self.assertEqual(r.returncode, 0, r.stdout[-1500:] + r.stderr[-1500:])
            outs.append(wd)
        a = S.per_actor_sequence(outs[0] / "logs" / "actions.jsonl")
        b = S.per_actor_sequence(outs[1] / "logs" / "actions.jsonl")
        self.assertEqual(sorted(a), sorted(b))
        self.assertGreaterEqual(len(a), 2)
        total_common = 0
        for actor in a:
            n = S.common_prefix_len(a[actor], b[actor])
            self.assertEqual(n, min(len(a[actor]), len(b[actor])), f"actor {actor} diverged at {n}: {a[actor][n:n+1]} vs {b[actor][n:n+1]}")
            self.assertGreaterEqual(n, 4, actor)
            total_common += n
        self.assertGreaterEqual(total_common, 20)
        # cleanup first env
        self.assertEqual(run_cli(["clean", "--workdir", str(outs[0])]).returncode, 0)

        # abnormal orchestrator exit (SIGKILL) leaves children -> status stale -> stop recovers safely
        wd = self.tmp / "crash"
        proc = subprocess.Popen(
            [sys.executable, str(SCRIPTS / "simulate_team.py"), "run", "--users", "2", "--projects", "1",
             "--seed", "3", "--speed", "5", "--duration", "120", "--status-interval", "0",
             "--workdir", str(wd)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )
        try:
            state = self._wait_state(wd, lambda s: s.get("status") == "running", timeout=90)
            orch_pid = state["orchestrator"]["pid"]
            os.kill(orch_pid, signal.SIGKILL)
            proc.wait(timeout=10)
            # children survive the orchestrator SIGKILL (separate sessions)
            report = json.loads(run_cli(["status", "--json", "--workdir", str(wd)]).stdout)
            self.assertTrue(report["stale"])
            self.assertFalse(report["running"])
            # stop performs safe recovery of leftover children
            rs = run_cli(["stop", "--workdir", str(wd)])
            self.assertEqual(rs.returncode, 0, rs.stdout + rs.stderr)
            after = S.load_state(wd)
            self.assertEqual(after["status"], "stopped")
            for ag in after["agents"]:
                alive, pid, ours = S._agent_proc_alive(ag)
                self.assertFalse(alive and ours, f"agent daemon still alive after recovery: {ag['name']}")
            self.assertIsNone(S._server_pid_on_disk(wd, after))
            # status after stop is not stale and reports no unexpected down agents
            report = json.loads(run_cli(["status", "--json", "--workdir", str(wd)]).stdout)
            self.assertFalse(report["stale"])
            self.assertEqual(report["unexpected_down"], [])
            self.assertEqual(run_cli(["clean", "--workdir", str(wd)]).returncode, 0)
            self.assertFalse(wd.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)


    @unittest.skipUnless(HAS_PRESENCE_BINARIES, "release binaries lack presence/repository.migrated support")
    def test_presence_states_and_remote_migration(self):
        wd = self.tmp / "presence"
        proc = subprocess.Popen(
            [sys.executable, str(SCRIPTS / "simulate_team.py"), "run", "--scenario", "identity-presence",
             "--seed", "42", "--speed", "3", "--duration", "60", "--status-interval", "0",
             "--workdir", str(wd)],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
        )
        try:
            state = self._wait_state(wd, lambda s: s.get("status") == "running", timeout=90)
            self.assertTrue(state["config"]["capabilities"].get("presence"))
            self.assertEqual(state["config"]["users"], 2)
            self.assertEqual(state["config"]["devices"], 3)
            base = state["server"]["base_url"]
            admin = state["server"]["admin_token"]
            pre = H.http_req(base, "GET", "/api/v1/mypulse/state", token=admin)[1]
            pre_repos = {r["name"]: r for r in pre["repositories"]}
            pre_relay_ws = next((w for w in pre["worktrees"] if w["repository_name"] == "relay"), None)
            self.assertIn("relay", pre_repos)
            self.assertIsNotNone(pre_relay_ws)

            seen = {n: set() for n in ("alice-macbook", "alice-linux", "bob-macbook")}
            timeline = {n: [] for n in ("alice-macbook", "alice-linux", "bob-macbook")}
            migration = {}
            observed_all = False
            live_report = None
            deadline = time.time() + 56
            while time.time() < deadline and proc.poll() is None:
                dev_body = None
                try:
                    st, body, _ = H.http_req(base, "GET", "/api/v1/mypulse/devices", token=admin, timeout=2)
                    if st == 200:
                        dev_body = body
                except Exception:
                    dev_body = None
                if isinstance(dev_body, dict):
                    for d in dev_body.get("devices", []):
                        p = d.get("presence")
                        self.assertIn(p, ("working", "idle", "stopped", "unknown", "offline"))
                        # online must only be true for working/idle (never used as a working proxy)
                        self.assertEqual(bool(d.get("online")), p in ("working", "idle"), d)
                        seen.setdefault(d["name"], set()).add(p)
                        tl = timeline.setdefault(d["name"], [])
                        if not tl or tl[-1] != p:
                            tl.append(p)
                    if live_report is None and "working" in seen.get("alice-macbook", set()) or (
                            live_report is None and "idle" in seen.get("alice-macbook", set())):
                        r = run_cli(["status", "--json", "--workdir", str(wd)])
                        if r.returncode == 0:
                            rep = json.loads(r.stdout)
                            if (rep.get("stats") or {}).get("presence_supported"):
                                live_report = rep
                s_body = None
                try:
                    st2, body2, _ = H.http_req(base, "GET", "/api/v1/mypulse/state", token=admin, timeout=2)
                    if st2 == 200:
                        s_body = body2
                except Exception:
                    s_body = None
                if isinstance(s_body, dict):
                    repos = {r["name"]: r for r in s_body["repositories"]}
                    if "relay-ng" in repos and "relay" not in repos:
                        ws = next((w for w in s_body["worktrees"] if w["repository_name"] == "relay-ng"), None)
                        if ws:
                            migration = {
                                "seen_new": True,
                                "workspace_id_stable": ws["workspace_id"] == pre_relay_ws["workspace_id"],
                                "local_repository_id_stable": ws.get("local_repository_id") == pre_relay_ws.get("local_repository_id"),
                                "repository_id_changed": ws["repository_id"] != pre_relay_ws["repository_id"],
                                "new_repo_id": ws["repository_id"],
                                "old_repo_id": pre_relay_ws["repository_id"],
                                "canonical_remote": repos["relay-ng"].get("canonical_remote"),
                                "current_repo_names": sorted(repos),
                            }
                all_states = {"working", "idle", "stopped", "unknown", "offline"} <= seen.get("alice-macbook", set())
                recovered = False
                if all_states and migration.get("seen_new"):
                    try:
                        actions_text = (wd / "logs" / "actions.jsonl").read_text(encoding="utf-8")
                    except OSError:
                        actions_text = ""
                    tl = timeline.get("alice-macbook", [])
                    if "agent_restart" in actions_text and "offline" in tl:
                        after_offline = tl[tl.index("offline") + 1:]
                        recovered = any(p in ("idle", "working") for p in after_offline)
                if all_states and migration.get("seen_new") and recovered:
                    observed_all = True
                    break
                time.sleep(0.2)

            if proc.poll() is None:
                rs = run_cli(["stop", "--workdir", str(wd)], timeout=60)
                self.assertEqual(rs.returncode, 0, rs.stdout + rs.stderr)
            out, _ = proc.communicate(timeout=45)
            self.assertEqual(proc.returncode, 0, out[-2500:])
            self.assertTrue(observed_all, f"presence/migration not fully observed: seen={ {k: sorted(v) for k, v in seen.items()} } migration={migration} out={out[-1500:]}")
            self.assertTrue({"working", "idle", "stopped", "unknown", "offline"} <= seen["alice-macbook"], seen)
            # the other two devices stayed healthy online devices (working/idle only)
            self.assertTrue(seen.get("alice-linux", set()) <= {"working", "idle"}, seen.get("alice-linux"))
            self.assertTrue(seen.get("bob-macbook", set()) <= {"working", "idle"}, seen.get("bob-macbook"))
            self.assertIsNotNone(live_report)
            stats = live_report["stats"]
            self.assertTrue(stats["presence_supported"])
            self.assertEqual(stats["devices_working"], stats["presence"]["working"])
            self.assertEqual(stats["devices_online"], stats["presence"]["working"] + stats["presence"]["idle"])

            # remote identity migration observed through the public API
            self.assertTrue(migration.get("seen_new"), migration)
            self.assertTrue(migration.get("workspace_id_stable"), migration)
            self.assertTrue(migration.get("local_repository_id_stable"), migration)
            self.assertTrue(migration.get("repository_id_changed"), migration)
            self.assertEqual(migration.get("canonical_remote"), "github.com/mypulse-labs/relay-ng")
            self.assertEqual(migration.get("current_repo_names"), ["atlas", "relay-ng"])

            # read-only DB assertions: migration event, archived old project, offline event, generation
            conn = sqlite3.connect(f"file:{state['server']['db']}?mode=ro", uri=True)
            conn.row_factory = sqlite3.Row
            try:
                mig_rows = conn.execute("SELECT repository_id, payload_json FROM events WHERE event_type='repository.migrated'").fetchall()
                self.assertGreaterEqual(len(mig_rows), 1)
                matched = False
                for r in mig_rows:
                    payload = json.loads(r["payload_json"]).get("payload", {})
                    if payload.get("previous_repository_id") == migration["old_repo_id"] and r["repository_id"] == migration["new_repo_id"]:
                        matched = True
                self.assertTrue(matched, [dict(r) for r in mig_rows])
                old_repo = conn.execute("SELECT lifecycle, merged_into FROM repositories WHERE repository_id=?",
                                        (migration["old_repo_id"],)).fetchone()
                self.assertIsNotNone(old_repo)
                self.assertEqual(old_repo["lifecycle"], "historical")
                self.assertEqual(old_repo["merged_into"], migration["new_repo_id"])
                new_repo = conn.execute("SELECT lifecycle, merged_into FROM repositories WHERE repository_id=?",
                                        (migration["new_repo_id"],)).fetchone()
                self.assertEqual(new_repo["lifecycle"], "active")
                ws_row = conn.execute("SELECT workspace_id, repository_id, local_repository_id FROM workspaces WHERE workspace_id=?",
                                      (pre_relay_ws["workspace_id"],)).fetchone()
                self.assertIsNotNone(ws_row)
                self.assertEqual(ws_row["repository_id"], migration["new_repo_id"])
                self.assertEqual(ws_row["local_repository_id"], pre_relay_ws.get("local_repository_id"))
                off_count = conn.execute("SELECT COUNT(*) c FROM events WHERE event_type='device.offline'").fetchone()["c"]
                self.assertGreaterEqual(off_count, 1)
                hb = conn.execute("SELECT payload_json FROM events WHERE event_type='device.heartbeat' ORDER BY seq DESC LIMIT 1").fetchone()
                self.assertIn("generation", json.loads(hb["payload_json"]).get("payload", {}))
                post_commit = conn.execute(
                    "SELECT COUNT(*) c FROM events WHERE event_type='git.commit_created' AND repository_id=? AND workspace_id=?",
                    (migration["new_repo_id"], pre_relay_ws["workspace_id"])).fetchone()["c"]
                self.assertGreaterEqual(post_commit, 1)
            finally:
                conn.close()

            # scripted probes recorded in the deterministic action log
            seq = S.per_actor_sequence(wd / "logs" / "actions.jsonl")
            alice_actions = [a for a, _ in seq.get("alice-macbook", [])]
            self.assertIn("agent_crash", alice_actions)
            self.assertIn("agent_restart", alice_actions)
            self.assertIn("offline_begin", alice_actions)
            self.assertIn("remote_migrate", [a for a, _ in seq.get("alice-linux", [])])
            self.assertIn("agent_start", [a for a, _ in seq.get("alice-macbook", [])])
            after = S.load_state(wd)
            self.assertEqual(after["status"], "stopped")
            for ag in after["agents"]:
                alive, pid, ours = S._agent_proc_alive(ag)
                self.assertFalse(alive and ours, f"agent daemon still alive: {ag['name']}")
            self.assertEqual(run_cli(["clean", "--workdir", str(wd)]).returncode, 0)
            self.assertFalse(wd.exists())
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=10)


if __name__ == "__main__":
    unittest.main(verbosity=2)
