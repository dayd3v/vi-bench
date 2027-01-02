"""vi-bench modules: what the core needs to know about builds, read from modules/ (format: ../AGENTS.md).

The core (bench, capture, analysis, GUI) names no build and no build's variables. It asks a Family for what it
wants ("rt": "on") and gets the variables that do it.
"""

from __future__ import annotations

import copy
import json
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent / "modules"
FAMILY_SCHEMA, BUILD_SCHEMA = "vi-bench.family/1", "vi-bench.build/1"
STATUSES = ("works", "partial", "untested", "unsupported")
# Every setting the core asks for, with the values it may ask (../AGENTS.md)
SETTINGS = {"output": ("3840x2160",), "upscaling": ("quality",), "upscaler": ("dlss", "fsr", "xess"),
            "frame_generation": ("off",), "hdr": ("off",), "overlay": ("on",), "frame_rate": ("max",), "rt": ("on", "off"),
            "picture": ("plain",), "dlss_model": ("K",)}
LAUNCH_KEYS = {"args", "game_exe", "env", "game", "saves", "pad"}
LOG_GROUPS = {"compiling": {"dropped", "making"}, "draws": {"time", "draws"}, "waits": {"time", "ms"}, "refused": {"var", "value"},
              "render": {"render", "output"}}
FAMILY_KEYS = {"schema", "id", "extends", "title", "prefix", "folders", "settings", "frame_cap", "drop", "keep", "log",
               "close_s", "note", "launch", "exe", "runner_text", "vise_loader"}
BUILD_KEYS = {"schema", "id", "family", "status", "tested", "version", "note", "exe", "asset", "timeouts", "settings"}


class ModuleError(ValueError):
    pass


def _without_null(settings: dict) -> dict:
    """null in place of a setting takes back what the family it extends (or the build's family) says about it."""
    return {k: v for k, v in settings.items() if v is not None}


class Family:
    """One build family. Built from its file with what it extends already merged in."""

    def __init__(self, d: dict, lineage: str):
        self.id, self.title, self.prefix, self.lineage = d["id"], d["title"], d["prefix"], lineage
        folders = {k: self._p(v) for k, v in d.get("folders", {}).items()}
        self.data_dir_env = folders.get("data")
        self.game_dir_env, self.cache_dir_env = folders.get("game"), folders.get("cache")
        self.settings = _without_null(d.get("settings", {}))
        self.frame_cap = d.get("frame_cap")
        self.drop = tuple(self._p(x).upper() for x in d.get("drop", ()))
        self.keep = tuple(x.upper() for x in d.get("keep", ()))
        self.log = {k: re.compile(v) for k, v in d.get("log", {}).items()}
        self.close_s = float(d.get("close_s", 10))
        self.runner_text = d.get("runner_text")   # a text the runner holds and its launchers don't
        self.vise_loader = d.get("vise_loader")   # the name its builds load the agent or VISE by, when not xinput1_4.dll
        self.exe = d.get("exe")   # the family's runner when a folder has several exes (the largest is not always it)
        if not self.data_dir_env:
            raise ModuleError(f"family {self.id}: no data folder variable, so its runs can't be kept off the player's saves")
        self.launch = d.get("launch") or {}
        if not self.launch.get("game_exe") or "{game}" not in self.launch.get("args", ()):
            raise ModuleError(f"family {self.id}: launch doesn't say how its builds start (args with {{game}}, game_exe)")

    def _p(self, s: str) -> str:
        return s.replace("{P}", self.prefix)

    def agent_env(self) -> dict[str, str]:
        """What the agent in the game has to know about the family."""
        return {"VIBENCH_PAD": self.launch["pad"]} if self.launch.get("pad") else {}

    def launch_env(self) -> dict[str, str]:
        return {self._p(k): v for k, v in self.launch.get("env", {}).items()}

    def owns(self, var: str) -> bool:
        return var.upper().startswith(self.prefix + "_")

    def env_for(self, wanted: dict[str, str]) -> tuple[dict[str, str], list[str]]:
        """The variables that do what is wanted, and the wanted settings this family has no way to do (no entry, or
        null for that value). An empty answer needs no variable: the build does it anyway."""
        env, missing = {}, []
        for name, value in wanted.items():
            s = self.settings.get(name) or {}
            if "env" in s:
                env.update({self._p(k): v.replace("{value}", value) for k, v in s["env"].items()})
            elif s.get("values", {}).get(value) is not None:
                env.update({self._p(k): v for k, v in s["values"][value].items()})
            else:
                missing.append(name)
        return env, missing

    def for_build(self, build: dict | None) -> Family:
        """This family with the build's own settings in place of the family's."""
        own = (build or {}).get("settings")
        if not own:
            return self
        f = copy.copy(self)
        f.settings = _without_null({**self.settings, **own})
        return f

    def _rt_only_on(self) -> bool:
        """Ray tracing can't be turned off from outside, so it is on."""
        v = (self.settings.get("rt") or {}).get("values", {})
        return v.get("on") is not None and v.get("off") is None

    def rt_asked(self, env: dict) -> str | None:
        """Ray tracing as these variables ask for it; None when none of the family's does, or they disagree."""
        if self._rt_only_on():
            return "on"
        have = {k.upper(): v.lower() for k, v in env.items()}
        off, _ = self.env_for({"rt": "off"})
        said = {"off" if have[k.upper()] == v.lower() else "on" for k, v in off.items() if k.upper() in have}
        if not said and self.env_for({"rt": "on"}) == ({}, []):
            return "on"   # on unless a variable turns it off, and none does
        return said.pop() if len(said) == 1 else None

    def rt_of(self, env: dict) -> str:
        """Whether a recorded launch has ray tracing on: the first variable of the "off" answer decides."""
        off, _ = self.env_for({"rt": "off"})
        for k, v in off.items():
            return "off" if (env.get(k) or "").lower() == v else "on"
        return "on"


