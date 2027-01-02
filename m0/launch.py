"""How vi-bench starts a build it knows, on any PC: the family's module says the command and the variables
(../AGENTS.md, `launch`), this file fills in the PC's own folders. Nobody has to start the build by hand first.

Only two things differ from PC to PC: where the game is and where the player's saves are. Both are looked for where
the runners' own launchers keep or note them. A game folder the user chose, and what a build's own launch record
showed, are kept in <state>/pc.json.
"""

from __future__ import annotations

import contextlib
import json
import msvcrt
import os
import re
import subprocess
import threading
import time
from pathlib import Path

import launchers
import modules


def places(here: Path) -> tuple[Path, Path]:
    """Where vi-bench, whose engine is in `here`, keeps its own files (<state>) and the results. In a release
    everything is in one folder: vi-bench.exe, data (the engine, with <state> as data\\user) and results. From the
    repository: %LOCALAPPDATA%\\vi-bench and m0\\sessions. VIBENCH_STATE and VIBENCH_SESSIONS change either."""
    if (here / "plugin" / "vibench_agent.dll").is_file():
        state, results = here / "user", here.parent / "results"
    else:
        state, results = Path(os.environ.get("LOCALAPPDATA", str(Path.home()))) / "vi-bench", here / "sessions"
    return Path(os.environ.get("VIBENCH_STATE") or state), Path(os.environ.get("VIBENCH_SESSIONS") or results)


STATE, SESSIONS_DEFAULT = places(Path(__file__).resolve().parent)


def write_json(p: Path, d, tries_s: float = 2) -> None:
    """Every JSON file vi-bench writes: whole or not at all. Another program can have the old file open for a
    moment (a virus scanner, the launcher), and Windows then refuses to replace it: tried again for `tries_s`."""
    p.parent.mkdir(parents=True, exist_ok=True)
    tmp = p.with_name(f"{p.name}.{os.getpid()}-{threading.get_ident()}.tmp")
    until = time.monotonic() + tries_s
    try:
        tmp.write_text(json.dumps(d, indent=1), encoding="utf-8")
        while True:
            try:
                os.replace(tmp, p)
                return
            except PermissionError:
                if time.monotonic() >= until:
                    raise
                time.sleep(0.05)
    except BaseException:
        tmp.unlink(missing_ok=True)
        raise


def _read_pc() -> dict:
    """pc.json, {} when there is none. OSError or ValueError: it is there, but can't be read."""
    for wait in (0.05, 0.1, 0.2, None):
        try:
            d = json.loads((STATE / "pc.json").read_text(encoding="utf-8"))
            return d if isinstance(d, dict) else {}
        except FileNotFoundError:
            return {}
        except OSError:   # being replaced right now
            if wait is None:
                raise
            time.sleep(wait)
    return {}


def _pc() -> dict:
    try:
        return _read_pc()
    except (OSError, ValueError):
        return {}


@contextlib.contextmanager
def _pc_lock(wait_s: float = 5):
    """One writer of pc.json at a time: the launcher starts a detect for every build at once. Windows lets go of
    the lock when the process ends. Yields whether it was got."""
    STATE.mkdir(parents=True, exist_ok=True)
    fd = os.open(STATE / "pc.lock", os.O_RDWR | os.O_CREAT)
    try:
        until, got = time.monotonic() + wait_s, False
        while not got:
            try:
                msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
                got = True
            except OSError:
                if time.monotonic() >= until:
                    break
                time.sleep(0.02)
        yield got
        if got:
            os.lseek(fd, 0, os.SEEK_SET)
            msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
    finally:
        os.close(fd)


def _keep(caches: dict | None = None, **new) -> None:
    def merged(old: dict) -> dict:
        return {**old, **new, **({"caches": {**old.get("caches", {}), **caches}} if caches else {})}

    if merged(now := _pc()) == now:
        return
    with _pc_lock() as got:
        if not got:
            return   # never write what others are writing: it is learnt again the next time
        try:
            old = _read_pc()
        except ValueError:   # broken: kept for a look, and begun anew
            os.replace(STATE / "pc.json", STATE / "pc.bad.json")
            old = {}
        except OSError:
            return   # unreadable for now: writing would lose what is in it
        write_json(STATE / "pc.json", merged(old))


def _cache_key(exe: Path) -> str:
    """Which runtime an exe is, cheaply: copies of one share a pipeline cache, other builds with the same exe name don't."""
    s = exe.stat()
    return f"{exe.name.lower()}|{s.st_size}|{int(s.st_mtime)}"


def learn(fam: modules.Family, rec: dict) -> None:
    """What a build's own launch record shows about this PC: the game, the saves, and the runtime's pipeline cache
    (another folder with the same runtime uses it too, instead of compiling everything again)."""
    env = {k.upper(): v for k, v in rec.get("env", {}).items()}
    new = {k: env[var] for k, var in (("seen_game", fam.game_dir_env), ("seen_saves", fam.data_dir_env)) if var and env.get(var)}
    caches = {_cache_key(Path(rec["exe"])): env[fam.cache_dir_env]} if fam.cache_dir_env and env.get(fam.cache_dir_env) else None
    _keep(caches, **new)


# ---------------------------------------------------------------------------------------------
# places on this PC

def _place(text: str, runner: Path | None) -> Path | None:
    """{runner}, {local} and {roaming} filled in; None when the PC or the question has no such folder."""
    known = {"runner": str(runner) if runner else None, "local": os.environ.get("LOCALAPPDATA"), "roaming": os.environ.get("APPDATA")}
    for k, v in known.items():
        if "{" + k + "}" in text:
            if not v:
                return None
            text = text.replace("{" + k + "}", v)
    return Path(os.path.normpath(text))


