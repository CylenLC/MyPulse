#!/usr/bin/env python3
"""MyPulse lightweight real-team activity simulator (developer tool).

Starts an isolated MyPulse test server, real member/device enrollments, real
git repositories and real ``mypulse`` agent daemons, then drives them with
real filesystem + git + CLI operations following a seeded, reproducible
behaviour model (idle -> editing -> staging -> committing -> idle, plus
branch/worktree exploration, sessions, agent offline breaks and occasional
server pauses).

Usage:
  python3 scripts/simulate_team.py run --users 5 --projects 3
  python3 scripts/simulate_team.py run --users 10 --speed 5 --seed 42
  python3 scripts/simulate_team.py run --scenario collaborative
  python3 scripts/simulate_team.py run --scenario identity-presence --speed 3 --duration 60
  python3 scripts/simulate_team.py status [--json]
  python3 scripts/simulate_team.py stop
  python3 scripts/simulate_team.py clean

Everything lives under ``--workdir`` (default ``.team-sim`` in the repo root):
real server database, per-device ``--home`` directories, isolated repos,
logs and ``state.json``.  No production server, real user identity or real
remote is ever used; git push/fetch/pull are never executed.

``status`` reports device presence (working/idle/stopped/unknown/offline) when
the Agent/Server build exposes it (working is presence == working, never
derived from online).  ``identity-presence`` is a deterministic probe scenario
covering all five presence states and remote identity migration
(repository.migrated) with stable workspace_id / local_repository_id.

Standard library only.  See docs/team-simulator.md.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import re
import secrets
import shutil
import signal
import sqlite3
import sys
import threading
import time
import traceback
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import mypulse_harness as H  # noqa: E402

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_BIN_DIR = ROOT / "target" / "release"
DEFAULT_WORKDIR = ROOT / ".team-sim"
TOOL_ID = "mypulse-team-simulator"
TOOL_VERSION = 1
MARKER_FILE = ".team-sim-marker"
STATE_FILE = "state.json"
STOP_REQUEST = "stop.request"
CONFIG_FILE = "config.json"

SERVER_OFFLINE_TIMEOUT = 6
AGENT_CONFIG = {
    "discovery.auto_scan_home": "false",
    "discovery.scan_time_budget_ms": "500",
    "sharing.default_visibility": "team",
    "watcher.debounce_seconds": "1",
    "sync.flush_window_seconds": "1",
    "sync.heartbeat_seconds": "2",
    "sync.offline_timeout_seconds": str(SERVER_OFFLINE_TIMEOUT),
}

PRESENCE_STATES = ("working", "idle", "stopped", "unknown", "offline")
DEFAULT_HOUR_SECONDS = 20.0  # one simulated "hour" of the work-window cycle
SIGNAL_PREFIXES = ["feat", "fix", "feat", "refactor", "docs", "chore"]

# ---------------------------------------------------------------------------
# project templates
# ---------------------------------------------------------------------------

PROJECT_ORDER = ["atlas", "orbit", "relay", "beacon", "cipher", "delta", "ember", "flux", "grove", "helix"]
PROJECT_META = {
    "atlas": {"template": "python", "description": "团队协作后端服务"},
    "orbit": {"template": "typescript", "description": "团队动态看板前端"},
    "relay": {"template": "go", "description": "事件同步 SDK 与传输层"},
}
TEMPLATE_THEMES = {
    "python": ["auth", "storage", "sync", "retry", "metrics", "cache", "audit", "protocol"],
    "typescript": ["dashboard", "filters", "charts", "export", "theme", "timeline", "onboarding", "layout"],
    "go": ["client", "retry", "timeout", "transport", "backoff", "protocol", "api-guide", "changelog"],
}
THEME_DESC = {
    "auth": "鉴权流程", "storage": "存储层", "sync": "同步逻辑", "retry": "重试机制", "metrics": "指标采集",
    "cache": "缓存策略", "audit": "审计日志", "protocol": "协议编解码", "dashboard": "看板视图", "filters": "筛选逻辑",
    "charts": "图表组件", "export": "导出功能", "theme": "主题样式", "timeline": "时间线视图", "onboarding": "接入引导",
    "layout": "页面布局", "client": "客户端", "timeout": "超时处理", "transport": "传输层", "backoff": "退避策略",
    "api-guide": "API 文档", "changelog": "变更记录",
}
WORDS = ["cache", "retry", "token", "sync", "index", "query", "batch", "queue", "route", "filter",
         "metric", "audit", "chunk", "lease", "probe", "merge", "trace", "limit", "parse", "draft"]
COMMENTS = ["补充输入校验", "优化查询路径", "完善错误处理", "整理配置读取", "记录关键指标", "调整缓存策略"]


def theme_desc(theme: str) -> str:
    if theme in THEME_DESC:
        return THEME_DESC[theme]
    head = theme.split("-")[0]
    return THEME_DESC.get(head, f"{theme} 模块")


def project_files(name: str, template: str, description: str):
    """Return ``(files, editable, removable, create_dirs, dir_ext)`` for a template."""
    notes = {f"docs/notes/note_{i}.md": f"# 会议记录 {i}\n\n- 跟进事项 {i}\n" for i in (1, 2, 3)}
    if template == "python":
        pkg = name.replace("-", "_")
        files = {
            "README.md": f"# {name}\n\n{description}。\n\n## 开发\n\n- 核心模块位于 `src/{pkg}/`\n- 测试位于 `tests/`\n",
            f"src/{pkg}/__init__.py": f'"""{description}。"""\n\n__version__ = "0.1.0"\n',
            f"src/{pkg}/auth.py": 'def authenticate(token: str) -> bool:\n    """校验访问令牌。"""\n    return bool(token and len(token) > 8)\n',
            f"src/{pkg}/shared.py": "DEFAULT_LIMIT = 100\n\n\ndef chunked(items, size=DEFAULT_LIMIT):\n    \"\"\"按固定大小切分集合。\"\"\"\n    return [items[i:i + size] for i in range(0, len(items), size)]\n",
            f"src/{pkg}/storage.py": "class MemoryStore:\n    def __init__(self):\n        self._items = {}\n\n    def put(self, key, value):\n        self._items[key] = value\n",
            f"src/{pkg}/sync.py": 'def flush(pending):\n    """发送待同步事件。"""\n    return len(pending)\n',
            "tests/test_auth.py": f'from {pkg}.auth import authenticate\n\n\ndef test_rejects_empty():\n    assert not authenticate("")\n',
            "tests/test_storage.py": f'from {pkg}.storage import MemoryStore\n\n\ndef test_put():\n    store = MemoryStore()\n    store.put("k", 1)\n',
            "docs/architecture.md": f"# {name} 架构说明\n\n- 接入层\n- 领域层\n- 存储层\n",
            **notes,
        }
        editable = [f"src/{pkg}/shared.py", f"src/{pkg}/auth.py", f"src/{pkg}/storage.py",
                    f"src/{pkg}/sync.py", "README.md", "docs/architecture.md"]
        removable = sorted(notes)
        create_dirs = [f"src/{pkg}", "tests", "docs/notes"]
        dir_ext = {f"src/{pkg}": ".py", "tests": ".py", "docs/notes": ".md"}
    elif template == "typescript":
        files = {
            "README.md": f"# {name}\n\n{description}。\n\n## 开发\n\n- 组件位于 `src/components/`\n- 共享工具位于 `src/shared/`\n",
            "src/app.ts": f'export function bootstrap(): string {{\n  return "{name}";\n}}\n',
            "src/components/Board.tsx": "export function Board({ title }: { title: string }) {\n  return title;\n}\n",
            "src/shared/utils.ts": "export const DEFAULT_PAGE_SIZE = 20;\n\nexport function unique<T>(items: T[]): T[] {\n  return [...new Set(items)];\n}\n",
            "src/api/client.ts": "export async function fetchState(base: string) {\n  return fetch(`${base}/api/v1/mypulse/state`);\n}\n",
            "src/styles/theme.css": ":root {\n  --accent: #2f6feb;\n}\n",
            "tests/board.test.ts": 'import { Board } from "../src/components/Board";\n\nexport const smoke = () => Board({ title: "Board" });\n',
            "docs/design.md": f"# {name} 设计说明\n\n- 成员视图\n- 项目视图\n- 活动时间线\n",
            **notes,
        }
        editable = ["src/shared/utils.ts", "src/app.ts", "src/components/Board.tsx",
                    "src/api/client.ts", "README.md", "docs/design.md"]
        removable = sorted(notes)
        create_dirs = ["src/shared", "src/components", "tests", "docs/notes"]
        dir_ext = {"src/shared": ".ts", "src/components": ".tsx", "tests": ".ts", "docs/notes": ".md"}
    elif template == "go":
        files = {
            "README.md": f"# {name}\n\n{description}。\n\n## 开发\n\n- 客户端位于 `internal/client/`\n- 重试策略位于 `internal/retry/`\n",
            "go.mod": f"module github.com/mypulse-sim/{name}\n\ngo 1.22\n",
            "cmd/relay/main.go": 'package main\n\nimport "fmt"\n\nfunc main() {\n\tfmt.Println("relay")\n}\n',
            "internal/client/client.go": 'package client\n\nfunc New(name string) string {\n\treturn "client:" + name\n}\n',
            "internal/transport/transport.go": "package transport\n\nfunc Encode(payload string) []byte {\n\treturn []byte(payload)\n}\n",
            "internal/retry/retry.go": "package retry\n\nfunc Backoff(attempt int) int {\n\treturn attempt * attempt\n}\n",
            "internal/client/client_test.go": 'package client\n\nimport "testing"\n\nfunc TestNew(t *testing.T) {\n\t_ = New("relay")\n}\n',
            "docs/design.md": f"# {name} 设计说明\n\n- 批量上报\n- 指数退避\n- 幂等入库\n",
            **notes,
        }
        editable = ["internal/retry/retry.go", "internal/client/client.go", "internal/transport/transport.go",
                    "cmd/relay/main.go", "README.md", "docs/design.md"]
        removable = sorted(notes)
        create_dirs = ["internal/retry", "internal/client", "docs/notes"]
        dir_ext = {"internal/retry": ".go", "internal/client": ".go", "docs/notes": ".md"}
    else:
        raise ValueError(f"unknown project template: {template}")
    return files, editable, removable, create_dirs, dir_ext


class ProjectRuntime:
    def __init__(self, spec: dict):
        self.name = spec["name"]
        self.template = spec["template"]
        self.remote = spec["remote"]
        self.description = spec.get("description") or f"{self.name} 协作项目"
        self.themes = list(spec.get("themes") or TEMPLATE_THEMES[self.template])
        (self.files, self.editable, self.removable,
         self.create_dirs, self.dir_ext) = project_files(self.name, self.template, self.description)

    def commit_message(self, rng: random.Random, theme: str) -> str:
        scope = theme.split("-")[0]
        desc = theme_desc(theme)
        return rng.choice([
            f"feat({scope}): 完善{desc}",
            f"fix({scope}): 修复{desc}边界问题",
            f"refactor({scope}): 精简{desc}实现",
            f"test({scope}): 补充{desc}用例",
            f"chore({scope}): 调整{desc}配置",
        ])

    def objective(self, rng: random.Random, theme: str) -> str:
        desc = theme_desc(theme)
        return rng.choice([
            f"实现{desc}核心逻辑",
            f"重构{desc}接口",
            f"排查{desc}相关问题",
            f"完善{desc}测试覆盖",
        ])

    def summary(self, rng: random.Random, theme: str) -> str:
        desc = theme_desc(theme)
        return rng.choice([
            f"完成{desc}第一版实现并通过自测",
            f"修复{desc}边界问题并补充回归用例",
            f"重构{desc}，对外行为保持不变",
        ])


def _snippet(rel: str, word: str, value: int, counter: int, comment: str) -> str:
    suffix = Path(rel).suffix
    if suffix == ".py":
        return f'\n\ndef {word}_{counter}():\n    """{comment}"""\n    return {value}\n'
    if suffix in (".ts", ".tsx"):
        return f"\n\nexport function {word}{counter}(): number {{\n  return {value};\n}}\n"
    if suffix == ".go":
        return f"\n\nfunc {word}{counter}() int {{\n\treturn {value}\n}}\n"
    if suffix == ".md":
        return f"\n- {comment}：{word}-{counter}（示例值 {value}）\n"
    return f"\n# {word}-{counter} {value}\n"


def _burst_line(rel: str, word: str, value: int, counter: int, comment: str) -> str:
    suffix = Path(rel).suffix
    if suffix == ".md":
        return f"- {comment}（突发写入 {counter}，值 {value}）\n"
    if suffix == ".py":
        return f"# {comment} burst {counter} value={value}\n"
    if suffix == ".go":
        return f"// {comment} burst {counter} value={value}\n"
    return f"// {comment} burst {counter} value={value}\n"


def _new_file_content(rel: str, word: str, counter: int, comment: str) -> str:
    stem = Path(rel).stem
    suffix = Path(rel).suffix
    if suffix == ".py":
        return f'"""{comment}（{stem}）。"""\n\n\ndef run() -> int:\n    return {counter}\n'
    if suffix in (".ts", ".tsx"):
        return f"// {comment}（{stem}）\nexport const {word}{counter} = {counter};\n"
    if suffix == ".go":
        return f"// {comment}（{stem}）\npackage sim\n\nfunc {word}{counter}() int {{ return {counter} }}\n"
    return f"# {stem}\n\n{comment}（示例 {counter}）。\n"


# ---------------------------------------------------------------------------
# team model: default collaborative roster, generic generator, config loader
# ---------------------------------------------------------------------------

def seed_int(*parts) -> int:
    h = hashlib.sha256(":".join(str(p) for p in parts).encode("utf-8")).digest()
    return int.from_bytes(h[:8], "big")


def default_team_model() -> dict:
    def dev(label, projects):
        return {"label": label, "projects": [{"project": p, "branch": b} for p, b in projects]}

    return {
        "name": "collaborative",
        "seed": 42,
        "users": [
            {
                "handle": "alice", "name": "Alice Chen", "activity": 1.15, "pace": [3.0, 7.0], "idle": [1.5, 4.5],
                "work_hours": [4, 24], "work_phase": 0.50, "preferred_project": "atlas", "offline_prob": 0.03,
                "devices": [
                    dev("macbook", [("atlas", "feat/auth"), ("orbit", "feat/dashboard")]),
                    dev("linux", [("orbit", "docs/onboarding")]),
                ],
            },
            {
                "handle": "bob", "name": "Bob Li", "activity": 0.95, "pace": [3.5, 8.0], "idle": [2.0, 5.5],
                "work_hours": [5, 23], "work_phase": 0.22, "preferred_project": "atlas", "offline_prob": 0.04,
                "devices": [dev("macbook", [("atlas", "feat/storage"), ("relay", "feat/client")])],
            },
            {
                "handle": "carol", "name": "Carol Wang", "activity": 1.05, "pace": [3.0, 7.5], "idle": [1.5, 5.0],
                "work_hours": [6, 24], "work_phase": 0.72, "preferred_project": "atlas", "offline_prob": 0.035,
                "devices": [
                    dev("macbook", [("atlas", "fix/sync")]),
                    dev("studio", [("relay", "docs/api-guide")]),
                ],
            },
            {
                "handle": "dave", "name": "Dave Zhang", "activity": 0.8, "pace": [4.0, 9.0], "idle": [2.5, 6.5],
                "work_hours": [7, 24], "work_phase": 0.38, "preferred_project": "orbit", "offline_prob": 0.045,
                "devices": [dev("macbook", [("orbit", "feat/filters")])],
            },
            {
                "handle": "erin", "name": "Erin Liu", "activity": 0.9, "pace": [3.5, 8.5], "idle": [2.0, 6.0],
                "work_hours": [5, 23], "work_phase": 0.62, "preferred_project": "relay", "offline_prob": 0.04,
                "devices": [dev("linux", [("relay", "fix/timeout")])],
            },
        ],
        "projects": [
            {"name": "atlas", "template": "python", "description": PROJECT_META["atlas"]["description"],
             "worktrees": [{"device": "carol-macbook", "project": "atlas", "branch": "feat/cache", "slug": "cache"}]},
            {"name": "orbit", "template": "typescript", "description": PROJECT_META["orbit"]["description"],
             "worktrees": [{"device": "dave-macbook", "project": "orbit", "branch": "feat/export-csv", "slug": "export"}]},
            {"name": "relay", "template": "go", "description": PROJECT_META["relay"]["description"],
             "worktrees": [{"device": "bob-macbook", "project": "relay", "branch": "feat/backoff", "slug": "backoff"}]},
        ],
    }


USER_POOL = [
    ("alice", "Alice Chen"), ("bob", "Bob Li"), ("carol", "Carol Wang"), ("dave", "Dave Zhang"),
    ("erin", "Erin Liu"), ("frank", "Frank Wu"), ("grace", "Grace Zhou"), ("heidi", "Heidi Sun"),
    ("ivan", "Ivan Xu"), ("judy", "Judy Zhao"), ("karl", "Karl Ma"), ("lena", "Lena He"),
]
DEVICE_LABELS = ["macbook", "linux", "studio", "laptop", "desktop"]


def _project_spec(name: str, idx: int, template: str | None = None) -> dict:
    tpl = template or (PROJECT_META.get(name) or {}).get("template") or ["python", "typescript", "go"][idx % 3]
    desc = (PROJECT_META.get(name) or {}).get("description") or f"{name} 协作项目"
    return {
        "name": name, "template": tpl, "description": desc,
        "remote": f"https://github.com/mypulse-sim/{name}.git",
        "themes": list(TEMPLATE_THEMES[tpl]),
        "worktrees": [],
    }


def _pick_branch(project: str, template: str, user_index: int, slot: int, used: dict, themes=None) -> str:
    themes = themes or TEMPLATE_THEMES[template]
    prefix = SIGNAL_PREFIXES[(user_index + slot) % len(SIGNAL_PREFIXES)]
    theme = themes[(user_index * 2 + slot) % len(themes)]
    base = f"{prefix}/{theme}"
    branch = base
    n = 2
    while branch in used.setdefault(project, set()):
        branch = f"{base}-{n}"
        n += 1
    used[project].add(branch)
    return branch


def _gen_user(idx: int, project_specs: list, used: dict, rng: random.Random,
              handle: str | None = None, name: str | None = None, devices_auto: bool = True) -> dict:
    if handle is None:
        if idx < len(USER_POOL):
            handle, name = USER_POOL[idx]
        else:
            handle, name = f"simuser{idx + 1:02d}", f"Sim User {idx + 1:02d}"
    if name is None:
        name = f"Sim User {idx + 1:02d}"
    names = [p["name"] for p in project_specs]
    m = len(names)
    primary = names[idx % m]
    secondary = names[(idx + 1) % m] if (m > 1 and idx % 2 == 1) else None
    user_projects = [primary] + ([secondary] if secondary and secondary != primary else [])

    tpl_of = {p["name"]: p["template"] for p in project_specs}
    themes_of = {p["name"]: p.get("themes") for p in project_specs}
    devices = []
    # primary device
    proj_entries = []
    for slot, pname in enumerate(user_projects):
        proj_entries.append({
            "project": pname,
            "branch": _pick_branch(pname, tpl_of[pname], idx, slot, used, themes_of[pname]),
        })
    devices.append({"label": "macbook", "projects": proj_entries})
    if devices_auto and idx % 2 == 0 and (idx > 0 or len(project_specs) > 0):
        # second device: other project if any, otherwise a second clone of the same project
        extra_project = user_projects[-1]
        branch = _pick_branch(extra_project, tpl_of[extra_project], idx, len(proj_entries), used, themes_of[extra_project])
        # prefer a docs/* branch for the secondary device
        branch = f"docs/notes-{handle}" if f"docs/notes-{handle}" not in used.setdefault(extra_project, set()) else branch
        used[extra_project].add(branch)
        devices.append({"label": "linux", "projects": [{"project": extra_project, "branch": branch}]})

    pace_lo = round(rng.uniform(3.2, 4.6), 2)
    pace_hi = round(rng.uniform(pace_lo + 2.5, pace_lo + 5.5), 2)
    work_len = rng.choice([16, 17, 18, 19, 20])
    work_start = rng.randint(0, 24 - work_len)
    return {
        "handle": handle, "name": name,
        "activity": round(rng.uniform(0.8, 1.3), 2),
        "pace": [pace_lo, pace_hi],
        "idle": [round(rng.uniform(1.5, 2.5), 2), round(rng.uniform(4.0, 6.5), 2)],
        "work_hours": [work_start, work_start + work_len],
        "work_phase": round(rng.uniform(0.08, 0.92), 2),
        "preferred_project": primary,
        "offline_prob": round(rng.uniform(0.03, 0.05), 3),
        "devices": devices,
    }


def identity_presence_model() -> dict:
    """Small probe team for device presence + repository identity migration.

    - alice-macbook runs a scripted probe sequence covering all five device
      presence states: working (open session) -> idle (session finished) ->
      stopped (graceful mypulse stop) -> unknown/offline (SIGKILL crash until
      heartbeat timeout) -> online again after restart.
    - alice-linux changes its solo project's origin remote so the clone's
      repository_id migrates (repository.migrated) while workspace_id and
      local_repository_id stay stable; the old project row is archived.
    - bob-macbook on the shared project adds normal randomized collaboration.
    """
    def dev(label, projects):
        return {"label": label, "projects": [{"project": p, "branch": b} for p, b in projects]}

    base = {"activity": 1.0, "pace": [4.0, 7.0], "idle": [1.5, 3.5],
            "work_hours": [0, 23.5], "work_phase": 0.5, "offline_prob": 0.0}
    model = {
        "name": "identity-presence",
        "seed": 42,
        "projects": [
            {"name": "atlas", "template": "python", "description": PROJECT_META["atlas"]["description"],
             "remote": "https://github.com/mypulse-sim/atlas.git",
             "themes": list(TEMPLATE_THEMES["python"]), "worktrees": []},
            {"name": "relay", "template": "go", "description": PROJECT_META["relay"]["description"],
             "remote": "https://github.com/mypulse-sim/relay.git",
             "themes": list(TEMPLATE_THEMES["go"]), "worktrees": []},
        ],
        "users": [
            {**base, "handle": "alice", "name": "Alice Chen", "preferred_project": "atlas",
             "devices": [dev("macbook", [("atlas", "feat/auth")]), dev("linux", [("relay", "feat/client")])]},
            {**base, "handle": "bob", "name": "Bob Li", "preferred_project": "atlas",
             "devices": [dev("macbook", [("atlas", "feat/storage")])]},
        ],
        "probes": [
            {"device": "alice-macbook", "at": 2.0, "action": "session_start", "project": "atlas",
             "theme": "auth", "objective": "实现鉴权流程核心逻辑"},
            {"device": "alice-macbook", "at": 20.0, "action": "session_finish", "project": "atlas",
             "summary": "完成鉴权流程第一版实现并通过自测"},
            {"device": "alice-macbook", "at": 32.0, "action": "graceful_stop", "downtime_real": 5.5},
            {"device": "alice-macbook", "at": 56.0, "action": "crash", "downtime_real": 12.5},
            {"device": "alice-linux", "at": 8.0, "action": "remote_migrate", "project": "relay",
             "new_remote": "https://github.com/mypulse-labs/relay-ng.git"},
        ],
    }
    return validate_model(model)


def build_team_model(scenario: str = "collaborative", users: int = 5, projects: int = 3,
                     devices_per_user: int | None = None, seed: int = 42) -> dict:
    if scenario != "collaborative":
        raise ValueError(f"unknown scenario: {scenario} (supported: collaborative)")
    if users < 1:
        raise ValueError("--users must be >= 1")
    if projects < 1:
        raise ValueError("--projects must be >= 1")
    if projects > len(PROJECT_ORDER):
        raise ValueError(f"--projects must be <= {len(PROJECT_ORDER)}")
    if devices_per_user is not None and devices_per_user < 1:
        raise ValueError("--devices-per-user must be >= 1")

    project_specs = []
    for i in range(projects):
        name = PROJECT_ORDER[i]
        meta = PROJECT_META.get(name)
        if meta:
            spec = _project_spec(name, i, meta["template"])
            spec["themes"] = list(TEMPLATE_THEMES[meta["template"]])
        else:
            spec = _project_spec(name, i)
        project_specs.append(spec)

    used: dict[str, set] = {}
    for u in default_team_model()["users"]:
        for d in u["devices"]:
            for p in d["projects"]:
                used.setdefault(p["project"], set()).add(p["branch"])

    if users == 5 and projects == 3:
        model = default_team_model()
    else:
        rng = random.Random(seed_int(seed, "roster"))
        team_users = []
        if projects == 3 and users >= 5:
            base = default_team_model()
            # keep default project worktrees valid, then append generated users
            team_users = [u for u in base["users"]]
            project_specs = base["projects"]
            start = 5
        else:
            start = 0
        for idx in range(start, users):
            team_users.append(_gen_user(idx, project_specs, used, rng, devices_auto=(users > 1)))
        model = {"name": "collaborative", "seed": seed, "users": team_users, "projects": project_specs}

    model = json.loads(json.dumps(model))  # deep copy
    model["seed"] = seed
    if devices_per_user is not None:
        _apply_device_override(model, devices_per_user, seed, project_specs)
    return validate_model(model)


def _apply_device_override(model: dict, n: int, seed: int, project_specs: list) -> None:
    """Force every user to exactly ``n`` devices (keeps default roster memberships sane)."""
    rng = random.Random(seed_int(seed, "devices"))
    spec_by_name = {p["name"]: p for p in project_specs}
    for u in model["users"]:
        handle = u["handle"]
        devices = u["devices"]
        if len(devices) > n:
            removed = {f"{handle}-{d['label']}" for d in devices[n:]}
            u["devices"] = devices[:n]
            for p in model["projects"]:
                p["worktrees"] = [w for w in p.get("worktrees", []) if w.get("device") not in removed]
        while len(u["devices"]) < n:
            j = len(u["devices"])
            used_labels = {d["label"] for d in u["devices"]}
            label = next(l for l in DEVICE_LABELS if l not in used_labels)
            # choose the user's least-covered project for the extra device
            counts = {}
            for d in u["devices"]:
                for pr in d["projects"]:
                    counts[pr["project"]] = counts.get(pr["project"], 0) + 1
            user_projects = []
            for d in u["devices"]:
                for pr in d["projects"]:
                    if pr["project"] not in user_projects:
                        user_projects.append(pr["project"])
            target = min(user_projects, key=lambda pn: (counts.get(pn, 0), user_projects.index(pn)))
            existing_branches = {pr["branch"] for d in u["devices"] for pr in d["projects"] if pr["project"] == target}
            branch = f"docs/notes-{handle}-d{j}"
            while branch in existing_branches:
                branch += f"-{j}"
            u["devices"].append({"label": label, "projects": [{"project": target, "branch": branch}]})


def validate_model(model: dict) -> dict:
    """Validate + normalize a team model (built-in or loaded from --config)."""
    if not isinstance(model, dict):
        raise ValueError("team model must be an object")
    projects = model.get("projects")
    users = model.get("users")
    if not isinstance(projects, list) or not projects:
        raise ValueError("model.projects must be a non-empty list")
    if not isinstance(users, list) or not users:
        raise ValueError("model.users must be a non-empty list")
    name_re = re.compile(r"^[a-z0-9][a-z0-9-]*$")
    handle_re = re.compile(r"^[a-z0-9][a-z0-9_-]*$")
    branch_re = re.compile(r"^[A-Za-z0-9._/-]+$")
    slug_re = re.compile(r"^[a-z0-9][a-z0-9-]*$")

    norm_projects = []
    seen_projects = set()
    for i, p in enumerate(projects):
        if not isinstance(p, dict):
            raise ValueError("each project must be an object")
        pname = str(p.get("name", ""))
        if not name_re.match(pname) or pname in seen_projects:
            raise ValueError(f"invalid or duplicate project name: {pname!r}")
        seen_projects.add(pname)
        tpl = p.get("template") or (PROJECT_META.get(pname) or {}).get("template") or ["python", "typescript", "go"][i % 3]
        if tpl not in TEMPLATE_THEMES:
            raise ValueError(f"project {pname}: unknown template {tpl!r} (python|typescript|go)")
        remote = p.get("remote") or f"https://github.com/mypulse-sim/{pname}.git"
        if not isinstance(remote, str) or not (remote.startswith("https://") or remote.startswith("http://") or remote.startswith("git@")):
            raise ValueError(f"project {pname}: remote must be a fixed https/ssh URL, got {remote!r}")
        themes = p.get("themes") or list(TEMPLATE_THEMES[tpl])
        if not isinstance(themes, list) or not themes or not all(isinstance(t, str) and t for t in themes):
            raise ValueError(f"project {pname}: themes must be a non-empty list of strings")
        desc = p.get("description") or (PROJECT_META.get(pname) or {}).get("description") or f"{pname} 协作项目"
        norm_projects.append({
            "name": pname, "template": tpl, "remote": remote,
            "description": desc, "themes": themes, "worktrees": list(p.get("worktrees") or []),
        })

    norm_users = []
    seen_handles = set()
    all_device_names = set()
    for u in users:
        if not isinstance(u, dict):
            raise ValueError("each user must be an object")
        handle = str(u.get("handle", ""))
        if not handle_re.match(handle) or handle in seen_handles:
            raise ValueError(f"invalid or duplicate user handle: {handle!r}")
        seen_handles.add(handle)
        name = str(u.get("name") or handle)
        try:
            activity = float(u.get("activity", 1.0))
            pace = [float(x) for x in (u.get("pace") or [3.5, 8.5])]
            idle = [float(x) for x in (u.get("idle") or [2.0, 5.5])]
            wh = [float(x) for x in (u.get("work_hours") or [5, 23])]
            phase = float(u.get("work_phase", 0.5))
            offline_prob = float(u.get("offline_prob", 0.05))
        except (TypeError, ValueError) as exc:
            raise ValueError(f"user {handle}: invalid numeric profile: {exc}")
        if activity <= 0:
            raise ValueError(f"user {handle}: activity must be > 0")
        for label, pair in (("pace", pace), ("idle", idle)):
            if len(pair) != 2 or pair[0] < 0 or pair[1] < pair[0] or (label == "pace" and pair[0] <= 0):
                raise ValueError(f"user {handle}: {label} must be [min, max] with 0 <= min <= max (pace min > 0)")
        if len(wh) != 2 or not (0 <= wh[0] < wh[1] <= 24) or (wh[1] - wh[0]) < 1 or (wh[1] - wh[0]) > 23.5:
            raise ValueError(f"user {handle}: work_hours must be [start, end] with 0 <= start < end <= 24 and 1 <= length < 24")
        if not (0.05 <= phase <= 0.95):
            raise ValueError(f"user {handle}: work_phase must be within [0.05, 0.95]")
        if not (0 <= offline_prob <= 0.5):
            raise ValueError(f"user {handle}: offline_prob must be within [0, 0.5]")
        preferred = u.get("preferred_project") or ""
        devices = u.get("devices")
        if not isinstance(devices, list) or not devices:
            raise ValueError(f"user {handle}: at least one device is required")
        norm_devices = []
        seen_labels = set()
        for d in devices:
            if not isinstance(d, dict):
                raise ValueError(f"user {handle}: each device must be an object")
            label = str(d.get("label", ""))
            if not slug_re.match(label) or label in seen_labels:
                raise ValueError(f"user {handle}: invalid or duplicate device label {label!r}")
            seen_labels.add(label)
            dev_name = f"{handle}-{label}"
            if dev_name in all_device_names:
                raise ValueError(f"duplicate device name {dev_name}")
            all_device_names.add(dev_name)
            entries = d.get("projects")
            if not isinstance(entries, list) or not entries:
                raise ValueError(f"device {dev_name}: projects must be a non-empty list")
            norm_entries = []
            seen_proj = set()
            for e in entries:
                if isinstance(e, str):
                    e = {"project": e, "branch": f"feat/{handle}-{e}"}
                if not isinstance(e, dict):
                    raise ValueError(f"device {dev_name}: invalid project entry {e!r}")
                pname = str(e.get("project", ""))
                branch = str(e.get("branch", ""))
                if pname not in seen_projects:
                    raise ValueError(f"device {dev_name}: unknown project {pname!r}")
                if pname in seen_proj:
                    raise ValueError(f"device {dev_name}: project {pname} listed twice; use a worktree for another branch")
                if not branch_re.match(branch) or branch.startswith("-") or ".." in branch or branch.endswith("/"):
                    raise ValueError(f"device {dev_name}: invalid branch {branch!r}")
                seen_proj.add(pname)
                norm_entries.append({"project": pname, "branch": branch})
            norm_devices.append({"label": label, "projects": norm_entries})
        if not preferred:
            preferred = norm_devices[0]["projects"][0]["project"]
        if preferred not in seen_projects:
            raise ValueError(f"user {handle}: preferred_project {preferred!r} is not a known project")
        norm_users.append({
            "handle": handle, "name": name, "activity": activity, "pace": pace, "idle": idle,
            "work_hours": wh, "work_phase": phase, "preferred_project": preferred,
            "offline_prob": offline_prob, "devices": norm_devices,
        })

    device_info = {}
    for u in norm_users:
        for d in u["devices"]:
            device_info[f"{u['handle']}-{d['label']}"] = {
                "handle": u["handle"], "projects": {pr["project"]: pr["branch"] for pr in d["projects"]},
            }

    norm_projects_out = []
    for p in norm_projects:
        seen_wt_paths = set()
        seen_wt_branches = set()
        norm_wts = []
        for w in p.get("worktrees") or []:
            if not isinstance(w, dict):
                raise ValueError(f"project {p['name']}: worktree entry must be an object")
            dev_name = str(w.get("device", ""))
            branch = str(w.get("branch", ""))
            slug = str(w.get("slug", ""))
            if dev_name not in device_info:
                raise ValueError(f"project {p['name']}: worktree references unknown device {dev_name!r}")
            if p["name"] not in device_info[dev_name]["projects"]:
                raise ValueError(f"project {p['name']}: device {dev_name} has no checkout of {p['name']}")
            if not branch_re.match(branch) or branch.startswith("-") or ".." in branch:
                raise ValueError(f"project {p['name']}: invalid worktree branch {branch!r}")
            if not slug_re.match(slug):
                raise ValueError(f"project {p['name']}: invalid worktree slug {slug!r}")
            path_name = f"{p['name']}-wt-{slug}"
            if path_name in seen_wt_paths or branch in seen_wt_branches:
                raise ValueError(f"project {p['name']}: duplicate worktree path or branch ({path_name}, {branch})")
            if branch in device_info[dev_name]["projects"].values():
                raise ValueError(f"project {p['name']}: worktree branch {branch} already used by device {dev_name}")
            seen_wt_paths.add(path_name)
            seen_wt_branches.add(branch)
            norm_wts.append({"device": dev_name, "project": p["name"], "branch": branch, "slug": slug})
        p["worktrees"] = norm_wts
        norm_projects_out.append(p)

    remote_by_project = {p["name"]: p["remote"] for p in norm_projects_out}
    valid_probe_actions = {"session_start", "session_finish", "graceful_stop", "crash", "remote_migrate"}
    probes_in = model.get("probes") or []
    if not isinstance(probes_in, list):
        raise ValueError("model.probes must be a list")
    norm_probes = []
    for i, pr in enumerate(probes_in):
        if not isinstance(pr, dict):
            raise ValueError(f"probe {i}: must be an object")
        dev_name = str(pr.get("device", ""))
        if dev_name not in device_info:
            raise ValueError(f"probe {i}: unknown device {dev_name!r}")
        action = str(pr.get("action", ""))
        if action not in valid_probe_actions:
            raise ValueError(f"probe {i}: unknown action {action!r} (supported: {sorted(valid_probe_actions)})")
        try:
            at = float(pr.get("at", 0.0))
        except (TypeError, ValueError):
            raise ValueError(f"probe {i}: at must be a number")
        if at < 0 or at > 86400:
            raise ValueError(f"probe {i}: at must be within [0, 86400] logical seconds")
        entry = {"device": dev_name, "at": at, "action": action}
        if action in ("session_start", "session_finish", "remote_migrate"):
            project = str(pr.get("project", ""))
            if project not in device_info[dev_name]["projects"]:
                raise ValueError(f"probe {i}: device {dev_name} has no checkout of project {project!r}")
            entry["project"] = project
        if action == "session_start":
            entry["theme"] = str(pr.get("theme") or "")
            entry["objective"] = str(pr.get("objective") or "")
            if entry["theme"] and not slug_re.match(entry["theme"]):
                raise ValueError(f"probe {i}: invalid theme {entry['theme']!r}")
            if len(entry["objective"]) > 200:
                raise ValueError(f"probe {i}: objective is too long")
        elif action == "session_finish":
            entry["summary"] = str(pr.get("summary") or "")
            if len(entry["summary"]) > 200:
                raise ValueError(f"probe {i}: summary is too long")
        elif action in ("graceful_stop", "crash"):
            try:
                dt = float(pr.get("downtime_real", 3.0))
            except (TypeError, ValueError):
                raise ValueError(f"probe {i}: downtime_real must be a number")
            lo = 0.5 if action == "graceful_stop" else 2.0
            if not (lo <= dt <= 300):
                raise ValueError(f"probe {i}: {action} downtime_real must be within [{lo}, 300] seconds")
            entry["downtime_real"] = dt
        elif action == "remote_migrate":
            new_remote = str(pr.get("new_remote", ""))
            if not (new_remote.startswith("https://") or new_remote.startswith("http://") or new_remote.startswith("git@")):
                raise ValueError(f"probe {i}: new_remote must be a fixed https/http/ssh URL")
            if new_remote == remote_by_project[entry["project"]]:
                raise ValueError(f"probe {i}: new_remote must differ from the project's configured remote")
            entry["new_remote"] = new_remote
        norm_probes.append(entry)
    norm_probes.sort(key=lambda p: p["at"])

    return {
        "name": model.get("name") or "custom",
        "seed": int(model.get("seed", 42)),
        "users": norm_users,
        "projects": norm_projects_out,
        "probes": norm_probes,
    }


def load_team_config(path: str, seed_override=None) -> dict:
    data = json.loads(Path(path).read_text(encoding="utf-8"))
    if not isinstance(data, dict):
        raise ValueError("config file must contain a JSON object")
    model = {
        "name": data.get("name") or "custom",
        "seed": int(seed_override if seed_override is not None else data.get("seed", 42)),
        "users": data.get("users"),
        "projects": data.get("projects"),
        "probes": data.get("probes") or [],
    }
    return validate_model(model)


def model_summary(model: dict) -> dict:
    devices = []
    projects = []
    for p in model["projects"]:
        members = sorted({f"{u['handle']}" for u in model["users"] for d in u["devices"]
                          for pr in d["projects"] if pr["project"] == p["name"]})
        wts = [f"{w['device']}:{w['branch']}" for w in p.get("worktrees", [])]
        projects.append({
            "name": p["name"], "template": p["template"], "remote": p["remote"],
            "members": members, "worktrees": wts,
            "branches": sorted({pr["branch"] for u in model["users"] for d in u["devices"]
                                for pr in d["projects"] if pr["project"] == p["name"]} | {w["branch"] for w in p.get("worktrees", [])}),
        })
    for u in model["users"]:
        for d in u["devices"]:
            devices.append({
                "name": f"{u['handle']}-{d['label']}", "user": u["handle"], "label": d["label"],
                "projects": [{"project": pr["project"], "branch": pr["branch"]} for pr in d["projects"]],
            })
    return {"users": len(model["users"]), "devices": len(devices), "projects": projects,
            "device_list": devices, "seed": model["seed"], "probes": list(model.get("probes") or [])}


# ---------------------------------------------------------------------------
# action log + reproducibility helpers
# ---------------------------------------------------------------------------

class ActionLog:
    """Append-only JSONL of logical actions (wall-clock free for details)."""

    def __init__(self, path):
        self.path = Path(path)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self._fh = open(self.path, "a", encoding="utf-8")
        self._lock = threading.Lock()
        self.count = 0

    def record(self, actor, action, logical_t, detail=None, meta=None):
        with self._lock:
            self.count += 1
            rec = {
                "n": self.count, "wall_t": round(time.time(), 3),
                "logical_t": round(float(logical_t), 3),
                "actor": actor, "action": action, "detail": detail or {},
            }
            if meta:
                rec["meta"] = meta
            self._fh.write(json.dumps(rec, ensure_ascii=False, sort_keys=True) + "\n")
            self._fh.flush()
            return rec["n"]

    def close(self):
        with self._lock:
            try:
                self._fh.close()
            except Exception:
                pass


def per_actor_sequence(actions_path, include_controller=False) -> dict:
    """Return ``{actor: [[action, detail], ...]}`` in log order (for reproducibility checks)."""
    out: dict[str, list] = {}
    for line in Path(actions_path).read_text(encoding="utf-8").splitlines():
        if not line.strip():
            continue
        rec = json.loads(line)
        actor = rec["actor"]
        if not include_controller and actor.startswith("__"):
            continue
        out.setdefault(actor, []).append([rec["action"], rec.get("detail", {})])
    return out


def common_prefix_len(a: list, b: list) -> int:
    n = 0
    for x, y in zip(a, b):
        if x != y:
            break
        n += 1
    return n


# ---------------------------------------------------------------------------
# simulated device actor (the behaviour model)
# ---------------------------------------------------------------------------

class WorkspaceState:
    def __init__(self, project: ProjectRuntime, path: Path, branch: str, is_worktree: bool = False, slug: str | None = None):
        self.project = project
        self.path = Path(path)
        self.branch = branch
        self.is_worktree = is_worktree
        self.slug = slug
        self.dirty = False
        self.present = set(project.files.keys())
        self.tracked = set(project.files.keys())

    @property
    def name(self) -> str:
        return f"{self.project.name}-wt-{self.slug}" if self.is_worktree else self.project.name


class DeviceActor(threading.Thread):
    def __init__(self, sim: "TeamSimulator", user: dict, device: dict, agent, actor_id: str,
                 workspaces: list, projects: dict, device_root: Path, seed: int):
        super().__init__(name=f"actor-{actor_id}", daemon=True)
        self.sim = sim
        self.user = user
        self.device = device
        self.agent = agent
        self.actor_id = actor_id
        self.projects = projects
        self.device_root = Path(device_root)
        self.ws_list: list[WorkspaceState] = workspaces
        self.rng = random.Random(seed_int(seed, "actor", actor_id))
        self.logical_t = 0.0
        self.hour_seconds = sim.hour_seconds
        self.current_ws: WorkspaceState | None = None
        self.running = False
        self.active_sessions: dict = {}
        self.wt_counter = 0
        self.branch_counter = 0
        self.file_counter = 0
        self.op_counter = 0
        self.git_name = user["name"]
        self.git_email = f"{user['handle']}@sim.invalid"
        self.branches_by_project = {w.project.name: {w.branch} for w in workspaces}
        self.mode = "init"
        self.cycles_done = 0
        model = getattr(sim, "model", None) or {}
        self.probes = sorted(
            [dict(pr) for pr in (model.get("probes") or []) if pr.get("device") == actor_id],
            key=lambda pr: pr["at"],
        )
        self.probe_index = 0
        # workspaces whose sessions are controlled by scripted probes (normal cycles never
        # start or finish sessions there, so working -> idle transitions are deterministic)
        probe_session_projects = {pr["project"] for pr in self.probes
                                  if pr["action"] == "session_start" and pr.get("project")}
        self.probe_locked_ws: set = {w.name for w in workspaces
                                     if not w.is_worktree and w.project.name in probe_session_projects}

    # --- logging / runtime -------------------------------------------------
    def log(self, action, meta=None, **detail):
        self.sim.actions.record(self.actor_id, action, self.logical_t, detail, meta)

    def log_err(self, op, exc_or_msg):
        msg = str(exc_or_msg).replace("\n", " ")[:180]
        self.log("error", op=op, error=msg)

    def set_mode(self, mode, **extra):
        self.mode = mode
        fields = {"mode": mode, "expected_running": self.running}
        fields.update(extra)
        self.sim.set_agent_runtime(self.agent.name, **fields)

    # --- deterministic logical sleep --------------------------------------
    def _wait(self, dt: float) -> bool:
        dt = max(0.0, float(dt))
        if dt <= 0:
            return not self.sim.stop_event.is_set()
        target = self.logical_t + dt
        while self.logical_t < target - 1e-9:
            if self.sim.stop_event.is_set():
                return False
            remaining = target - self.logical_t
            chunk = min(remaining, max(0.02, 0.2 * self.sim.speed))
            if self.sim.stop_event.wait(chunk / self.sim.speed):
                return False
            self.logical_t += chunk
        self.logical_t = target
        return not self.sim.stop_event.is_set()

    # --- work-window model -------------------------------------------------
    def _h0(self) -> float:
        s, e = self.user["work_hours"]
        return s + (e - s) * self.user["work_phase"]

    def _virtual_hour(self) -> float:
        return (self._h0() + self.logical_t / self.hour_seconds) % 24.0

    def _in_work_hours(self) -> bool:
        s, e = self.user["work_hours"]
        h = self._virtual_hour()
        return (s - 1e-6) <= h < (e - 1e-6)

    # --- agent lifecycle ---------------------------------------------------
    def _start_agent(self, reason: str) -> bool:
        if self.sim.stop_event.is_set():
            return False
        try:
            self.agent.start(wait=True)
            self.running = True
            self.sim.set_agent_runtime(self.agent.name, expected_running=True)
            self.log("agent_start", reason=reason)
            self.sim.note_agent_event(self.agent.name, "start")
            self.set_mode("idle")
            return True
        except Exception as exc:
            self.log_err("agent_start", exc)
            self.set_mode("error")
            return False

    def _stop_agent(self, reason: str) -> None:
        if not self.running:
            return
        self.running = False
        self.sim.set_agent_runtime(self.agent.name, expected_running=False)
        try:
            self.agent.stop()
        except Exception as exc:
            self.log_err("agent_stop", exc)
        self.log("agent_stop", reason=reason)
        self.sim.note_agent_event(self.agent.name, "stop")

    # --- thread main -------------------------------------------------------
    def run(self):
        try:
            self.set_mode("starting", expected_running=False)
            delay = self.rng.uniform(0.0, 1.2)
            if not self._wait(delay):
                return
            if not self._start_agent("initial"):
                return
            self._loop()
        except Exception:
            try:
                self.log_err("actor_crash", traceback.format_exc().splitlines()[-1])
            except Exception:
                pass
        finally:
            self.set_mode("exited", expected_running=self.running)

    def _loop(self):
        while not self.sim.stop_event.is_set():
            if not self._run_due_probes():
                break
            if not self._in_work_hours():
                self._off_hours()
                continue
            if not self.running:
                if not self._start_agent("resume"):
                    self._wait(1.0)
                    continue
            try:
                self._cycle()
            except Exception as exc:
                self.log_err("cycle", f"{type(exc).__name__}: {exc}")
                self._wait(1.0)

    def _off_hours(self):
        if self.active_sessions:
            for key in list(self.active_sessions):
                self._finish_session(key)
        self.log("offline_begin", reason="off_hours")
        self._stop_agent("off_hours")
        self.set_mode("offline:off_hours")
        s, e = self.user["work_hours"]
        h = self._virtual_hour()
        remain_h = (s - h) if h < s else ((24.0 - h + s) if h >= e else 0.0)
        if remain_h <= 1e-4:
            remain_h = 1e-4
        remain_s = remain_h * self.hour_seconds
        while remain_s > 0 and not self.sim.stop_event.is_set():
            step = min(remain_s, 5.0)
            if not self._wait(step):
                return
            remain_s -= step
        if self.sim.stop_event.is_set():
            return
        self.log("offline_end", reason="off_hours")
        self._start_agent("resume_off_hours")

    # --- helpers -----------------------------------------------------------
    def _project(self, ws: WorkspaceState) -> ProjectRuntime:
        return ws.project

    def _git(self, ws: WorkspaceState, *args, check=True):
        return H.git(ws.path, *args, check=check, name=self.git_name, email=self.git_email)

    def _pick_existing(self, ws: WorkspaceState, candidates: list):
        return [c for c in candidates if c in ws.present and (ws.path / c).exists()]

    # --- one work cycle ----------------------------------------------------
    def _cycle(self):
        rng = self.rng
        activity = max(0.3, self.user["activity"])
        step_pace = rng.uniform(*self.user["pace"]) / activity
        step_pace = min(max(step_pace, 0.35), 5.0)

        # 1. idle
        idle_s = rng.uniform(*self.user["idle"]) / activity
        self.set_mode("idle")
        self.log("idle", seconds=round(idle_s, 2))
        if not self._wait(idle_s):
            return

        # 2. occasional long offline break (agent stopped, then restarted);
        #    only after the device has completed at least one work cycle.
        if self.cycles_done >= 1 and rng.random() < self.user["offline_prob"]:
            self._offline_break()
            return

        # 3. branch / worktree exploration while the tree is clean
        explore = rng.random()
        if explore < 0.10:
            self._maybe_add_worktree()
        elif explore < 0.16:
            self._maybe_remove_worktree()
        elif explore < 0.26:
            self._maybe_switch_branch()
        if self.sim.stop_event.is_set():
            return

        # 4. choose a workspace (project / worktree switching)
        ws = self._choose_workspace()
        project = self._project(ws)

        # 5. maybe start a work session here
        self._maybe_session_start(ws)

        # 6. editing (1-4 real file operations)
        n_ops = rng.choices([1, 2, 3, 4], weights=[40, 32, 18, 10])[0]
        self.set_mode(f"working:editing")
        for i in range(n_ops):
            kind = rng.choices(["modify", "burst", "create", "rename", "delete"], weights=[42, 16, 20, 8, 8])[0]
            self._do_edit(ws, kind)
            if i + 1 < n_ops:
                if not self._wait(min(step_pace, max(0.4, rng.uniform(0.5, 1.4) * step_pace))):
                    return

        # 7. staging
        if rng.random() < 0.82:
            self.set_mode("working:staging")
            if not self._wait(min(step_pace, rng.uniform(0.5, 1.3))):
                return
            self._do_stage(ws)
            if rng.random() < 0.25:
                if not self._wait(min(step_pace, rng.uniform(0.3, 0.8))):
                    return
                self.set_mode("working:editing")
                self._do_edit(ws, "modify")

        # 8. committing
        if rng.random() < 0.80:
            self.set_mode("working:committing")
            if not self._wait(min(step_pace, rng.uniform(0.5, 1.2))):
                return
            self._do_commit(ws)
            self._maybe_finish_session(ws, 0.35)

        # 9. occasionally finish the session after a WIP cycle
        if self.active_sessions:
            self._maybe_finish_session(ws, 0.12)
        self.cycles_done += 1
        self.set_mode("idle")

    def _offline_break(self):
        if self.active_sessions:
            for key in list(self.active_sessions):
                self._finish_session(key)
        self.log("offline_begin", reason="break")
        self._stop_agent("break")
        self.set_mode("offline:break")
        dur = self.rng.uniform(25.0, 45.0)
        if not self._wait(dur):
            return
        self.log("offline_end", reason="break")
        self._start_agent("resume_break")

    # --- workspace selection ----------------------------------------------
    def _choose_workspace(self) -> WorkspaceState:
        rng = self.rng
        weights = []
        for w in self.ws_list:
            wt = 1.0
            if w.project.name == self.user["preferred_project"]:
                wt *= 2.2
            if w is self.current_ws:
                wt *= 1.5
            if w.is_worktree:
                wt *= 0.85
            weights.append(wt)
        ws = rng.choices(self.ws_list, weights=weights, k=1)[0]
        if self.current_ws is not None and ws is not self.current_ws:
            self.set_mode("working:switching")
            self.log("switch_project", to=ws.name, project=ws.project.name, branch=ws.branch)
            self._wait(rng.uniform(0.6, 1.8))
        self.current_ws = ws
        return ws

    # --- file / git operations --------------------------------------------
    def _do_edit(self, ws: WorkspaceState, kind: str):
        project = self._project(ws)
        if kind == "modify":
            self._op_modify(ws)
        elif kind == "burst":
            self._op_burst(ws)
        elif kind == "create":
            self._op_create(ws)
        elif kind == "rename":
            self._op_rename(ws)
        elif kind == "delete":
            self._op_delete(ws)

    def _op_modify(self, ws: WorkspaceState):
        project = self._project(ws)
        rng = self.rng
        cands = self._pick_existing(ws, project.editable)
        if not cands:
            self._op_create(ws)
            return
        weights = [2.6 if f == project.editable[0] else 1.0 for f in cands]
        rel = rng.choices(cands, weights=weights, k=1)[0]
        self.op_counter += 1
        word = rng.choice(WORDS)
        value = rng.randint(1, 999)
        comment = rng.choice(COMMENTS)
        snippet = _snippet(rel, word, value, self.op_counter, comment)
        try:
            H.append_file(ws.path / rel, snippet)
        except Exception as exc:
            self.log_err("edit", exc)
            return
        ws.dirty = True
        self.log("edit", project=project.name, workspace=ws.name, branch=ws.branch,
                 file=rel, added=snippet.count("\n"))

    def _op_burst(self, ws: WorkspaceState):
        project = self._project(ws)
        rng = self.rng
        cands = self._pick_existing(ws, project.editable)
        if not cands:
            self._op_create(ws)
            return
        weights = [2.0 if f == project.editable[0] else 1.0 for f in cands]
        rel = rng.choices(cands, weights=weights, k=1)[0]
        writes = rng.randint(3, 5)
        self.op_counter += 1
        word = rng.choice(WORDS)
        value = rng.randint(1, 999)
        comment = rng.choice(COMMENTS)
        try:
            for i in range(writes):
                H.append_file(ws.path / rel, _burst_line(rel, word, value + i, self.op_counter * 10 + i, comment))
                if i + 1 < writes:
                    time.sleep(rng.uniform(0.04, 0.09))
        except Exception as exc:
            self.log_err("burst", exc)
            return
        ws.dirty = True
        self.log("burst_edit", project=project.name, workspace=ws.name, branch=ws.branch,
                 file=rel, writes=writes)

    def _op_create(self, ws: WorkspaceState):
        project = self._project(ws)
        rng = self.rng
        d = rng.choice(project.create_dirs)
        ext = project.dir_ext[d]
        word = rng.choice(WORDS)
        self.file_counter += 1
        rel = f"{d}/{word}_{self.file_counter}{ext}"
        n = 2
        while rel in ws.present or (ws.path / rel).exists():
            rel = f"{d}/{word}_{self.file_counter}_{n}{ext}"
            n += 1
        comment = rng.choice(COMMENTS)
        try:
            H.write_file(ws.path / rel, _new_file_content(rel, word, self.file_counter, comment))
        except Exception as exc:
            self.log_err("create", exc)
            return
        ws.present.add(rel)
        ws.dirty = True
        self.log("create", project=project.name, workspace=ws.name, branch=ws.branch, file=rel)

    def _op_rename(self, ws: WorkspaceState):
        project = self._project(ws)
        rng = self.rng
        hot = set(project.editable)
        cands = sorted(f for f in ws.present if f not in hot and (ws.path / f).exists())
        if not cands:
            self._op_modify(ws)
            return
        rel = rng.choice(cands)
        p = Path(rel)
        new_rel = None
        for _ in range(6):
            word = rng.choice(WORDS)
            cand = f"{p.parent.as_posix()}/{p.stem}_{word}{p.suffix}" if p.parent.as_posix() != "." else f"{p.stem}_{word}{p.suffix}"
            if cand not in ws.present and not (ws.path / cand).exists():
                new_rel = cand
                break
        if new_rel is None:
            self._op_modify(ws)
            return
        was_tracked = rel in ws.tracked
        try:
            if was_tracked:
                r = self._git(ws, "mv", rel, new_rel, check=False)
                if r.returncode != 0:
                    raise RuntimeError(r.stderr.strip() or r.stdout.strip())
            else:
                os.rename(ws.path / rel, ws.path / new_rel)
        except Exception as exc:
            self.log_err("rename", exc)
            return
        ws.present.discard(rel)
        ws.present.add(new_rel)
        ws.tracked.discard(rel)
        if was_tracked:
            ws.tracked.add(new_rel)
        ws.dirty = True
        self.log("rename", project=project.name, workspace=ws.name, branch=ws.branch,
                 file_from=rel, file_to=new_rel)

    def _op_delete(self, ws: WorkspaceState):
        project = self._project(ws)
        rng = self.rng
        removable = self._pick_existing(ws, project.removable)
        untracked = sorted(f for f in (ws.present - ws.tracked) if (ws.path / f).exists())
        cands = sorted(set(removable) | set(untracked))
        if not cands:
            self._op_modify(ws)
            return
        rel = rng.choice(cands)
        try:
            os.remove(ws.path / rel)
        except Exception as exc:
            self.log_err("delete", exc)
            return
        ws.present.discard(rel)
        ws.tracked.discard(rel)
        ws.dirty = True
        self.log("delete", project=project.name, workspace=ws.name, branch=ws.branch, file=rel)

    def _do_stage(self, ws: WorkspaceState):
        rng = self.rng
        project = self._project(ws)
        mode = "all" if rng.random() < 0.55 else "file"
        if mode == "all":
            r = self._git(ws, "add", "-A", check=False)
            if r.returncode == 0:
                self.log("stage", project=project.name, workspace=ws.name, branch=ws.branch,
                         mode="all", files=len(ws.present))
            else:
                self.log_err("stage", r.stderr.strip() or r.stdout.strip())
            return
        tracked_cands = self._pick_existing(ws, project.editable)
        untracked = sorted(f for f in (ws.present - ws.tracked) if (ws.path / f).exists())
        cands = sorted(set(tracked_cands) | set(untracked))
        if not cands:
            self.log_err("stage", "no candidate file")
            return
        rel = rng.choice(cands)
        r = self._git(ws, "add", "-A", "--", rel, check=False)
        if r.returncode == 0:
            self.log("stage", project=project.name, workspace=ws.name, branch=ws.branch,
                     mode="file", file=rel)
        else:
            self.log_err("stage", r.stderr.strip() or r.stdout.strip())

    def _do_commit(self, ws: WorkspaceState):
        rng = self.rng
        project = self._project(ws)
        theme = rng.choice(project.themes)
        msg = project.commit_message(rng, theme)
        r1 = self._git(ws, "add", "-A", check=False)
        if r1.returncode != 0:
            self.log_err("commit_add", r1.stderr.strip() or r1.stdout.strip())
            return
        r2 = self._git(ws, "commit", "-qm", msg, check=False)
        if r2.returncode != 0:
            out = (r2.stdout + " " + r2.stderr).strip()
            if "nothing to commit" not in out and "nothing added to commit" not in out:
                self.log_err("commit", out)
            else:
                self.log("commit_skip", project=project.name, workspace=ws.name, branch=ws.branch)
            ws.dirty = False
            return
        meta = {}
        rh = self._git(ws, "rev-parse", "--short", "HEAD", check=False)
        if rh.returncode == 0:
            meta["head"] = rh.stdout.strip()
        ws.dirty = False
        ws.tracked = set(ws.present)
        self.log("commit", meta=meta, project=project.name, workspace=ws.name, branch=ws.branch,
                 message=msg, files=len(ws.present))

    # --- branch / worktree operations -------------------------------------
    def _maybe_add_worktree(self):
        rng = self.rng
        linked_projects = {w.project.name for w in self.ws_list if w.is_worktree}
        mains = [w for w in self.ws_list if not w.is_worktree and w.project.name not in linked_projects]
        if not mains:
            return
        main_ws = rng.choice(mains)
        project = main_ws.project
        self.wt_counter += 1
        n = self.wt_counter
        theme = rng.choice(project.themes)
        slug = f"{theme}-{n}"
        handle = self.user["handle"]
        branch = f"feat/{theme}-{handle}-wt{n}"
        used = self.branches_by_project.setdefault(project.name, set())
        while branch in used:
            n += 1
            branch = f"feat/{theme}-{handle}-wt{n}"
        path = self.device_root / f"{project.name}-wt-{slug}"
        k = 2
        while path.exists() or any(w.path == path for w in self.ws_list):
            slug = f"{theme}-{n}-{k}"
            path = self.device_root / f"{project.name}-wt-{slug}"
            k += 1
        self.set_mode("working:branch")
        try:
            r = self._git(main_ws, "worktree", "add", "-q", "-b", branch, str(path), check=False)
            if r.returncode != 0:
                raise RuntimeError(r.stderr.strip() or r.stdout.strip())
        except Exception as exc:
            self.log_err("worktree_add", exc)
            return
        ws = WorkspaceState(project, path, branch, is_worktree=True, slug=slug)
        self.ws_list.append(ws)
        used.add(branch)
        self.current_ws = ws
        self.log("worktree_add", project=project.name, branch=branch, worktree=f"{project.name}-wt-{slug}",
                 base=main_ws.name)
        self.sim.note_workspace_event(self.agent.name, "worktree_add")

    def _maybe_remove_worktree(self):
        rng = self.rng
        linked = [w for w in self.ws_list if w.is_worktree]
        if not linked:
            return
        ws = rng.choice(linked)
        key = ws.name
        if key in self.active_sessions:
            self._finish_session(key)
        main_ws = next((w for w in self.ws_list if not w.is_worktree and w.project.name == ws.project.name), None)
        if main_ws is None:
            return
        self.set_mode("working:branch")
        try:
            r = self._git(main_ws, "worktree", "remove", "--force", str(ws.path), check=False)
            if r.returncode != 0:
                raise RuntimeError(r.stderr.strip() or r.stdout.strip())
        except Exception as exc:
            self.log_err("worktree_remove", exc)
            return
        self._git(main_ws, "branch", "-D", ws.branch, check=False)
        self.ws_list.remove(ws)
        if self.current_ws is ws:
            self.current_ws = main_ws
        self.branches_by_project.get(ws.project.name, set()).discard(ws.branch)
        self.log("worktree_remove", project=ws.project.name, branch=ws.branch, worktree=ws.name)
        self.sim.note_workspace_event(self.agent.name, "worktree_remove")

    def _maybe_switch_branch(self):
        rng = self.rng
        ws = self.current_ws or rng.choice(self.ws_list)
        if ws.dirty:
            return
        project = ws.project
        used = self.branches_by_project.setdefault(project.name, set())
        checked_out = {w.branch for w in self.ws_list if w.project.name == project.name}
        others = sorted(b for b in used if b != ws.branch and b not in checked_out)
        create = rng.random() < 0.5 or not others
        self.set_mode("working:branch")
        try:
            if create:
                self.branch_counter += 1
                n = self.branch_counter
                theme = rng.choice(project.themes)
                prefix = rng.choice(SIGNAL_PREFIXES)
                handle = self.user["handle"]
                branch = f"{prefix}/{theme}-{handle}-{n}"
                while branch in used:
                    n += 1
                    branch = f"{prefix}/{theme}-{handle}-{n}"
                r = self._git(ws, "checkout", "-q", "-b", branch, check=False)
                if r.returncode != 0:
                    raise RuntimeError(r.stderr.strip() or r.stdout.strip())
                prev = ws.branch
                ws.branch = branch
                used.add(branch)
                self.current_ws = ws
                self.log("branch_create", project=project.name, workspace=ws.name,
                         branch=branch, previous=prev)
            else:
                branch = rng.choice(others)
                r = self._git(ws, "checkout", "-q", branch, check=False)
                if r.returncode != 0:
                    raise RuntimeError(r.stderr.strip() or r.stdout.strip())
                prev = ws.branch
                ws.branch = branch
                self.current_ws = ws
                self.log("branch_switch", project=project.name, workspace=ws.name,
                         branch=branch, previous=prev)
        except Exception as exc:
            self.log_err("branch", exc)
            return
        self._wait(rng.uniform(0.8, 2.0))

    # --- scripted probes (identity / presence scenario) --------------------
    def _probe_workspace(self, project_name: str):
        ws = next((w for w in self.ws_list if w.project.name == project_name and not w.is_worktree), None)
        if ws is None:
            ws = next((w for w in self.ws_list if w.project.name == project_name), None)
        return ws

    def _run_due_probes(self) -> bool:
        while self.probe_index < len(self.probes) and not self.sim.stop_event.is_set():
            pr = self.probes[self.probe_index]
            if pr["at"] > self.logical_t + 1e-6:
                break
            self.probe_index += 1
            try:
                self._execute_probe(pr)
            except Exception as exc:
                self.log_err(f"probe_{pr['action']}", f"{type(exc).__name__}: {exc}")
        return not self.sim.stop_event.is_set()

    def _execute_probe(self, pr: dict):
        action = pr["action"]
        if action == "session_start":
            ws = self._probe_workspace(pr["project"])
            if ws is None:
                self.log_err("probe_session_start", f"no workspace for {pr['project']}")
                return
            self.probe_locked_ws.add(ws.name)
            self._start_session(ws, theme=pr.get("theme") or None, objective=pr.get("objective") or None)
        elif action == "session_finish":
            ws = self._probe_workspace(pr["project"])
            if ws is None:
                return
            self._finish_session(ws.name, summary=pr.get("summary") or None)
        elif action in ("graceful_stop", "crash"):
            if not self.running and not self._start_agent("probe_resume"):
                return
            downtime = float(pr["downtime_real"])
            if action == "graceful_stop":
                self.log("offline_begin", reason="probe_stop")
                self._stop_agent("probe_stop")
                self.set_mode("offline:probe")
                if not self._wait(downtime * self.sim.speed):
                    return
                self.log("offline_end", reason="probe_stop")
                self._start_agent("resume_probe")
            else:
                self.log("agent_crash", downtime_s=round(downtime, 2))
                self.running = False
                self.sim.set_agent_runtime(self.agent.name, expected_running=False)
                self.set_mode("offline:crash")
                try:
                    self.agent.kill9()
                except Exception as exc:
                    self.log_err("agent_crash", exc)
                if not self._wait(downtime * self.sim.speed):
                    return
                self.log("agent_restart", reason="crash")
                self._start_agent("resume_crash")
        elif action == "remote_migrate":
            ws = self._probe_workspace(pr["project"])
            if ws is None:
                return
            old_remote = ws.project.remote
            self.set_mode("working:migrating")
            r = self._git(ws, "remote", "set-url", "origin", pr["new_remote"], check=False)
            if r.returncode != 0:
                self.log_err("remote_migrate", r.stderr.strip() or r.stdout.strip())
                return
            self.log("remote_migrate", project=ws.project.name, workspace=ws.name, branch=ws.branch,
                     previous_remote=old_remote, new_remote=pr["new_remote"])
            self.agent.discover_json()
            if not self._wait(2.0):
                return
            # real post-migration work: events must resolve to the new repository id
            self._op_modify(ws)
            if not self._wait(1.2):
                return
            self._do_stage(ws)
            if not self._wait(0.8):
                return
            self._do_commit(ws)
        else:
            self.log_err("probe", f"unknown action {action}")

    # --- sessions ----------------------------------------------------------
    def _start_session(self, ws: WorkspaceState, theme: str | None = None, objective: str | None = None) -> bool:
        rng = self.rng
        if theme is None:
            theme = rng.choice(ws.project.themes)
        if not objective:
            objective = ws.project.objective(rng, theme)
        r = self.agent.cli("session", "start", "--objective", objective, cwd=ws.path, timeout=20)
        if r.returncode == 0:
            self.active_sessions[ws.name] = {"objective": objective, "theme": theme, "ws": ws}
            self.log("session_start", project=ws.project.name, workspace=ws.name,
                     branch=ws.branch, objective=objective)
            return True
        self.log_err("session_start", (r.stderr or r.stdout).strip())
        return False

    def _maybe_session_start(self, ws: WorkspaceState):
        rng = self.rng
        key = ws.name
        if key in self.active_sessions or key in self.probe_locked_ws or len(self.active_sessions) >= 2:
            return
        if rng.random() >= 0.45:
            return
        self._start_session(ws)

    def _maybe_finish_session(self, ws: WorkspaceState, prob: float):
        key = ws.name
        if key not in self.active_sessions or key in self.probe_locked_ws:
            return
        if self.rng.random() < prob:
            self._finish_session(key)

    def _finish_session(self, key: str, summary: str | None = None):
        info = self.active_sessions.get(key)
        if not info:
            return
        ws: WorkspaceState = info["ws"]
        if summary is None:
            summary = ws.project.summary(self.rng, info["theme"])
        r = self.agent.cli("session", "finish", "--summary", summary, cwd=ws.path, timeout=20)
        if r.returncode != 0:
            self.log_err("session_finish", (r.stderr or r.stdout).strip())
        else:
            self.log("session_finish", project=ws.project.name, workspace=ws.name,
                     branch=ws.branch, summary=summary)
        self.active_sessions.pop(key, None)


# ---------------------------------------------------------------------------
# stats / status helpers
# ---------------------------------------------------------------------------

def collect_stats(base: str, admin: str, db_path=None) -> dict:
    out = {"ok": False}
    try:
        st, body, _ = H.http_req(base, "GET", "/api/v1/mypulse/state", token=admin, timeout=3.0)
    except Exception as exc:
        out["error"] = str(exc)[:120]
        return out
    if st != 200 or not isinstance(body, dict):
        out["error"] = f"HTTP {st}"
        return out
    members = body.get("members") or []
    devices = [d for m in members for d in (m.get("devices") or [])]
    presence_supported = False
    presence_counts = {state: 0 for state in PRESENCE_STATES}
    for d in devices:
        p = d.get("presence")
        if isinstance(p, str):
            presence_supported = True
            presence_counts[p] = presence_counts.get(p, 0) + 1
    out.update({
        "ok": True, "cursor": body.get("cursor"),
        "members": len(members), "members_online": sum(1 for m in members if m.get("online")),
        "devices": len(devices), "devices_online": sum(1 for d in devices if d.get("online")),
        "presence_supported": presence_supported,
        "presence": presence_counts if presence_supported else {},
        # "working" is presence == working; never derived from online (online also covers idle)
        "devices_working": presence_counts["working"] if presence_supported else None,
        "repositories": len(body.get("repositories") or []),
        "worktrees": len(body.get("worktrees") or []),
        "sessions": len(body.get("sessions") or []),
        "activity": len(body.get("activity") or []),
        "overlaps": len(body.get("overlaps") or []),
    })
    if db_path and Path(db_path).exists():
        try:
            conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True, timeout=2)
            try:
                out["events"] = conn.execute("SELECT COUNT(*) FROM events").fetchone()[0]
                out["duplicate_event_ids"] = conn.execute(
                    "SELECT COUNT(*) FROM (SELECT event_id FROM events GROUP BY event_id HAVING COUNT(*) > 1)"
                ).fetchone()[0]
                try:
                    out["migration_events"] = conn.execute(
                        "SELECT COUNT(*) FROM events WHERE event_type='repository.migrated'"
                    ).fetchone()[0]
                    out["offline_events"] = conn.execute(
                        "SELECT COUNT(*) FROM events WHERE event_type='device.offline'"
                    ).fetchone()[0]
                except Exception:
                    pass
                try:
                    out["repositories_historical"] = conn.execute(
                        "SELECT COUNT(*) FROM repositories WHERE lifecycle='historical'"
                    ).fetchone()[0]
                    out["repositories_orphan"] = conn.execute(
                        "SELECT COUNT(*) FROM repositories WHERE lifecycle='orphan'"
                    ).fetchone()[0]
                except Exception:
                    pass
            finally:
                conn.close()
        except Exception as exc:
            out["db_error"] = str(exc)[:120]
    return out


def presence_brief(stats: dict) -> str:
    """Compact presence breakdown; empty when the server build has no presence field."""
    if not stats.get("presence_supported"):
        return ""
    pc = stats.get("presence") or {}
    return (f" (working {pc.get('working', 0)}, idle {pc.get('idle', 0)}, stopped {pc.get('stopped', 0)}, "
            f"unknown {pc.get('unknown', 0)}, offline {pc.get('offline', 0)})")


def _fmt_duration(seconds: float) -> str:
    seconds = max(0, int(seconds))
    h, rem = divmod(seconds, 3600)
    m, s = divmod(rem, 60)
    return f"{h:02d}:{m:02d}:{s:02d}"


# ---------------------------------------------------------------------------
# orchestrator
# ---------------------------------------------------------------------------

class TeamSimulator:
    def __init__(self, workdir: Path, model: dict, *, seed: int, speed: float, duration: float,
                 port: int | None, server_url: str | None, admin_token: str | None,
                 bin_dir: Path, status_interval: float = 15.0, faults: bool = True,
                 hour_seconds: float = DEFAULT_HOUR_SECONDS):
        self.workdir = Path(workdir)
        self.model = model
        self.seed = int(seed)
        self.speed = float(speed)
        self.duration = float(duration)
        self.port = port
        self.external_url = server_url.rstrip("/") if server_url else None
        self.external_admin = admin_token
        self.bin_dir = Path(bin_dir)
        self.cli_bin = self.bin_dir / "mypulse"
        self.server_bin = self.bin_dir / "mypulse-server"
        self.daemon_bin = self.bin_dir / "mypulse-daemon"
        self.status_interval = status_interval
        # the identity-presence probe scenario keeps the server available so that
        # graceful-stop (stopped) vs crash (unknown/offline) transitions are deterministic
        self.faults = bool(faults) and model.get("name") != "identity-presence"
        self.hour_seconds = float(hour_seconds)

        self.admin_token = self.external_admin or ("sim-admin-" + secrets.token_hex(8))
        self.run_id = secrets.token_hex(4)
        self.stop_event = threading.Event()
        self.started_wall = time.time()
        self.started_wall_str = time.strftime("%Y-%m-%dT%H:%M:%S%z")
        self.created_at_str = self.started_wall_str
        self.stop_reason = ""
        self.actions = ActionLog(self.workdir / "logs" / "actions.jsonl")
        self.server: H.Server | None = None
        self.managed_server = self.external_url is None
        self.external_base = self.external_url
        self.server_lock = threading.RLock()
        self.runtime_lock = threading.Lock()
        self.runtime: dict[str, dict] = {}
        self.agents: list[H.Agent] = []
        self.actors: list[DeviceActor] = []
        self.members: list[dict] = []
        self.projects: dict[str, ProjectRuntime] = {}
        self.device_meta: dict[str, dict] = {}
        self.agent_by_name: dict[str, H.Agent] = {}
        self.controller_thread: threading.Thread | None = None
        self.state_writer: threading.Thread | None = None
        self._shutdown_done = False
        self._last_stats: dict | None = None
        self._log_fh = None
        # populated after the server is up: {"presence", "migration", "repository_lifecycle"}
        self.caps: dict = {"presence": False, "migration": False, "repository_lifecycle": False}

    # --- utility -----------------------------------------------------------
    @property
    def base_url(self) -> str:
        if self.managed_server:
            return self.server.base if self.server else ""
        return self.external_base

    def orch_log(self, msg: str):
        line = f"[{time.strftime('%H:%M:%S')}] {msg}"
        print(line, flush=True)
        try:
            if self._log_fh is None:
                self.workdir.mkdir(parents=True, exist_ok=True)
                self._log_fh = open(self.workdir / "logs" / "orchestrator.log", "a", encoding="utf-8")
            self._log_fh.write(line + "\n")
            self._log_fh.flush()
        except Exception:
            pass

    def set_agent_runtime(self, agent_name: str, **fields):
        with self.runtime_lock:
            rt = self.runtime.setdefault(agent_name, {})
            rt.update(fields)
            rt["updated_at"] = time.time()

    def note_agent_event(self, agent_name: str, kind: str):
        with self.runtime_lock:
            rt = self.runtime.setdefault(agent_name, {})
            ev = rt.setdefault("events", {"start": 0, "stop": 0, "workspace": 0})
            ev[kind] = ev.get(kind, 0) + 1

    def note_workspace_event(self, agent_name: str, kind: str):
        with self.runtime_lock:
            rt = self.runtime.setdefault(agent_name, {})
            ev = rt.setdefault("events", {"start": 0, "stop": 0, "workspace": 0})
            ev["workspace"] = ev.get("workspace", 0) + 1

    # --- setup -------------------------------------------------------------
    def setup(self):
        wd = self.workdir
        for sub in ("homes", "repos", "seeds", "servers", "logs"):
            (wd / sub).mkdir(parents=True, exist_ok=True)

        self.projects = {p["name"]: ProjectRuntime(p) for p in self.model["projects"]}

        # 1. server (managed isolated or explicit loopback test server)
        if self.managed_server:
            port = self.port or H.free_port()
            self.server = H.Server(
                self.server_bin, "team-sim", self.admin_token, port=port,
                db=wd / "servers" / "server.db", log=wd / "logs" / "server.log",
                env_extra={"MYPULSE_OFFLINE_TIMEOUT_SECONDS": str(SERVER_OFFLINE_TIMEOUT)},
            )
            self.server.start()
            self._record_server_pid()
        else:
            self.server = H.Server(
                self.server_bin, "team-sim-external", self.admin_token, port=0,
                db=wd / "servers" / "unused.db", log=wd / "logs" / "server.log",
            )
            self.server.base = self.external_base
            parsed_port = re.match(r"^https?://[^:/]+:(\d+)", self.external_base)
            self.server.port = int(parsed_port.group(1)) if parsed_port else (443 if self.external_base.startswith("https") else 80)
            if not self.server.health():
                raise RuntimeError(f"external test server {self.external_base} is not healthy")

        # 2. seed repositories (local only; clones get a fixed fake https remote)
        seeds = {}
        for pname, prj in self.projects.items():
            seeds[pname] = H.new_repo(wd / "seeds" / pname, remote=None, files=prj.files,
                                      message="initial commit", branch="main")

        # 3. members, devices, enrollments
        member_by_handle = {}
        for u in self.model["users"]:
            handle = u["handle"]
            try:
                m = self.server.create_member(u["name"], handle)
            except Exception:
                if self.managed_server:
                    raise
                handle = f"{handle}-{self.run_id}"
                m = self.server.create_member(u["name"], handle)
            member_by_handle[u["handle"]] = m
            self.members.append({"handle": handle, "name": u["name"], "member_id": m["member_id"],
                                 "enrollment_token": m["enrollment_token"]})

        device_specs = []
        for u in self.model["users"]:
            m = member_by_handle[u["handle"]]
            for j, d in enumerate(u["devices"]):
                dev_name = f"{u['handle']}-{d['label']}"
                if j == 0:
                    token = m["enrollment_token"]
                else:
                    tok = self.server.create_token(m["member_id"], label=f"{u['handle']}-{d['label']}")
                    token = tok["enrollment_token"]
                    if tok.get("member_id") != m["member_id"]:
                        raise RuntimeError(f"token member mismatch for {dev_name}")
                device_specs.append((u, d, dev_name, token))

        # 4. per-device repos, agents, workspaces
        worktrees_by_project = {p["name"]: list(p.get("worktrees") or []) for p in self.model["projects"]}
        ws_key_to_path: dict[tuple, Path] = {}
        for u, d, dev_name, token in device_specs:
            root = wd / "repos" / u["handle"] / d["label"]
            home = wd / "homes" / dev_name
            agent = H.Agent(self.cli_bin, dev_name, token, self.server, root, home,
                            device_name=dev_name)
            agent.init(extra_config=AGENT_CONFIG)
            self.agents.append(agent)
            self.agent_by_name[dev_name] = agent
            self.device_meta[dev_name] = {"user": u, "device": d, "root": root, "home": home, "agent": agent}

            # clones
            for pr in d["projects"]:
                prj = self.projects[pr["project"]]
                dest = root / pr["project"]
                H.clone_repo(seeds[pr["project"]], dest, prj.remote, branch=pr["branch"],
                             name=u["name"], email=f"{u['handle']}@sim.invalid")

            # initial linked worktrees for this device
            for pr in d["projects"]:
                for wt in worktrees_by_project[pr["project"]]:
                    if wt["device"] != dev_name:
                        continue
                    main_path = root / pr["project"]
                    wt_path = root / f"{pr['project']}-wt-{wt['slug']}"
                    r = H.git(main_path, "worktree", "add", "-q", "-b", wt["branch"], str(wt_path),
                              name=u["name"], email=f"{u['handle']}@sim.invalid", check=False)
                    if r.returncode != 0:
                        raise RuntimeError(f"worktree add failed for {dev_name}/{pr['project']}: {r.stderr.strip()}")
                    ws_key_to_path[(dev_name, f"{pr['project']}-wt-{wt['slug']}")] = wt_path

            # actor + workspaces
            actor_ws = []
            for pr in d["projects"]:
                prj = self.projects[pr["project"]]
                actor_ws.append(WorkspaceState(prj, root / pr["project"], pr["branch"]))
                for wt in worktrees_by_project[pr["project"]]:
                    if wt["device"] == dev_name:
                        path = root / f"{pr['project']}-wt-{wt['slug']}"
                        actor_ws.append(WorkspaceState(prj, path, wt["branch"], is_worktree=True, slug=wt["slug"]))
            actor = DeviceActor(self, u, d, agent, dev_name, actor_ws, self.projects, root, self.seed)
            self.actors.append(actor)
            for ws in actor_ws:
                self.set_agent_runtime(dev_name, mode="init", expected_running=False)

        self.write_state("starting")

        # 5. start all real agents (sequentially for a calm startup)
        for agent in self.agents:
            agent.start(wait=True)

        expected_ws = sum(len(a.ws_list) for a in self.actors)
        expected_repos = len(self.projects)
        ok, last, elapsed = H.wait_for(
            lambda: (lambda s: s if len(s.get("worktrees") or []) >= expected_ws
                      and len(s.get("repositories") or []) >= expected_repos
                      and len([d for m in (s.get("members") or []) for d in (m.get("devices") or []) if d.get("online")]) >= len(self.agents)
                      else None)(self.server.state()),
            timeout=60, interval=0.3,
        )
        if not ok:
            try:
                s = self.server.state()
                got = (len(s.get("worktrees") or []), len(s.get("repositories") or []))
            except Exception as exc:
                got = f"state error: {exc}"
            raise RuntimeError(f"initial discovery incomplete: expected worktrees>={expected_ws}, repositories>={expected_repos}, got {got}")
        self._detect_capabilities()
        if self.model.get("name") == "identity-presence" and not (self.caps["presence"] and self.caps["migration"]):
            raise RuntimeError(
                "--scenario identity-presence requires Agent/Server binaries with device presence + repository.migrated "
                "support (identity/presence protocol additions, schema_version 1); the binaries in --bin-dir are older"
            )

    def _detect_capabilities(self):
        """Detect additive API capabilities of the running server (older builds lack presence)."""
        caps = {"presence": False, "migration": False, "repository_lifecycle": False}
        try:
            devs = self.server.devices()
            caps["presence"] = any(isinstance(d, dict) and "presence" in d for d in devs)
        except Exception:
            pass
        try:
            st = self.server.state()
            repos = st.get("repositories") or []
            caps["repository_lifecycle"] = any(isinstance(r, dict) and "lifecycle" in r for r in repos)
        except Exception:
            pass
        # repository.migrated / device.offline ship in the same additive protocol change as presence
        caps["migration"] = bool(caps["presence"])
        self.caps = caps
        self.orch_log("capabilities: " + ", ".join(f"{k}={v}" for k, v in caps.items()))

    # --- server pause/resume (controller) ----------------------------------
    def _server_pid_file(self) -> Path:
        return self.workdir / "servers" / "server.pid"

    def _record_server_pid(self):
        pid = self.server.pid() if (self.managed_server and self.server) else None
        try:
            if pid:
                self._server_pid_file().write_text(str(pid), encoding="utf-8")
            else:
                self._server_pid_file().unlink(missing_ok=True)
        except Exception:
            pass

    def pause_server(self) -> bool:
        if not self.managed_server:
            return False
        with self.server_lock:
            if not self.server or not self.server.pid():
                return False
            self.server.stop()
            self._record_server_pid()
            return True

    def resume_server(self) -> bool:
        if not self.managed_server:
            return False
        with self.server_lock:
            if not self.server:
                return False
            self.server.start()
            self._record_server_pid()
            return True

    def _controller_loop(self):
        rng = random.Random(seed_int(self.seed, "controller"))
        next_t = rng.uniform(35.0, 55.0)
        while not self.stop_event.is_set():
            if not self._wait_until_logical(next_t):
                break
            pause_logical = rng.uniform(5.0, 9.0)
            try:
                if self.pause_server():
                    self.actions.record("__controller__", "server_stop", next_t, {"pause_s": round(pause_logical, 2)})
                    self.orch_log(f"controller: server paused (~{max(2.5, pause_logical / self.speed):.1f}s wall)")
                    if self.stop_event.wait(max(2.5, pause_logical / self.speed)):
                        # leave the server stopped; shutdown handles it
                        self.actions.record("__controller__", "server_resume_skipped", next_t + pause_logical, {"reason": "shutdown"})
                        break
                    self.resume_server()
                    self.actions.record("__controller__", "server_start", next_t + pause_logical, {})
                    self.orch_log("controller: server resumed")
            except Exception as exc:
                self.orch_log(f"controller error: {type(exc).__name__}: {exc}")
            next_t += pause_logical + rng.uniform(120.0, 200.0)

    def _wait_until_logical(self, logical_t: float) -> bool:
        """Sleep in real time until the master logical schedule reaches ``logical_t``."""
        deadline = self.started_wall + logical_t / self.speed
        while not self.stop_event.is_set():
            remaining = deadline - time.time()
            if remaining <= 0:
                return True
            if self.stop_event.wait(min(remaining, 0.25)):
                return False
        return False

    # --- state persistence -------------------------------------------------
    def snapshot_state(self, status: str) -> dict:
        srv_pid = None
        if self.managed_server and self.server:
            srv_pid = self.server.pid()
        server_info = {
            "managed": self.managed_server, "pid": srv_pid,
            "port": self.server.port if self.server else None,
            "base_url": self.base_url, "db": str(self.server.db) if self.server and self.managed_server else None,
            "log": str(self.workdir / "logs" / "server.log"), "admin_token": self.admin_token,
        }
        agents = []
        with self.runtime_lock:
            runtime = {k: dict(v) for k, v in self.runtime.items()}
        for ag in self.agents:
            meta = self.device_meta[ag.name]
            rt = runtime.get(ag.name, {})
            pid = ag.pid_file()
            active = status in ("running", "initializing", "starting")
            agents.append({
                "name": ag.name, "user": meta["user"]["handle"], "device": meta["device"]["label"],
                "home": str(meta["home"]), "root": str(meta["root"]),
                "log": str(meta["home"] / "daemon.log"), "pid": pid,
                "mode": rt.get("mode", "unknown") if active else "stopped",
                "expected_running": bool(rt.get("expected_running", False)) if active else False,
                "events": rt.get("events", {}),
            })
        return {
            "tool": TOOL_ID, "version": TOOL_VERSION, "run_id": self.run_id,
            "status": status, "workdir": str(self.workdir),
            "created_at": self.created_at_str, "started_at": self.started_wall_str, "updated_at": round(time.time(), 3),
            "orchestrator": {"pid": os.getpid(), "started_at": self.started_wall_str},
            "config": {
                "scenario": self.model.get("name", "collaborative"), "seed": self.seed,
                "speed": self.speed, "duration": self.duration,
                "users": len(self.model["users"]), "devices": len(self.agents),
                "projects": [p["name"] for p in self.model["projects"]],
                "devices_per_user": {u["handle"]: len(u["devices"]) for u in self.model["users"]},
                "faults": self.faults, "hour_seconds": self.hour_seconds,
                "probes": len(self.model.get("probes") or []),
                "capabilities": dict(self.caps),
            },
            "server": server_info,
            "members": [{k: v for k, v in m.items() if k != "enrollment_token"} for m in self.members],
            "agents": agents,
            "logs": {
                "server": str(self.workdir / "logs" / "server.log"),
                "actions": str(self.workdir / "logs" / "actions.jsonl"),
                "orchestrator": str(self.workdir / "logs" / "orchestrator.log"),
            },
            "actions_count": self.actions.count,
            "stats": self._last_stats,
        }

    def write_state(self, status: str):
        H.atomic_write_json(self.workdir / STATE_FILE, self.snapshot_state(status), mode=0o600)

    def _state_writer_loop(self):
        while not self.stop_event.wait(1.5):
            try:
                self.write_state("running")
            except Exception:
                pass

    # --- status banner / periodic summary ---------------------------------
    def banner(self):
        s = model_summary(self.model)
        base = self.base_url
        print("", flush=True)
        print("MyPulse team simulator", flush=True)
        print(f"  scenario  : {self.model.get('name', 'collaborative')}  seed={self.seed}  speed={self.speed:g}x  "
              f"duration={'unlimited' if self.duration <= 0 else str(int(self.duration)) + 's'}", flush=True)
        print(f"  workdir   : {self.workdir}", flush=True)
        print(f"  dashboard : {base}/dashboard", flush=True)
        if self.managed_server and self.server and self.server.pid():
            print(f"  server    : pid {self.server.pid()}  {base}  db={self.server.db}", flush=True)
        else:
            print(f"  server    : external {base} (not managed/stopped by simulator)", flush=True)
        print(f"  team      : {s['users']} users, {s['devices']} devices/agents, {len(s['projects'])} projects, "
              f"{sum(len(a.ws_list) for a in self.actors)} workspaces", flush=True)
        for p in s["projects"]:
            print(f"    project {p['name']:<10} members={','.join(p['members'])} branches={','.join(p['branches'])}", flush=True)
        print("  agents    :", flush=True)
        for ag in self.agents:
            meta = self.device_meta[ag.name]
            print(f"    {ag.name:<16} pid={ag.pid_file() or '-'}  home={meta['home']}  log={meta['home'] / 'daemon.log'}", flush=True)
        print(f"  logs      : actions={self.workdir / 'logs' / 'actions.jsonl'}", flush=True)
        print(f"              server={self.workdir / 'logs' / 'server.log'}  orchestrator={self.workdir / 'logs' / 'orchestrator.log'}", flush=True)
        print(f"  control   : press Ctrl+C to stop, or: python3 scripts/simulate_team.py stop --workdir {self.workdir}", flush=True)
        print("", flush=True)

    def print_status_line(self):
        stats = collect_stats(self.base_url, self.admin_token,
                              db_path=self.server.db if self.managed_server and self.server else None)
        self._last_stats = stats
        elapsed = time.time() - self.started_wall
        alive = sum(1 for a in self.agents if a.alive())
        if stats.get("ok"):
            mig = ""
            if "migration_events" in stats:
                mig = f" | migrated {stats.get('migration_events', 0)}"
            self.orch_log(
                f"[{_fmt_duration(elapsed)}] agents {alive}/{len(self.agents)} | "
                f"members {stats['members_online']}/{stats['members']} online | devices {stats['devices_online']}/{stats['devices']} online"
                f"{presence_brief(stats)} | "
                f"repos {stats['repositories']} worktrees {stats['worktrees']} sessions {stats['sessions']} "
                f"overlaps {stats['overlaps']}{mig} | events {stats.get('events', '?')} | actions {self.actions.count} | commits {self._commit_count()}"
            )
        else:
            self.orch_log(
                f"[{_fmt_duration(elapsed)}] agents {alive}/{len(self.agents)} | server temporarily unavailable "
                f"({stats.get('error', 'n/a')}) | actions {self.actions.count}"
            )

    def _commit_count(self) -> int:
        try:
            with open(self.workdir / "logs" / "actions.jsonl", "r", encoding="utf-8") as f:
                return sum(1 for line in f if '"action": "commit"' in line)
        except Exception:
            return 0

    # --- run / shutdown ----------------------------------------------------
    def run(self) -> int:
        self.started_wall = time.time()
        self.started_wall_str = time.strftime("%Y-%m-%dT%H:%M:%S%z")
        # controller + state writer
        if self.managed_server and self.faults:
            self.controller_thread = threading.Thread(target=self._controller_loop, name="sim-controller", daemon=True)
            self.controller_thread.start()
        self.state_writer = threading.Thread(target=self._state_writer_loop, name="sim-state", daemon=True)
        self.state_writer.start()
        for actor in self.actors:
            actor.start()
        self.write_state("running")
        self.banner()

        deadline = self.started_wall + self.duration if self.duration > 0 else None
        last_status = time.time()
        try:
            while not self.stop_event.is_set():
                if (self.workdir / STOP_REQUEST).exists():
                    self.stop_reason = "stop requested"
                    self.stop_event.set()
                    break
                if deadline is not None and time.time() >= deadline:
                    self.stop_reason = "duration reached"
                    self.stop_event.set()
                    break
                if self.status_interval > 0 and time.time() - last_status >= self.status_interval:
                    self.print_status_line()
                    last_status = time.time()
                self.stop_event.wait(0.25)
        except KeyboardInterrupt:
            self.stop_reason = self.stop_reason or "keyboard interrupt"
            self.stop_event.set()
        finally:
            self.shutdown()
        return 0

    def request_stop(self, reason: str):
        if not self.stop_reason:
            self.stop_reason = reason
        self.stop_event.set()

    def shutdown(self):
        if self._shutdown_done:
            return
        self._shutdown_done = True
        if not self.stop_reason:
            self.stop_reason = "shutdown"
        self.stop_event.set()
        self.orch_log(f"stopping simulator ({self.stop_reason}) ...")
        # actors
        for actor in self.actors:
            actor.join(timeout=6.0)
        if self.controller_thread:
            self.controller_thread.join(timeout=4.0)
        if self.state_writer:
            self.state_writer.join(timeout=3.0)
        # stop agents (real CLI stop; sequential)
        for ag in self.agents:
            try:
                ag.stop(timeout=12)
            except Exception:
                pass
        # final safety: make sure daemon pids are gone
        for ag in self.agents:
            pid = ag.pid_file()
            if pid and H.pid_alive(pid) and H.pid_is_binary(pid, ("mypulse-daemon",)):
                try:
                    os.kill(pid, signal.SIGKILL)
                except Exception:
                    pass
        try:
            if self.managed_server:
                self._last_stats = collect_stats(self.base_url, self.admin_token,
                                                 db_path=self.server.db if self.server else None)
        except Exception:
            pass
        if self.managed_server and self.server:
            with self.server_lock:
                try:
                    self.server.stop()
                except Exception:
                    pass
                self._record_server_pid()
        try:
            self.write_state("stopped")
        except Exception:
            pass
        try:
            (self.workdir / STOP_REQUEST).unlink(missing_ok=True)
        except Exception:
            pass
        self.actions.close()
        if self._log_fh:
            try:
                self._log_fh.close()
            except Exception:
                pass
            self._log_fh = None
        leftovers = [a.name for a in self.agents if a.alive()]
        srv_alive = bool(self.managed_server and self.server and self.server.pid())
        print("", flush=True)
        print(f"Simulator stopped ({self.stop_reason}). Environment kept at {self.workdir}", flush=True)
        print(f"  leftover agent daemons: {leftovers or 'none'}  managed_server_alive={srv_alive}", flush=True)
        print(f"  inspect : python3 scripts/simulate_team.py status --workdir {self.workdir}", flush=True)
        print(f"  cleanup : python3 scripts/simulate_team.py clean --workdir {self.workdir}", flush=True)


# ---------------------------------------------------------------------------
# state inspection / stop / clean helpers
# ---------------------------------------------------------------------------

def _state_path(workdir: Path) -> Path:
    return Path(workdir) / STATE_FILE


def load_state(workdir: Path):
    return H.read_json(_state_path(workdir), default=None)


def is_simulator_dir(workdir: Path) -> bool:
    marker = Path(workdir) / MARKER_FILE
    if not marker.is_file():
        return False
    try:
        data = json.loads(marker.read_text(encoding="utf-8"))
        return data.get("tool") == TOOL_ID
    except Exception:
        return False


def write_marker(workdir: Path):
    H.atomic_write_json(Path(workdir) / MARKER_FILE, {
        "tool": TOOL_ID, "version": TOOL_VERSION, "created_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
    })


def _orch_alive(state: dict, workdir: Path) -> bool:
    pid = ((state.get("orchestrator") or {}) if isinstance(state, dict) else {}).get("pid")
    if not pid or not H.pid_alive(pid):
        return False
    # prefer the stop-request handshake; this liveness probe only distinguishes
    # "orchestrator still running" from "stale state".
    if not H.pid_is_binary(pid, ("python", "python3")):
        return False
    return True


def _agent_proc_alive(agent_state: dict):
    home = Path(agent_state.get("home", ""))
    pid = None
    try:
        pid = int((home / "daemon.pid").read_text().strip())
    except Exception:
        pid = agent_state.get("pid")
    if not pid or not H.pid_alive(pid):
        return False, pid, False
    return True, pid, H.pid_is_binary(pid, ("mypulse-daemon",))


def _kill_agent_process(agent_state: dict, cli_bin: Path | None):
    home = Path(agent_state.get("home", ""))
    if cli_bin and (home / "config.toml").exists():
        try:
            H.run([str(cli_bin), "--home", str(home), "stop"], env=H.clean_env(), timeout=12)
        except Exception:
            pass
    alive, pid, ours = _agent_proc_alive(agent_state)
    if alive and ours:
        try:
            os.kill(pid, signal.SIGTERM)
        except Exception:
            pass
        H.wait_for(lambda: not H.pid_alive(pid), timeout=4, interval=0.05)
        if H.pid_alive(pid) and H.pid_is_binary(pid, ("mypulse-daemon",)):
            try:
                os.kill(pid, signal.SIGKILL)
            except Exception:
                pass
            H.wait_for(lambda: not H.pid_alive(pid), timeout=2, interval=0.05)
    # stale files inside our own simulator home only
    for name in ("daemon.pid", "daemon.sock"):
        f = home / name
        try:
            if f.exists():
                f.unlink()
        except Exception:
            pass
    return alive


def _server_pid_on_disk(workdir: Path, state: dict):
    candidates = []
    try:
        pf = Path(workdir) / "servers" / "server.pid"
        if pf.is_file():
            candidates.append(int(pf.read_text().strip()))
    except Exception:
        pass
    srv = state.get("server") or {}
    if srv.get("pid"):
        candidates.append(srv.get("pid"))
    for pid in candidates:
        try:
            pid = int(pid)
        except Exception:
            continue
        if pid > 0 and H.pid_alive(pid):
            return pid
    return candidates[0] if candidates else None


def _kill_managed_server(state: dict, workdir: Path | None = None):
    srv = state.get("server") or {}
    if not srv.get("managed"):
        return False
    pid = _server_pid_on_disk(Path(workdir), state) if workdir else srv.get("pid")
    base_url = srv.get("base_url") or ""
    db = srv.get("db")
    if not pid or not H.pid_alive(pid):
        try:
            if workdir:
                (Path(workdir) / "servers" / "server.pid").unlink(missing_ok=True)
        except Exception:
            pass
        return False
    # confirm the process is our isolated server before touching it
    alive = bool(pid and H.pid_alive(pid))
    if alive and H.pid_is_binary(pid, ("mypulse-server",)):
        try:
            os.kill(pid, signal.SIGTERM)
        except Exception:
            pass
        H.wait_for(lambda: not H.pid_alive(pid), timeout=6, interval=0.05)
        if H.pid_alive(pid) and H.pid_is_binary(pid, ("mypulse-server",)):
            try:
                os.kill(pid, signal.SIGKILL)
            except Exception:
                pass
            H.wait_for(lambda: not H.pid_alive(pid), timeout=2, interval=0.05)
    elif alive:
        # unknown binary on the recorded pid: never signal it; report only
        return True
    try:
        if workdir:
            (Path(workdir) / "servers" / "server.pid").unlink(missing_ok=True)
    except Exception:
        pass
    return alive


def stop_resources_from_state(state: dict, workdir: Path, cli_bin: Path | None = None, note: str = "stop"):
    """Stop all simulator-owned child processes recorded in ``state`` (safe recovery)."""
    cli = cli_bin
    if cli is None:
        cfg = (state.get("config") or {})
        cand = _default_bin_dir() / "mypulse"
        if cand.exists():
            cli = cand
    stopped_agents = 0
    for ag in state.get("agents") or []:
        was_alive, _, _ = _agent_proc_alive(ag)
        _kill_agent_process(ag, cli)
        if was_alive:
            stopped_agents += 1
        ag["mode"] = "stopped"
        ag["expected_running"] = False
        ag["pid"] = None
    srv_was = _kill_managed_server(state, workdir)
    if state.get("server"):
        state["server"]["pid"] = None
    state["status"] = "stopped"
    state["stopped_at"] = round(time.time(), 3)
    state["stopped_by"] = note
    try:
        H.atomic_write_json(_state_path(workdir), state, mode=0o600)
    except Exception:
        pass
    return {"agents_stopped": stopped_agents, "server_was_alive": bool(srv_was)}


def reset_workdir(workdir: Path):
    """Remove a verified simulator workdir's contents (marker **must** exist)."""
    wd = Path(workdir)
    if not is_simulator_dir(wd):
        raise RuntimeError(f"refusing to reset {wd}: not a {TOOL_ID} directory (missing {MARKER_FILE})")
    resolved = wd.resolve()
    if resolved == Path(resolved.anchor) or resolved == Path.home().resolve() or resolved == ROOT.resolve():
        raise RuntimeError(f"refusing to reset unsafe path {wd}")
    shutil.rmtree(resolved)
    resolved.mkdir(parents=True, exist_ok=True)
    write_marker(resolved)