def _read_one(p: Path, schema: str) -> dict:
    try:
        d = json.loads(p.read_text(encoding="utf-8"))
    except (OSError, ValueError) as e:
        raise ModuleError(f"{p.name}: {e}") from e
    if not isinstance(d, dict):
        raise ModuleError(f"{p.name}: not a JSON object")
    if d.get("schema") != schema:
        raise ModuleError(f"{p.name}: schema is {d.get('schema')!r}, expected {schema!r}")
    if d.get("id") != p.stem:
        raise ModuleError(f"{p.name}: its id is {d.get('id')!r}, it must be the file's name")
    return d


def _read(folder: Path, schema: str, errors: list[str] | None = None) -> dict[str, dict]:
    """Every file of a folder. With `errors`, a broken file is noted there and left out instead of raising."""
    out = {}
    for p in sorted(folder.glob("*.json")):
        try:
            out[p.stem] = _read_one(p, schema)
        except ModuleError as e:
            if errors is None:
                raise
            errors.append(str(e))
    return out


def load_families(root: Path = ROOT, errors: list[str] | None = None) -> dict[str, Family]:
    raw = _read(root / "families", FAMILY_SCHEMA, errors)

    def merged(fid: str, seen: tuple = ()) -> tuple[dict, str]:
        d = raw.get(fid)
        if d is None or fid in seen:
            raise ModuleError(f"family {seen[-1]} extends {fid}, which " + ("is missing" if d is None else "extends it back"))
        if not d.get("extends"):
            return d, fid
        base, lineage = merged(d["extends"], (*seen, fid))
        out = {**base, **d}
        for part in ("folders", "settings", "log", "launch"):   # entry by entry; everything else is replaced whole
            out[part] = {**base.get(part, {}), **d.get(part, {})}
        return out, lineage

    out = {}
    for fid in raw:
        try:
            d, lineage = merged(fid)
            for k in ("title", "prefix"):
                if not raw[fid].get(k):
                    raise ModuleError(f"family {fid}: no {k}")
            try:
                out[fid] = Family(d, lineage)
            except re.error as e:
                raise ModuleError(f"family {fid}: a log pattern doesn't compile: {e}") from e
        except ModuleError as e:
            if errors is None:
                raise
            errors.append(str(e))
    # a family others extend comes first
    return dict(sorted(out.items(), key=lambda kv: (kv[1].lineage, kv[0] != kv[1].lineage, kv[0])))


def load_builds(root: Path = ROOT, errors: list[str] | None = None) -> dict[str, dict]:
    return _read(root / "builds", BUILD_SCHEMA, errors)


# A broken file costs its own family or build, not every command. `modules --check` reports it.
LOAD_ERRORS: list[str] = []
FAMILIES = load_families(errors=LOAD_ERRORS)
BUILDS = load_builds(errors=LOAD_ERRORS)


