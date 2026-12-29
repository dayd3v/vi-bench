"""Other launchers people install builds with: where they keep the builds, the game and the saves, so that vi-bench
works beside them without being told. What a launcher does is data (modules/launchers, format: ../AGENTS.md); this
file names none. Their files are only read. Without any of them installed nothing changes.
"""

from __future__ import annotations

import json
import os
import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent / "modules" / "launchers"
SCHEMA = "vi-bench.launcher/1"
KEYS = {"schema", "id", "title", "note", "portable", "config", "game", "builds", "saves", "release"}
PLACE_KEYS = {"key", "else", "sub", "depth", "lab"}


def load(root: Path = ROOT, problems: list[str] | None = None) -> list[dict]:
    """Every launcher file that can be used. What is wrong with the others goes into `problems`."""
    out, problems = [], problems if problems is not None else []
    for p in sorted(root.glob("*.json")):
        try:
            d = json.loads(p.read_text(encoding="utf-8"))
        except (OSError, ValueError) as e:
            problems.append(f"launcher {p.name}: {e}")
            continue
        wrong = _wrong(d, p.stem)
        problems += [f"launcher {p.stem}: {w}" for w in wrong]
        if not wrong:
            out.append(d)
    return out


def _wrong(d, name: str) -> list[str]:
    if not isinstance(d, dict) or d.get("schema") != SCHEMA:
        return [f"its schema isn't {SCHEMA!r}"]
    out = [f"unknown field {k}" for k in sorted(set(d) - KEYS)]
    if d.get("id") != name:
        out.append("its id must be the file's name")
    if not isinstance(d.get("title"), str) or not isinstance(d.get("config"), str):
        out.append("it needs a title and a config")
    for what in ("game", "builds", "saves"):
        for x in d.get(what, []):
            if not isinstance(x, dict) or set(x) - PLACE_KEYS or not {"key", "else"} & set(x):
                out.append(f"{what}: {x!r} is not a place")
    if set(d.get("release") or {}) - {"file", "version", "url"}:
        out.append("release has an unknown field")
    return out


def _fill(text: str, home: Path) -> Path | None:
    for k, v in (("home", str(home)), ("roaming", os.environ.get("APPDATA"))):
        if "{" + k + "}" in text:
            if not v:
                return None
            text = text.replace("{" + k + "}", v)
    return Path(os.path.normpath(text))


def _config(d: dict, home: Path) -> dict | None:
    """The launcher's settings; None when it was never used here."""
    p = _fill(d["config"], home)
    try:
        cfg = json.loads(p.read_text(encoding="utf-8-sig"))
        return cfg if isinstance(cfg, dict) else None
    except (OSError, ValueError, AttributeError):
        return None


def installed(extra: list[str] | tuple = (), known: list[dict] | None = None) -> list[tuple[dict, Path, dict]]:
    """(launcher, home, its settings) for each one used on this PC. `extra`: homes of portable copies."""
    homes = [Path(h) for h in (os.environ.get("LOCALAPPDATA"), *extra) if h]
    out = []
    for d in load() if known is None else known:
        for home in dict.fromkeys(homes):
            if (cfg := _config(d, home)) is not None:
                out.append((d, home, cfg))
    return out


def home_in(folder: Path) -> Path | None:
    """The home of a portable copy, when `folder` is the launcher's own folder (or that home itself)."""
    for d in load():
        for home in filter(None, (folder / d["portable"] if d.get("portable") else None, folder)):
            if _config(d, home) is not None:
                return home
    return None


def _places(x: dict, home: Path, cfg: dict) -> list[Path]:
    """The folders one place stands for. A setting can be a folder, an exe, or a list of names with an exe each."""
    said = cfg.get(x.get("key") or "")
    said = [v for v in (said.values() if isinstance(said, dict) else [said]) if isinstance(v, str) and v.strip()]
    if not said and x.get("else"):
        said = [str(p)] if (p := _fill(x["else"], home)) else []
    out = []
    for v in said:
        p = Path(v)
        if not p.is_absolute():
            continue
        p = p.parent if p.suffix.lower() == ".exe" else p
        sub = x.get("sub") or ""
        try:
            if sub.endswith("\\*"):
                out += sorted(Path(e.path) for e in os.scandir(p / sub[:-2]) if e.is_dir())
            elif (p / sub).is_dir():
                out.append(p / sub)
        except OSError:
            continue
    return out


def folders(what: str, extra=()) -> list[Path]:
    """The game folders ("game") or the data folders with saves ("saves") the launchers know. A build's own data
    folder is the `data` in it."""
    out = []
    for d, home, cfg in installed(extra):
        out += [p for x in d.get(what, []) for p in _places(x, home, cfg)]
        if what == "saves":
            out += [p / "data" for x in d.get("builds", []) for p in _places(x, home, cfg)]
    return list(dict.fromkeys(out))


def build_places(extra=()) -> list[dict]:
    """Where the launchers put builds: [{folder, depth, lab, launcher}]. `depth`: how far down the runner may be."""
    out, seen = [], set()
    for d, home, cfg in installed(extra):
        for x in d.get("builds", []):
            for p in _places(x, home, cfg):
                if (key := str(p).lower()) not in seen:
                    seen.add(key)
                    out.append({"folder": p, "depth": x.get("depth", 4), "lab": x.get("lab"), "launcher": d["title"]})
    return out


def note_of(folder: Path, extra=()) -> dict | None:
    """What a launcher knows about the build in `folder`: {launcher, version, repo, lab}; None: it isn't from one.
    The version and the repository are in the note it leaves beside an unpacked release."""
    folder = Path(folder)
    for b in build_places(extra):
        if folder == b["folder"] or (b["depth"] and folder.is_relative_to(b["folder"])):
            break
    else:
        return None
    out = {"launcher": b["launcher"], "version": None, "repo": None, "lab": b["lab"]}
    for d in load():
        rel = d.get("release")
        if not rel or d["title"] != b["launcher"]:
            continue
        try:
            text = (b["folder"] / rel["file"]).read_text(encoding="utf-8-sig")
        except OSError:
            continue
        said = dict(re.findall(r"^\s*(\w+)\s*=\s*(.*?)\s*$", text, re.M))
        out["version"] = said.get(rel.get("version") or "") or None
        m = re.match(r"https://[^/\s]+/([\w.-]+/[\w.-]+)", said.get(rel.get("url") or "") or "")
        out["repo"] = m.group(1) if m else None
    return out