def _default_bin_dir() -> Path:
    return Path(os.environ.get("MYPULSE_SIM_BIN_DIR") or DEFAULT_BIN_DIR)


def cmd_run(args) -> int:
    workdir = Path(args.workdir).expanduser().resolve() if args.workdir else DEFAULT_WORKDIR
    bin_dir = Path(args.bin_dir).expanduser().resolve() if args.bin_dir else _default_bin_dir().expanduser().resolve()
    for b in (bin_dir / "mypulse", bin_dir / "mypulse-server", bin_dir / "mypulse-daemon"):
        if not os.access(b, os.X_OK):
            print(f"missing release binary {b}; run: cargo build --release", file=sys.stderr)
            return 2

    # ---- validate server options before touching anything ----
    if args.server_url:
        if args.port:
            print("--port cannot be combined with --server-url (the external server owns its port)", file=sys.stderr)
            return 2
        host = re.sub(r"^https?://", "", args.server_url).split("/")[0].split(":")[0]
        loopback = host in ("127.0.0.1", "localhost", "::1", "[::1]")
        if not loopback and not args.allow_remote_server:
            print("refusing non-loopback --server-url without --allow-remote-server (production servers are not allowed by default)", file=sys.stderr)
            return 2
        if not args.admin_token:
            print("--server-url requires --admin-token for an existing test server", file=sys.stderr)
            return 2

    # ---- build model ----
    try:
        if args.config:
            if args.users is not None or args.projects is not None or args.devices_per_user is not None:
                print("--config cannot be combined with --users/--projects/--devices-per-user", file=sys.stderr)
                return 2
            if args.scenario:
                print("--config cannot be combined with --scenario (the config file defines its own team)", file=sys.stderr)
                return 2
            model = load_team_config(args.config, seed_override=args.seed)
            seed = model["seed"]
            scenario_name = model["name"]
        elif args.scenario == "identity-presence":
            if args.users is not None or args.projects is not None or args.devices_per_user is not None:
                print("--scenario identity-presence uses a fixed 2-user / 3-device probe team; "
                      "use --config for a custom team", file=sys.stderr)
                return 2
            model = identity_presence_model()
            seed = model["seed"] if args.seed is None else args.seed
            model["seed"] = seed
            scenario_name = "identity-presence"
        else:
            seed = 42 if args.seed is None else args.seed
            users = 5 if args.users is None else args.users
            projects = 3 if args.projects is None else args.projects
            model = build_team_model(args.scenario or "collaborative", users=users, projects=projects,
                                     devices_per_user=args.devices_per_user, seed=seed)
            scenario_name = args.scenario or "collaborative"
    except Exception as exc:
        print(f"invalid team configuration: {exc}", file=sys.stderr)
        return 2
    # Unix domain socket paths (homes/<device>/daemon.sock) must fit SUN_LEN (~104 bytes on macOS)
    longest_device = max((f"{u['handle']}-{d['label']}" for u in model["users"] for d in u["devices"]), key=len)
    sock_path_len = len(str(workdir)) + len("/homes/") + len(longest_device) + len("/daemon.sock")
    if sock_path_len >= 100:
        print(f"--workdir path is too long for agent Unix sockets ({sock_path_len} >= 100 bytes): {workdir}; "
              f"use a shorter --workdir (e.g. /tmp/mypulse-sim)", file=sys.stderr)
        return 2
    speed = float(args.speed) if args.speed is not None else 1.0
    if speed <= 0 or speed > 100:
        print("--speed must be within (0, 100]", file=sys.stderr)
        return 2
    duration = float(args.duration) if args.duration is not None else 0.0
    if duration < 0:
        print("--duration must be >= 0 (0 = run until stopped)", file=sys.stderr)
        return 2

    # ---- workdir ownership / stale recovery ----
    if workdir.exists() and any(workdir.iterdir()):
        if not is_simulator_dir(workdir):
            print(f"refusing to use non-empty directory {workdir}: it is not a {TOOL_ID} environment "
                  f"(missing {MARKER_FILE}); choose another --workdir or remove it yourself", file=sys.stderr)
            return 2
        st = load_state(workdir)
        if st and _orch_alive(st, workdir) and st.get("status") in ("running", "initializing", "starting"):
            print(f"a simulator is already running in {workdir} (pid {st['orchestrator']['pid']}); "
                  f"use status/stop first", file=sys.stderr)
            return 2
        if st:
            print(f"recovering stale simulator environment in {workdir} ...", flush=True)
            stop_resources_from_state(st, workdir, cli_bin=bin_dir / "mypulse", note="stale-recovery")
        reset_workdir(workdir)
    else:
        workdir.mkdir(parents=True, exist_ok=True)
        write_marker(workdir)

    # save effective config (for reproducibility / debugging)
    (workdir / "config.json").write_text(json.dumps(model, ensure_ascii=False, indent=2), encoding="utf-8")

    sim = TeamSimulator(
        workdir, model, seed=seed, speed=speed, duration=duration, port=args.port,
        server_url=args.server_url, admin_token=args.admin_token, bin_dir=bin_dir,
        status_interval=args.status_interval, faults=not args.no_server_faults,
        hour_seconds=args.hour_seconds,
    )

    def _sig_handler(signum, frame):
        sim.request_stop("signal %s" % ("SIGINT" if signum == signal.SIGINT else f"signal {signum}"))

    old_int = signal.signal(signal.SIGINT, _sig_handler)
    old_term = signal.signal(signal.SIGTERM, _sig_handler)
    exit_code = 1
    try:
        sim.orch_log(f"setting up isolated team environment in {workdir} ...")
        sim.setup()
        exit_code = sim.run()
    except KeyboardInterrupt:
        sim.request_stop("keyboard interrupt")
        sim.shutdown()
        exit_code = 0
    except Exception as exc:
        traceback.print_exc()
        print(f"simulator failed: {exc}", file=sys.stderr)
        sim.orch_log(f"setup/run failed: {type(exc).__name__}: {exc}")
        try:
            sim.shutdown()
        except Exception:
            pass
        try:
            failed_state = sim.snapshot_state("failed")
            failed_state["error"] = f"{type(exc).__name__}: {exc}"
            H.atomic_write_json(workdir / STATE_FILE, failed_state, mode=0o600)
        except Exception:
            pass
        exit_code = 1
    finally:
        signal.signal(signal.SIGINT, old_int)
        signal.signal(signal.SIGTERM, old_term)
        try:
            sim.actions.close()
        except Exception:
            pass
    return exit_code