def _find_key(d, key: str):
    if isinstance(d, dict):
        if isinstance(d.get(key), str):
            return d[key]
        d = list(d.values())
    return next((v for x in d if (v := _find_key(x, key))), None) if isinstance(d, list) else None


def _noted(note: dict, runner: Path | None) -> Path | None:
    """The folder a runner's launcher noted in its settings: the value of `key` (.json, .toml), else the first line."""
    p = _place(note["file"], runner)
    try:
        text = p.read_text(encoding="utf-8-sig") if p else ""
        if not note.get("key"):
            v = text.strip().splitlines()[0].strip() if text.strip() else None
        elif p and p.suffix == ".toml":
            m = re.search(rf"""^\s*{re.escape(note['key'])}\s*=\s*(?:'([^']*)'|("(?:[^"\\]|\\.)*"))""", text, re.M)
            v = (m.group(1) or json.loads(m.group(2) or '""')) if m else None
        else:
            v = _find_key(json.loads(text), note["key"]) if text else None
    except (OSError, ValueError):
        return None
    return Path(v) if v else None


def _places(what: str, runner: Path | None):
    """Every place any family's module names, then those of other launchers: it is the same game and the same saves
    for all of them."""
    for fam in modules.FAMILIES.values():
        for x in fam.launch.get(what, ()):
            p = _noted(x, runner) if isinstance(x, dict) else _place(x, runner)
            if p and p.is_absolute():
                yield p
    yield from launchers.folders(what, launcher_homes())


def launcher_homes() -> list[str]:
    """Portable copies of other launchers the user has shown vi-bench."""
    return [h for h in _pc().get("launcher_homes") or [] if isinstance(h, str)]


def learn_launcher(folder: Path) -> bool:
    """Whether `folder` is another launcher's own folder; it is remembered."""
    home = launchers.home_in(Path(folder).resolve())
    if home and str(home).lower() not in [h.lower() for h in launcher_homes()]:
        _keep(launcher_homes=[*launcher_homes(), str(home)])
    return bool(home)


def game_in(folder: Path | None) -> Path | None:
    """The folder with the game's exe: `folder`, or the one it is in when `folder` names the exe itself."""
    exes = {f.launch["game_exe"] for f in modules.FAMILIES.values()}
    for d in (folder, folder.parent) if folder else ():
        if any((d / e).is_file() for e in exes):
            return d
    return None


def choose_game(folder: Path) -> Path | None:
    """The user's answer, for every build without a launch record of its own. None: the game isn't there."""
    folder = Path(folder).resolve()
    inside = sorted(x for x in folder.iterdir() if x.is_dir()) if folder.is_dir() else []
    found = next((g for d in (folder, *inside) if (g := game_in(d))), None)
    if found:
        _keep(game=str(found))
    return found


def game_folder(runner: Path | None = None) -> Path | None:
    pc = _pc()
    for p in (*(Path(pc[k]) for k in ("game", "seen_game") if pc.get(k)), *_places("game", runner)):
        if found := game_in(p):
            return found
    return None


def saves_folders(title: str, runner: Path | None = None) -> list[Path]:
    """The data folders on this PC that hold saves of the game, the last played first. Only read."""
    seen = _pc().get("seen_saves")
    newest: dict[Path, float] = {}
    for p in (*([Path(seen)] if seen else []), *_places("saves", runner)):
        try:
            times = [f.stat().st_mtime for f in (p / title / "saves").rglob("*") if f.is_file()]
            if times:
                newest[p.resolve()] = max(times)
        except OSError:
            continue
    return sorted(newest, key=lambda p: -newest[p])


# ---------------------------------------------------------------------------------------------
# the launch

def known(runner: Path, fam: modules.Family, exe: Path, system_env: dict, reads) -> dict | None:
    """The launch of a known family's build in folder `runner`. None: the game's folder isn't known.
    `reads(name)`: whether the exe reads that variable."""
    game = game_folder(runner)
    if not game:
        return None
    own = runner / "vi-bench"
    env = dict(system_env)
    env[fam.data_dir_env] = str(own / "data")   # never played on: every run gets its own copy of vi-bench's save
    if fam.game_dir_env:
        env[fam.game_dir_env] = str(game)
    if fam.cache_dir_env:
        # an own cache: two runtimes sharing one would throw away each other's pipelines at every change
        env[fam.cache_dir_env] = _pc().get("caches", {}).get(_cache_key(exe)) or str(own / "cache")
    for k, v in fam.launch_env().items():
        inside = "{runner}" in v
        v = v.replace("{runner}", str(runner))
        # a file of the build has to be there; one in vi-bench's own folder is the build's to make
        if reads(k) and (not inside or Path(v).exists() or own in Path(v).parents):
            env[k] = v
    title = game / fam.launch["game_exe"]
    args = [str(title) if a == "{game}" else a for a in fam.launch["args"]]
    return {"schema": "vi-bench.launch/1", "exe": str(exe), "command_line": f'"{exe}" ' + subprocess.list2cmdline(args),
            "cwd": str(runner), "env": env, "known": True}


def exe_to_start(rec: dict) -> str | None:
    """The program for Popen's `executable`: only when the command line starts with a bare name (a launch recorded
    from a console), which Windows wouldn't look for in the build's folder."""
    m = re.match(r'\s*(?:"([^"]*)"|(\S+))', rec["command_line"])
    first = (m.group(1) or m.group(2) or "") if m else ""
    return None if re.search(r"[\\/]", first) else rec["exe"]