def build_info(lab_id: str | None) -> dict:
    """The build's own entry, {} when it has none."""
    return BUILDS.get(lab_id or "", {})


def family_of_var(var: str, started: Family | None = None) -> Family | None:
    """The family a variable belongs to: of A_ and A_B_, the longer name is the right one; of two families with the
    same prefix, the one of the exe that is started."""
    return max((f for f in FAMILIES.values() if f.owns(var)), key=lambda f: (len(f.prefix), f is started), default=None)


def _no_answer(f: Family, name: str, value: str) -> bool:
    s = f.settings[name]
    return "env" not in s and value not in s.get("values", {})


def check(root: Path = ROOT) -> list[str]:
    """Everything wrong with the module files, in words; [] when they are fine."""
    problems = []
    try:
        fams, builds = load_families(root), load_builds(root)
        raw = _read(root / "families", FAMILY_SCHEMA)
    except ModuleError as e:
        return [str(e)]
    prefixes: dict[str, str] = {}
    for fid, f in fams.items():
        problems += [f"family {fid}: unknown field {k}" for k in sorted(set(raw[fid]) - FAMILY_KEYS)]
        if not re.fullmatch(r"[A-Z][A-Z0-9]*(_[A-Z0-9]+)*", f.prefix):
            problems.append(f"family {fid}: prefix {f.prefix!r} must be capital letters and digits")
        if f.vise_loader and not re.fullmatch(r"[\w-]+\.dll", f.vise_loader):
            problems.append(f"family {fid}: vise_loader {f.vise_loader!r} is not the name of a DLL")
        if f.prefix in prefixes and not (f.exe or fams[prefixes[f.prefix]].exe):   # with an exe's name they can be told apart
            problems.append(f"families {prefixes[f.prefix]} and {fid} have the same prefix")
        prefixes[f.prefix] = fid
        problems += [f"family {fid}: the core never asks for the setting {s!r}" for s in sorted(set(f.settings) - set(SETTINGS))]
        for name, values in SETTINGS.items():
            for v in values:
                if name in f.settings and _no_answer(f, name, v):
                    problems.append(f"family {fid}: setting {name} has no answer for {v!r}")
        problems += [f"family {fid}: unknown launch field {k!r}" for k in sorted(set(f.launch) - LAUNCH_KEYS)]
        if f.launch.get("pad") not in (None, "xinput", "keyboard"):
            problems.append(f"family {fid}: launch pad {f.launch['pad']!r} is not 'xinput' or 'keyboard'")
        problems += [f"family {fid}: launch variable {k} isn't one of its own" for k in f.launch_env() if not f.owns(k)]
        for x in (*f.launch.get("game", ()), *f.launch.get("saves", ())):
            if not (isinstance(x, str) or isinstance(x, dict) and isinstance(x.get("file"), str) and not set(x) - {"file", "key"}):
                problems.append(f"family {fid}: launch place {x!r} is neither a folder nor a file with its key")
        for k, rx in f.log.items():
            lacking = LOG_GROUPS.get(k, set()) - set(rx.groupindex)
            if k not in LOG_GROUPS:
                problems.append(f"family {fid}: unknown log pattern {k!r}")
            elif lacking:
                problems.append(f"family {fid}: log pattern {k} lacks the group(s) {', '.join(sorted(lacking))}")
    for bid, b in builds.items():
        problems += [f"build {bid}: unknown field {k}" for k in sorted(set(b) - BUILD_KEYS)]
        if b.get("family") not in fams:
            problems.append(f"build {bid}: unknown family {b.get('family')!r}")
        if b.get("status") not in STATUSES:
            problems.append(f"build {bid}: status {b.get('status')!r} is not one of {', '.join(STATUSES)}")
        for name in b.get("settings", {}):
            f = fams[b["family"]].for_build(b) if b.get("family") in fams else None
            if name not in SETTINGS:
                problems.append(f"build {bid}: the core never asks for the setting {name!r}")
            elif f:
                problems += [f"build {bid}: setting {name} has no answer for {v!r}" for v in SETTINGS[name] if name in f.settings and _no_answer(f, name, v)]
        if b.get("asset"):
            try:
                re.compile(b["asset"])
            except re.error as e:
                problems.append(f"build {bid}: asset is not a valid regex: {e}")
        problems += [f"build {bid}: unknown timeout {k}" for k in sorted(set(b.get("timeouts", {})) - {"world_s", "compile_s"})]
    return problems