def build_status_report(workdir: Path, cli_bin: Path | None = None, live: bool = True) -> dict:
    state = load_state(workdir)
    if not state or state.get("tool") != TOOL_ID:
        return {"ok": False, "running": False, "error": f"no simulator state found in {workdir}"}
    orch_state = state.get("status")
    orch_running = _orch_alive(state, workdir)
    srv = state.get("server") or {}
    base = srv.get("base_url") or ""
    admin = srv.get("admin_token") or ""
    healthy = False
    if base and live:
        try:
            healthy = H.http_req(base, "GET", "/healthz", timeout=1.5)[0] == 200
        except Exception:
            healthy = False
    stats = collect_stats(base, admin, db_path=srv.get("db") if srv.get("managed") else None) if (base and admin and healthy) else {"ok": False}
    agents = []
    unexpected_down = []
    for ag in state.get("agents") or []:
        alive, pid, ours = _agent_proc_alive(ag)
        info = H.proc_info(pid) if alive else None
        entry = {
            "name": ag.get("name"), "user": ag.get("user"), "device": ag.get("device"),
            "pid": pid, "alive": bool(alive and ours), "mode": ag.get("mode"),
            "expected_running": bool(ag.get("expected_running")),
            "home": ag.get("home"), "log": ag.get("log"),
            "rss_mib": round(info["rss_kb"] / 1024.0, 2) if info else None,
            "cpu_s": round(info["cpu_s"], 3) if info else None,
        }
        if orch_running and orch_state == "running" and entry["expected_running"] and not entry["alive"]:
            unexpected_down.append(ag.get("name"))
        agents.append(entry)
    srv_pid = _server_pid_on_disk(workdir, state) if srv.get("managed") else srv.get("pid")
    srv_info = H.proc_info(srv_pid) if (srv.get("managed") and srv_pid and H.pid_alive(srv_pid)) else None
    report = {
        "ok": True,
        "tool": TOOL_ID,
        "workdir": str(workdir),
        "status": orch_state,
        "running": bool(orch_running and orch_state == "running"),
        "stale": bool(orch_state == "running" and not orch_running),
        "orchestrator": {"pid": (state.get("orchestrator") or {}).get("pid"), "alive": orch_running},
        "dashboard": f"{base}/dashboard" if base else None,
        "server": {
            "managed": bool(srv.get("managed")), "base_url": base, "pid": srv_pid,
            "healthy": healthy, "db": srv.get("db"), "log": srv.get("log"),
            "rss_mib": round(srv_info["rss_kb"] / 1024.0, 2) if srv_info else None,
        },
        "config": state.get("config"),
        "created_at": state.get("created_at"),
        "updated_at": state.get("updated_at"),
        "stopped_at": state.get("stopped_at"),
        "logs": state.get("logs"),
        "agents": agents,
        "unexpected_down": unexpected_down,
        "stats": stats,
        "actions_count": state.get("actions_count"),
        "error": state.get("error"),
    }
    if state.get("stale") is not None:
        report["stale"] = bool(report["stale"] or state.get("stale"))
    return report


def cmd_status(args) -> int:
    workdir = Path(args.workdir).expanduser().resolve() if args.workdir else DEFAULT_WORKDIR
    report = build_status_report(workdir)
    if not report.get("ok"):
        if args.json:
            print(json.dumps(report, ensure_ascii=False, indent=2))
        else:
            print(f"No simulator environment at {workdir}. Start one with: python3 scripts/simulate_team.py run")
        return 1
    if args.json:
        print(json.dumps(report, ensure_ascii=False, indent=2))
        return 0
    state = "RUNNING" if report["running"] else ("STALE (orchestrator exited; run stop/clean)" if report["stale"] else str(report["status"]).upper())
    cfg = report.get("config") or {}
    print(f"MyPulse team simulator — {state}")
    print(f"  dashboard : {report['dashboard']}")
    print(f"  workdir   : {report['workdir']}")
    print(f"  config    : scenario={cfg.get('scenario')} users={cfg.get('users')} projects={len(cfg.get('projects') or [])} "
          f"devices={cfg.get('devices')} seed={cfg.get('seed')} speed={cfg.get('speed')}x")
    srv = report["server"]
    if srv.get("managed"):
        print(f"  server    : pid {srv.get('pid')} healthy={srv.get('healthy')} rss={srv.get('rss_mib')} MiB db={srv.get('db')} log={srv.get('log')}")
    else:
        print(f"  server    : external {srv.get('base_url')} healthy={srv.get('healthy')}")
    st = report.get("stats") or {}
    if st.get("ok"):
        print(f"  state     : members {st['members_online']}/{st['members']} online | devices {st['devices_online']}/{st['devices']} online | "
              f"repos {st['repositories']} | worktrees {st['worktrees']} | sessions {st['sessions']} | overlaps {st['overlaps']} | "
              f"events {st.get('events', '?')} | cursor {st.get('cursor')}")
        if st.get("presence_supported"):
            pc = st.get("presence") or {}
            print(f"  presence  : working {pc.get('working', 0)} | idle {pc.get('idle', 0)} | stopped {pc.get('stopped', 0)} | "
                  f"unknown {pc.get('unknown', 0)} | offline {pc.get('offline', 0)}   "
                  f"(working = presence == working; online = working + idle)")
            extra = []
            if "migration_events" in st:
                extra.append(f"migrated_events {st.get('migration_events', 0)}")
                extra.append(f"offline_events {st.get('offline_events', 0)}")
            if "repositories_historical" in st:
                extra.append(f"historical_repos {st.get('repositories_historical', 0)}")
            if extra:
                print("  identity  : " + " | ".join(extra))
        elif st.get("ok"):
            print("  presence  : not exposed by this server build (older API: online only)")
    else:
        print(f"  state     : unavailable ({st.get('error', 'server not reachable')})")
    print(f"  orchestrator: pid {report['orchestrator']['pid']} alive={report['orchestrator']['alive']} | actions={report.get('actions_count')}")
    print("  agents:")
    for ag in report["agents"]:
        print(f"    {ag['name']:<16} pid={str(ag['pid'] or '-'):<8} alive={'yes' if ag['alive'] else 'no ':<3} "
              f"mode={ag['mode']:<20} expected={'yes' if ag['expected_running'] else 'no '} rss={ag['rss_mib']} MiB log={ag['log']}")
    if report["unexpected_down"]:
        print(f"  WARNING unexpected down agents: {', '.join(report['unexpected_down'])}")
    logs = report.get("logs") or {}
    print(f"  logs      : actions={logs.get('actions')} server={logs.get('server')} orchestrator={logs.get('orchestrator')}")
    return 0


def _stop_workdir(workdir: Path, cli_bin: Path | None, wait_seconds: float = 35.0, note: str = "cli-stop") -> dict:
    state = load_state(workdir)
    if not state:
        return {"ok": False, "message": f"no simulator state in {workdir}"}
    orch_pid = (state.get("orchestrator") or {}).get("pid")
    orch_alive = _orch_alive(state, workdir)
    graceful = False
    if orch_alive and state.get("status") in ("running", "initializing", "starting"):
        (workdir / STOP_REQUEST).write_text(note, encoding="utf-8")
        deadline = time.time() + wait_seconds
        while time.time() < deadline:
            cur = load_state(workdir) or {}
            if cur.get("status") == "stopped" and not H.pid_alive(orch_pid):
                graceful = True
                state = cur
                break
            if not H.pid_alive(orch_pid):
                state = cur or state
                break
            time.sleep(0.2)
        if not graceful and H.pid_alive(orch_pid) and H.pid_is_binary(orch_pid, ("python", "python3")):
            try:
                os.kill(orch_pid, signal.SIGTERM)
            except Exception:
                pass
            H.wait_for(lambda: not H.pid_alive(orch_pid), timeout=8, interval=0.1)
    # anything still alive (stale orchestrator, failed graceful stop): clean it directly
    cleanup = {"agents_stopped": 0, "server_was_alive": False}
    still_down = False
    for ag in state.get("agents") or []:
        alive, _, _ = _agent_proc_alive(ag)
        if alive:
            still_down = True
            break
    spid = _server_pid_on_disk(workdir, state) if (state.get("server") or {}).get("managed") else None
    srv_still = bool(spid and H.pid_alive(spid) and H.pid_is_binary(spid, ("mypulse-server",)))
    if still_down or srv_still or (not graceful and state.get("status") != "stopped"):
        cleanup = stop_resources_from_state(state, workdir, cli_bin=cli_bin, note=note)
        state = load_state(workdir) or state
    else:
        # mark stopped even if state was left mid-flight
        if state.get("status") != "stopped":
            state["status"] = "stopped"
            state["stopped_at"] = round(time.time(), 3)
            state["stopped_by"] = note
            H.atomic_write_json(_state_path(workdir), state, mode=0o600)
    # final verification
    leftover_agents = []
    for ag in state.get("agents") or []:
        alive, pid, ours = _agent_proc_alive(ag)
        if alive and ours:
            leftover_agents.append(ag.get("name"))
    srv = state.get("server") or {}
    spid2 = _server_pid_on_disk(workdir, state) if srv.get("managed") else None
    srv_left = bool(spid2 and H.pid_alive(spid2) and H.pid_is_binary(spid2, ("mypulse-server",)))
    try:
        (workdir / STOP_REQUEST).unlink(missing_ok=True)
    except Exception:
        pass
    return {"ok": True, "graceful": graceful, "workdir": str(workdir), "leftover_agents": leftover_agents,
            "server_left_alive": srv_left, "cleanup": cleanup}


def cmd_stop(args) -> int:
    workdir = Path(args.workdir).expanduser().resolve() if args.workdir else DEFAULT_WORKDIR
    if not workdir.exists():
        print(f"No simulator environment at {workdir} (nothing to stop).")
        return 0
    state = load_state(workdir)
    if not state or state.get("tool") != TOOL_ID:
        print(f"No simulator state in {workdir} (nothing to stop).")
        return 0
    res = _stop_workdir(workdir, cli_bin=_resolve_cli(args), note="cli-stop")
    if not res.get("ok"):
        print(res.get("message", "stop failed"))
        return 1
    print(f"Stopped simulator in {res['workdir']} (graceful={res['graceful']}, leftover_agents={res['leftover_agents'] or 'none'}, server_left_alive={res['server_left_alive']})")
    print("Environment data and logs were kept; remove them with: python3 scripts/simulate_team.py clean" + (f" --workdir {workdir}" if args.workdir else ""))
    return 0 if not res["leftover_agents"] and not res["server_left_alive"] else 1


def _resolve_cli(args) -> Path:
    if getattr(args, "bin_dir", None):
        return Path(args.bin_dir).expanduser().resolve() / "mypulse"
    return _default_bin_dir().expanduser().resolve() / "mypulse"


def cmd_clean(args) -> int:
    workdir = Path(args.workdir).expanduser().resolve() if args.workdir else DEFAULT_WORKDIR
    if not workdir.exists():
        print(f"No simulator environment at {workdir} (nothing to clean).")
        return 0
    if not is_simulator_dir(workdir):
        print(f"Refusing to clean {workdir}: it is not a {TOOL_ID} environment "
              f"(missing valid {MARKER_FILE}). clean only removes simulator-owned directories.", file=sys.stderr)
        return 2
    state = load_state(workdir)
    if state:
        res = _stop_workdir(workdir, cli_bin=_resolve_cli(args), note="clean")
        if not res.get("ok") or res.get("leftover_agents") or res.get("server_left_alive"):
            print(f"Refusing to remove {workdir}: processes are still running ({res})", file=sys.stderr)
            return 1
    size = 0
    for root, dirs, files in os.walk(workdir):
        for f in files:
            try:
                size += os.path.getsize(os.path.join(root, f))
            except OSError:
                pass
    resolved = workdir.resolve()
    if resolved == Path(resolved.anchor) or resolved == Path.home().resolve() or resolved == ROOT.resolve():
        print(f"Refusing to remove unsafe path {workdir}", file=sys.stderr)
        return 2
    shutil.rmtree(resolved)
    print(f"Cleaned simulator environment {resolved} (freed {size / 1024 / 1024:.2f} MiB)")
    return 0


# ---------------------------------------------------------------------------
# CLI
# ---------------------------------------------------------------------------

def _common_workdir_args(p):
    p.add_argument("--workdir", default=None, help="simulator environment directory (default: <repo>/.team-sim)")


def build_parser() -> argparse.ArgumentParser:
    ap = argparse.ArgumentParser(
        prog="simulate_team.py",
        description="MyPulse lightweight real-team activity simulator (isolated server + real agents + real git).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=(
            "examples:\n"
            "  simulate_team.py run --users 5 --projects 3\n"
            "  simulate_team.py run --users 10 --speed 5 --seed 42 --duration 600\n"
            "  simulate_team.py run --scenario collaborative --speed 2\n"
            "  simulate_team.py run --scenario identity-presence --speed 3 --duration 60\n"
            "  simulate_team.py status\n  simulate_team.py stop\n  simulate_team.py clean\n"
        ),
    )
    sub = ap.add_subparsers(dest="command", required=True)

    r = sub.add_parser("run", help="start an isolated simulator environment and run until stopped/duration")
    r.add_argument("--scenario", default=None, choices=["collaborative", "identity-presence"],
                   help="built-in team scenario (default: collaborative; identity-presence = scripted "
                        "5-state presence + remote identity migration probe team)")
    r.add_argument("--config", default=None, help="JSON team config (users/devices/projects/branches/worktrees)")
    r.add_argument("--users", type=int, default=None, help="number of simulated users (default 5)")
    r.add_argument("--projects", type=int, default=None, help="number of projects (default 3)")
    r.add_argument("--devices-per-user", type=int, default=None,
                   help="exact devices per user (default: auto, ~half of users get a second device)")
    r.add_argument("--speed", type=float, default=None, help="simulation speed multiplier (default 1.0)")
    r.add_argument("--seed", type=int, default=None, help="random seed for reproducible logical behaviour (default 42 / config)")
    r.add_argument("--duration", type=float, default=None, help="wall-clock run seconds; 0 = until stopped (default 0)")
    r.add_argument("--workdir", default=None, help="environment directory (default: <repo>/.team-sim)")
    r.add_argument("--port", type=int, default=None, help="port for the isolated server (default: free port)")
    r.add_argument("--server-url", default=None,
                   help="use an existing loopback test server instead of spawning one (requires --admin-token)")
    r.add_argument("--admin-token", default=None, help="admin token for --server-url")
    r.add_argument("--allow-remote-server", action="store_true",
                   help="explicitly allow a non-loopback --server-url (never use production)")
    r.add_argument("--no-server-faults", action="store_true", help="disable scheduled server pause/resume faults")
    r.add_argument("--bin-dir", default=None, help="directory with release binaries (default: <repo>/target/release)")
    r.add_argument("--status-interval", type=float, default=15.0, help="seconds between status lines (0 disables)")
    r.add_argument("--hour-seconds", type=float, default=DEFAULT_HOUR_SECONDS,
                   help="logical seconds per simulated hour of the work-window cycle (default 20)")
    r.set_defaults(func=cmd_run)

    s = sub.add_parser("status", help="show simulator status, processes, dashboard URL and live state counts")
    _common_workdir_args(s)
    s.add_argument("--json", action="store_true", help="machine-readable status")
    s.set_defaults(func=cmd_status)

    st = sub.add_parser("stop", help="gracefully stop a running simulator (keeps environment/logs)")
    _common_workdir_args(st)
    st.add_argument("--bin-dir", default=None, help="directory with release binaries (for safe recovery)")
    st.set_defaults(func=cmd_stop)

    c = sub.add_parser("clean", help="stop and remove a simulator environment (only simulator-owned directories)")
    _common_workdir_args(c)
    c.add_argument("--bin-dir", default=None, help="directory with release binaries (for safe recovery)")
    c.set_defaults(func=cmd_clean)
    return ap


def main(argv=None) -> int:
    ap = build_parser()
    args = ap.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
