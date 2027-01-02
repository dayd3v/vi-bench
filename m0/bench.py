"""vi-bench engine: launch, wait, measure, close, repeat, compare, report. No one at the PC.

Windows, Python 3.11, standard library only. The launcher (../launcher) drives it with --events; agents
use the same commands (see ../AGENTS.md). Each command prints one JSON object as its last stdout line;
progress goes to stderr.

  prepare --folder DIR     installs the agent and the scene script, and the
                           scene spots
  detect --folder DIR      what a build folder is and what it still needs
  scan --folder DIR        build folders in DIR
  game [--folder DIR]      where the game is; --folder says it when it isn't found, once for every build
  run --plan FILE          {"set", "runs", "variants": [{"name", "runner", "env"}], "rt", "own_settings", "mute"}; variants may be different build folders
  run --runner DIR --variant NAME[:K=V,...] [--variant ...] [--runs N] [--set SET]
                           every run: a fresh copy of vi-bench's own save, the runner started as recorded plus
                           the Lab settings and the variant's switches, menus pressed, the scenes played
                           and captured, the game closed. Variants interleave (A B A B). Ends with Welch
                           95 % verdicts per phase and a PortWatch report card per variant.
  report --runner DIR      one benchmark run of one build for PortWatch
  unprepare --folder DIR   takes out of a build folder what Prepare put there
  sessions / compare A B   past results; two results (SESSION[:VARIANT]) against each other
  explore / savespot KIND  the game left open for picking scene spots; save the current one

--events (before the command) prints JSON-lines progress on stdout for the GUI: {"ev": "log" | "plan" |
"gpu_busy" | "cpu_busy" | "run_start" | "stage" | "marker" | "shot" | "run_end" | "result", ...}; the last line is still the result.

Exit codes: 0 done; 1 setup error; 3 some runs failed (results for the rest); 4 every run failed;
9 another benchmark is running (lock).
"""

from __future__ import annotations

import _winapi
import argparse
import contextlib
import csv
import ctypes
import ctypes.wintypes as wt
import json
import math
import msvcrt
import os
import shutil
import statistics as st
import subprocess
import sys
import re
import threading
import time
import winreg
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
REPO = HERE.parent
sys.path.insert(0, str(HERE))
import admin  # noqa: E402
import analyze_m0  # noqa: E402
import audio  # noqa: E402
import builds  # noqa: E402
import capture_m0  # noqa: E402
import launch  # noqa: E402
import launchers  # noqa: E402
import modules  # noqa: E402
import nvheap  # noqa: E402
import procmem  # noqa: E402

STATE, SESSIONS_DEFAULT = launch.STATE, launch.SESSIONS_DEFAULT
# In a release the plugin, PresentMon and the screenshot helper sit beside this file.
# From the repository: the plugin's cargo build and the tools folder next to vi-bench.
PLUGIN_BUILD = next((p for p in (HERE / "plugin" / "vibench_agent.dll",
                                 REPO / "agent-plugin" / "target" / "release" / "vibench_agent.dll") if p.is_file()),
                    REPO / "agent-plugin" / "target" / "release" / "vibench_agent.dll")
SCRIPT_SRC = HERE / "vibench_m0.luau"
FONT_DIRS = [Path(os.environ.get("WINDIR", r"C:\Windows")) / "Fonts"]
PRESENTMON_DEFAULT = next((p for d in (HERE / "presentmon", REPO.parent / "tools" / "PresentMon")
                           for p in sorted(d.glob("PresentMon*x64.exe"), reverse=True)),
                          REPO.parent / "tools" / "PresentMon" / "PresentMon-x64.exe")
SHOT_EXE = next((p for p in (REPO / "launcher" / "target" / "release" / "vibench-shot.exe", HERE / "vibench-shot.exe") if p.is_file()), None)
EVENTS = False
# Set once nobody reads our output any more: the launcher was closed or crashed. Nothing is printed from then on.
LISTENER_GONE = threading.Event()
# Set when somebody asks for a stop: the line "stop" on stdin (with --events), or `bench.py stop`.
STOP = threading.Event()
_print_lock = threading.Lock()

# What a build family needs is in its module (modules.py); nothing here names one. Every family takes the title's
# writable data folder from a variable of its own.
DATA_DIR_ENV = tuple(f.data_dir_env for f in modules.FAMILIES.values())
TITLE_ID = "7952987A"
SAVE = Path(__file__).resolve().parent / "save"   # what every run plays on, so all PCs start alike
# What is the user's in <data>\<title> and watched during a run: progress, and the game's own settings.
OWN_SETTINGS = ("settings.ini", "storage")
WATCHED = ("saves", *OWN_SETTINGS)
# Recorded variables that would disturb a measurement: scripted pad input and timed setting changes.
DEFAULT_UNSET = tuple(k for f in modules.FAMILIES.values() for k in f.drop)


def say(msg: str) -> None:
    if EVENTS:
        emit("log", msg=msg)
    else:
        try:
            print(f"[{datetime.now():%H:%M:%S}] {msg}", file=sys.stderr, flush=True)
        except (OSError, ValueError):
            pass


def put_line(d: dict) -> None:
    """One JSON line on stdout. Never raises: a closed pipe must not keep a run from closing the game."""
    if LISTENER_GONE.is_set():
        return
    line = json.dumps(analyze_m0.clean(d)) + "\n"
    with _print_lock:
        try:
            sys.stdout.write(line)
            sys.stdout.flush()
        except (OSError, ValueError):
            LISTENER_GONE.set()


def stopping() -> bool:
    return STOP.is_set() or LISTENER_GONE.is_set()


def watch_stdin() -> None:
    """Waits for "stop" on a piped stdin. It looks before it reads: a read that blocks would hang every child
    process that inherits the handle. No pipe, or one that is closed, means there is nobody who could ask."""
    k32 = ctypes.WinDLL("kernel32")
    k32.PeekNamedPipe.argtypes = (wt.HANDLE, ctypes.c_void_p, wt.DWORD, ctypes.c_void_p, ctypes.POINTER(wt.DWORD),
                                  ctypes.c_void_p)

    def loop() -> None:
        got = b""
        try:
            h = msvcrt.get_osfhandle(0)
            while not stopping():
                n = wt.DWORD()
                if not k32.PeekNamedPipe(h, None, 0, None, ctypes.byref(n), None):
                    return
                if n.value:
                    got += os.read(0, n.value)
                    if b"stop" in [x.strip() for x in got.split(b"\n")[:-1]]:
                        STOP.set()
                time.sleep(0.2)
        except OSError:
            return

    threading.Thread(target=loop, daemon=True).start()


class Progress:
    """How far this process's benchmark is, in STATE/progress.json, so that `status` and `stop` work from any other
    process. The file stays when it ends: `status` then says how. Never worth a run: what can't be written is left out."""

    def __init__(self) -> None:
        self.now: dict | None = None
        self.lock = threading.Lock()

    def begin(self) -> None:
        """With bench.lock held. A request to stop that is still there was meant for an earlier benchmark."""
        with self.lock:
            with contextlib.suppress(OSError):
                stop_file().unlink(missing_ok=True)
            self.now = {"pid": os.getpid(), "born": procmem.born(os.getpid()),
                        "started": datetime.now().isoformat(timespec="seconds"), "run": 0, "stage": "starting"}
            self.write()
        threading.Thread(target=self.wait_for_stop, args=(self.now,), daemon=True).start()

    def event(self, ev: str, kw: dict) -> None:
        with self.lock:
            if self.now is None:
                return
            if ev == "plan":
                self.now.update(session=kw["session"], set=kw["set"], runs_planned=kw["total"], runs_done=0,
                                variants=[v["name"] for v in kw["variants"]])
            elif ev == "run_start":
                self.now.update(run=kw["i"], variant=kw["variant"], attempt=kw["attempt"], stage="starting", scene=None)
            elif ev == "stage":
                self.now.update(stage=kw["stage"], note=kw.get("note"))
            elif ev == "marker" and kw.get("scene") and kw.get("phase"):
                scene = f"{str(kw['phase']).split('.')[0]} ({kw['scene']} of {kw.get('scenes')})"
                if scene == self.now.get("scene"):
                    return   # nothing is written inside a scene
                self.now.update(scene=scene)
            elif ev == "run_end":
                self.now.update(scene=None, runs_done=self.now.get("runs_done", 0) + (kw["status"] == "done"))
            else:
                return
            self.write()

    def end(self, code: int, result: dict) -> None:
        with self.lock:
            if self.now is None:
                return
            for k in ("stage", "note", "scene"):
                self.now.pop(k, None)
            self.now.update(ended=datetime.now().isoformat(timespec="seconds"), exit_code=code,
                            **{k: result[k] for k in ("status", "reason", "summary", "other_summaries", "runs_done") if k in result})
            self.write()
            self.now = None

    def write(self) -> None:
        try:
            _write_json(progress_file(), analyze_m0.clean(self.now))
        except OSError:
            pass

    def wait_for_stop(self, mine: dict) -> None:
        while self.now is mine and not stopping():
            if stop_file().exists():
                STOP.set()
            time.sleep(0.5)


PROGRESS = Progress()


def progress_file() -> Path:
    return STATE / "progress.json"


def stop_file() -> Path:
    return STATE / "stop"


def emit(ev: str, **kw) -> None:
    """One JSON-lines event on stdout (only with --events); `status` gets to know it always."""
    PROGRESS.event(ev, kw)
    if EVENTS:
        put_line({"ev": ev, "t": datetime.now().isoformat(timespec="seconds"), **kw})


def finish(code: int, **result) -> int:
    PROGRESS.end(code, result)
    result = {"exit_code": code, **result}
    if EVENTS:
        result = {"ev": "result", **result}
    put_line(analyze_m0.clean(result))
    return code


# ---------------------------------------------------------------------------------------------
# install and launch record

def load_launch(runner: Path) -> dict:
    """The folder's own recorded launch, else the one its family's module says (launch.py)."""
    rec = builds.load_launch(runner)
    if not rec:
        raise SystemExit(finish(1, status="setup_error", reason=(
            f"vi-bench can't start {runner}: " + " ".join(builds.detect(runner, lab=False, hash_exe=False)["problems"])
            + " (`bench.py game --folder DIR` says where the game is)")))
    return rec


# The places the scenes play at (saved by the user in game) and what the script learned about the world
# belong to vi-bench, not to one build: they live in STATE/spots.json and are copied into every build's
# script storage before each run, so every build plays exactly the same scenes.
SPOT_KEYS = ("spots_busy", "spot_busy", "spot_boat", "spot_indoor", "spot_fastroad",
             "rain_weather")
SPOTS_FILE = STATE / "spots.json"
DEFAULT_SPOTS = HERE / "default_spots.json"   # shipped: the places every scene plays at


def storage_path(runner: Path) -> Path:
    return runner / "scripts" / ".data" / "vibench_m0.json"


def _read_json(p: Path) -> dict:
    try:
        d = json.loads(p.read_text(encoding="utf-8"))
        return d if isinstance(d, dict) else {}
    except (OSError, json.JSONDecodeError):
        return {}


_write_json = launch.write_json


def remember_spots(runner: Path, force: bool = False) -> list[str]:
    """Takes the spots from a build's storage into vi-bench's own file: all of them with force (a spot
    was just saved there), else only the ones vi-bench doesn't have yet."""
    theirs = {k: v for k, v in _read_json(storage_path(runner)).items() if k in SPOT_KEYS}
    central = _read_json(SPOTS_FILE)
    new = [k for k, v in theirs.items() if force and central.get(k) != v or k not in central]
    if new:
        central.update({k: theirs[k] for k in new})
        _write_json(SPOTS_FILE, central)
    return new


def seed_spots() -> list[str]:
    """Fills what vi-bench's own file lacks from the shipped spots; never changes a spot that is there. The busy
    views are numbered: a list with only the script's own first two gets the rest."""
    central, new = _read_json(SPOTS_FILE), []
    for k, v in _read_json(DEFAULT_SPOTS).items():
        if k not in SPOT_KEYS:
            continue
        have = central.get(k)
        if have is None:
            central[k] = v
        elif k == "spots_busy" and isinstance(have, list) and len(have) < len(v):
            central[k] = have + v[len(have):]
        else:
            continue
        new.append(k)
    if new:
        _write_json(SPOTS_FILE, central)
    return new


def push_spots(runner: Path) -> list[str]:
    """vi-bench's spots into the build's script storage (the game must not be running)."""
    central = _read_json(SPOTS_FILE)
    if not central:
        return []
    sp = storage_path(runner)
    st = _read_json(sp)
    changed = [k for k, v in central.items() if st.get(k) != v]
    if changed:
        st.update(central)
        _write_json(sp, st)
    return changed


def install(runner: Path) -> list[str]:
    done = []
    if not PLUGIN_BUILD.exists():
        raise SystemExit(finish(1, status="setup_error", reason=f"plugin not built: {PLUGIN_BUILD} (cargo build --release in agent-plugin)"))
    if why := builds.taken(runner):
        raise SystemExit(finish(1, status="setup_error", reason=why))
    dst = builds.agent_file(runner)
    dst.parent.mkdir(exist_ok=True)
    if not dst.exists() or dst.read_bytes() != PLUGIN_BUILD.read_bytes():
        shutil.copy2(PLUGIN_BUILD, dst)
        done.append(str(dst))
    sdst = runner / "scripts" / "vibench_m0.luau"
    sdst.parent.mkdir(exist_ok=True)
    src = SCRIPT_SRC.read_text(encoding="utf-8")
    if not sdst.exists() or sdst.read_text(encoding="utf-8") != src:   # a start token left in it counts too
        sdst.write_text(src, encoding="utf-8")
        done.append(str(sdst))
    # Fonts for the on-screen checklist, copied from this PC's own fonts (never shipped with vi-bench).
    fdir = runner / "scripts" / "vibench"
    for name in ("segoeui.ttf", "segoeuib.ttf") if dst.suffix == ".asi" else ():   # without VISE the panel uses Windows' own
        fsrc = next((p for p in FONT_DIRS if (p / name).exists()), None)
        fdst = fdir / name
        if fsrc and not fdst.exists():
            fdir.mkdir(exist_ok=True)
            shutil.copy2(fsrc / name, fdst)
            done.append(str(fdst))
        elif not fsrc and not fdst.exists():
            say(f"font {name} not found: the checklist will use the small default font")
    remember_spots(runner)   # a build with spots vi-bench doesn't know yet adds them
    seed_spots()
    if push_spots(runner):
        done.append(str(storage_path(runner)) + " (scene spots)")
    return done


def reset_token(runner: Path) -> None:
    """Takes the start token of a run out of the build's scene script, so nothing is left that could start the scenes
    (only a game started by vi-bench plays them anyway, see the script)."""
    p = runner / "scripts" / SCRIPT_SRC.name
    try:
        have = p.read_text(encoding="utf-8")
        new = re.sub(r"^local AUTORUN_TOKEN: string\? = .*?-- vibench:autorun",
                     "local AUTORUN_TOKEN: string? = nil -- vibench:autorun", have, count=1, flags=re.M)
        if new != have:
            p.write_text(new, encoding="utf-8")
    except (OSError, ValueError) as e:
        say(f"the start token stays in {p}: {e}")


def strip_token(text: str) -> str:
    return re.sub(r"^local AUTORUN_TOKEN: string\? = .*?-- vibench:autorun", "", text, count=1, flags=re.M)


# ---------------------------------------------------------------------------------------------
# save data: every run plays on a copy of vi-bench's own

def family(rec: dict) -> modules.Family | None:
    return modules.FAMILIES.get(builds.family_of_exe(Path(rec["exe"])) or "")


def recorded_data_dir(rec: dict) -> tuple[str, Path]:
    """The variable the runner exe takes its data folder from (by its family, read from the exe itself, so a
    variable the exe ignores is never trusted to keep it off the user's saves), and the recorded folder."""
    fam = family(rec)
    if not fam:
        raise SystemExit(finish(1, status="setup_error", reason=f"{rec['exe']} reads none of {DATA_DIR_ENV}: vi-bench can't keep it off the user's saves"))
    k = fam.data_dir_env
    v = rec["env"].get(k) or next((val for key, val in rec["env"].items() if key.upper() == k), None)
    if v:
        return k, Path(v)
    raise SystemExit(finish(1, status="setup_error", reason=f"the launch record doesn't set {k}: this runner's data folder is unknown"))


# A Lab run plays the build as anyone gets it: of the recorded launch's runner variables only
# those the family's module keeps (folders, paths, language, owned add-ons, key bindings) stay. The recorded
# build's own tuning is left out; the Lab settings and the variant's env go on top. --own-settings keeps it all.
def build_defaults(env: dict, fam: modules.Family | None) -> dict:
    out = {}
    for k, v in env.items():
        f = modules.family_of_var(k, fam)
        if not f or k.upper().endswith(f.keep):
            out[k] = v
    return out


def with_env(env: dict, *more: dict) -> dict:
    """`env` with the others on top. Windows ignores case in variable names, a dict doesn't: a name that is there
    in another spelling is replaced, never added a second time (the game could read either of the two)."""
    out = dict(env)
    for d in more:
        for k, v in d.items():
            out.update({o: v for o in [o for o in out if o.upper() == k.upper()] or [k]})
    return out


def data_env(env: dict, key: str, data: Path) -> dict:
    """The run's data copy for every data variable vi-bench knows, not only the family's own: should the family be
    wrong, the variable the game does read still leads to the copy."""
    return {k: str(data) for k in {key, *DATA_DIR_ENV, *(k for k in env if k.upper() in DATA_DIR_ENV)}}


def game_env(env: dict, key: str, data: Path, *more: dict) -> dict:
    """The environment the game is started with: `env`, `more` on top, and the data copy last, so nothing a
    variant sets moves a run onto the user's saves."""
    out = with_env(env, *more)
    return with_env(out, data_env(out, key, data))


class SaveGuard:
    """Watches the user's own saves (reading only file dates and sizes) while a game runs, and ends the game when
    they change: then the build didn't use the copy, or another program wrote there."""

    def __init__(self, folders: list[Path]):
        self.folders = list(dict.fromkeys(f for f in folders if f))
        self.before = self.look()
        self.touched: str | None = None

    @staticmethod
    def files(folder: Path) -> dict[str, tuple[int, int]]:
        out = {}
        for item in WATCHED:
            p = folder / item
            for f in [p] if p.is_file() else p.rglob("*") if p.is_dir() else []:
                try:
                    st_ = f.stat()
                    if f.is_file():
                        out[str(f)] = (st_.st_mtime_ns, st_.st_size)
                except OSError:
                    continue
        return out

    def look(self) -> dict[str, tuple[int, int]]:
        out = {}
        for folder in self.folders:
            for wait in (0.1, 0.3, 0.6, None):
                try:
                    out.update(self.files(folder))
                    break
                except OSError:   # a folder went away while it was listed: look again
                    if wait is None:
                        out[str(folder)] = (-1, -1)   # can't be read: a change, unless it never could be
                    else:
                        time.sleep(wait)
        return out

    def check(self) -> str | None:
        now = self.look()
        if not self.touched and now != self.before:
            self.touched = next(f for f in {**self.before, **now} if self.before.get(f) != now.get(f))
        return self.touched

    def watch(self, proc: subprocess.Popen, grace: float, every_s: float = 5.0) -> None:
        def loop() -> None:
            while not game_over(proc):
                if self.check():
                    stop_game(proc, grace)
                    return
                time.sleep(every_s)

        threading.Thread(target=loop, daemon=True).start()


def real_saves(recorded: Path | None, runner: Path | None = None) -> list[Path]:
    """The user's own save folders a run must never change: the recorded launch's, and every place a runner keeps
    saves on this PC, the build's own folder included."""
    return [*([recorded / TITLE_ID] if recorded else []),
            *(p / TITLE_ID for p in launch.saves_folders(TITLE_ID, runner))]   # where a build that ignores its variable would write


PATH_MAX = 259


def long_paths() -> bool:
    """Whether this Windows lets programs go over PATH_MAX. Off unless somebody turned it on."""
    with contextlib.suppress(OSError), winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"SYSTEM\CurrentControlSet\Control\FileSystem") as k:
        return winreg.QueryValueEx(k, "LongPathsEnabled")[0] == 1
    return False


def too_deep(run_id: str) -> str | None:
    """Why the copy of the save wouldn't fit where vi-bench is: its own path alone is over 100 characters."""
    inner = max((len(str(f.relative_to(SAVE))) for f in SAVE.rglob("*")), default=0)
    over = len(str(STATE / "run-data" / run_id)) + 1 + inner - PATH_MAX
    return None if over <= 0 or long_paths() else (f"vi-bench is in too deep a folder for its save: Windows stops at {PATH_MAX + 1} characters. "
                                                   f"Move it to a path at least {over} characters shorter, such as C:\\vi-bench")


def fresh_data_dir(run_id: str, settings_from: Path | None = None) -> Path:
    """A data folder for one run, with vi-bench's save in it. `settings_from`: the user's data folder (only read) whose
    game settings come along, never its saves."""
    dst = STATE / "run-data" / run_id
    note = dst.with_name(run_id + ".temporary")
    note.parent.mkdir(parents=True, exist_ok=True)
    note.touch()   # says that the copy may go: see clear_run_data
    try:
        shutil.copytree(SAVE / TITLE_ID, dst / TITLE_ID)
        for item in OWN_SETTINGS if settings_from else ():
            s = settings_from / TITLE_ID / item
            if s.is_dir():
                shutil.copytree(s, dst / TITLE_ID / item)
            elif s.is_file():
                shutil.copy2(s, dst / TITLE_ID / item)
    except BaseException:   # a full disk: don't leave half a copy on it
        shutil.rmtree(dst, ignore_errors=True)
        raise
    return dst


def drop_run_data(run_id: str) -> None:
    shutil.rmtree(STATE / "run-data" / run_id, ignore_errors=True)
    if not (STATE / "run-data" / run_id).exists():
        (STATE / "run-data" / f"{run_id}.temporary").unlink(missing_ok=True)


def clear_run_data() -> None:
    """Removes the copies of runs whose engine was killed before it could. Only with the benchmark lock held. Copies
    without a note stay: they were kept on purpose (--keep-data), or are from before there were notes."""
    for note in (STATE / "run-data").glob("*.temporary"):
        if not note.name.startswith("explore-"):   # that game may still be open
            drop_run_data(note.name.removesuffix(".temporary"))


# ---------------------------------------------------------------------------------------------
# game process

user32 = ctypes.windll.user32
EnumWindowsProc = ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)


def close_windows(pid: int) -> int:
    hwnds = []

    def cb(hwnd, _):
        p = wt.DWORD()
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            hwnds.append(hwnd)
        return True

    user32.EnumWindows(EnumWindowsProc(cb), 0)
    for h in hwnds:
        user32.PostMessageW(h, 0x0010, 0, 0)  # WM_CLOSE
    return len(hwnds)


# Everything is measured by the time the game is closed, and it plays on a throwaway data copy, so there is nothing
# to wait for: some builds never act on the close request and are ended after their family's close_s.
def stop_game(proc: subprocess.Popen, grace: float = 10) -> str:
    """Closes the game and says how. Can be called again, also from another thread, while a first call still waits."""
    children = game_children(proc)

    def gone(until: float) -> bool:
        """Whether the runner and the game it plays in a child process have both ended by then."""
        try:
            proc.wait(max(0, until - time.monotonic()))
        except subprocess.TimeoutExpired:
            return False
        return all(c.gone(max(0, until - time.monotonic())) for c in children)

    sound = _muted.pop(proc.pid, None)
    back = sound is None or sound.stop()   # before the game closes: Windows would keep the mute for the next start
    if not back:
        say(f"the game may still be muted in the Windows volume mixer{f' ({sound.error})' if sound.error else ''}: "
            "the next run sets it back, or do it there")
    if gone(0):
        return "already exited"
    n = close_windows(game_pid(proc))
    if gone(time.monotonic() + grace):
        return f"closed ({n} window(s))"
    for c in children:
        c.kill()   # first: ending only the runner would leave the game itself open
    proc.kill()
    return "killed after the close request timed out" if gone(time.monotonic() + 10) else "not confirmed: it was still closing 10 s after it was killed"


_job = None
_muted: dict[int, audio.Mute] = {}   # running games whose sound vi-bench looks after


class Child:
    """The process a runner plays the game in, when that isn't the runner itself. The open handle keeps Windows
    from giving its id to another program."""

    def __init__(self, pid: int):
        self.pid = pid
        self._h = subprocess.Handle(_winapi.OpenProcess(0x00101001, False, pid))   # SYNCHRONIZE, QUERY_LIMITED, TERMINATE

    def gone(self, wait_s: float = 0) -> bool:
        return _winapi.WaitForSingleObject(int(self._h), int(wait_s * 1000)) == _winapi.WAIT_OBJECT_0

    def exit_code(self) -> int | None:
        return _winapi.GetExitCodeProcess(int(self._h)) if self.gone() else None

    def kill(self) -> None:
        with contextlib.suppress(OSError):   # it ended in between
            _winapi.TerminateProcess(int(self._h), 1)


_child: dict[int, Child] = {}   # by the started process' id
_left: dict[int, list[Child]] = {}   # what a runner left running when it ended, by its id
_plays_itself: set[int] = set()   # runners the game runs in, as the agent said


def game_children(proc: subprocess.Popen) -> list[Child]:
    """The game's process when it isn't the runner. A runner may only start the game and end well before the agent
    could say where it is: then it is what that runner left running."""
    if c := _child.get(proc.pid):
        return [c]
    if proc.pid in _plays_itself or proc.poll() != 0:   # an exit code: it failed, and what is left is a crash reporter
        return []
    if proc.pid not in _left:   # the open handle keeps the runner's id from being used again
        _left[proc.pid] = found = []
        for pid in procmem.process_tree(proc.pid):
            with contextlib.suppress(OSError):   # already gone
                found.append(Child(pid))
    return _left[proc.pid]


def game_over(proc: subprocess.Popen) -> bool:
    return proc.poll() is not None and all(c.gone() for c in game_children(proc))


def game_exit_code(proc: subprocess.Popen) -> int | None:
    """The game's own exit code; None while it runs."""
    c = _child.get(proc.pid)
    return c.exit_code() if c else proc.poll()


def game_pid(proc: subprocess.Popen) -> int:
    return c.pid if (c := _child.get(proc.pid)) else proc.pid


def follow_game(a, proc: subprocess.Popen, pid: int | None) -> None:
    """The agent says which process it is in. Some runners only prepare the game and then play it in a child
    process: that one has the window, the frames, the memory and the sound."""
    if pid == proc.pid:
        _plays_itself.add(pid)
    if not pid or pid == game_pid(proc):
        return
    try:
        child = Child(pid)
    except OSError:   # already gone
        return
    if child.gone():
        return
    _child[proc.pid] = child
    say(f"the game runs in process {pid}, a child of the runner")
    if old := _muted.pop(proc.pid, None):
        old.stop()
    exe = procmem.process_names().get(pid) or ""
    _muted[proc.pid] = audio.Mute(pid, exe, getattr(a, "mute", False), STATE / "muted.json")


def die_with_us(proc: subprocess.Popen) -> bool:
    """Ties the game to this process: if the engine is killed or crashes, Windows ends the game too (a job object
    with KILL_ON_JOB_CLOSE, whose only handle is ours)."""
    global _job
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.CreateJobObjectW.restype = wt.HANDLE
    k32.CreateJobObjectW.argtypes = (ctypes.c_void_p, wt.LPCWSTR)
    k32.SetInformationJobObject.argtypes = (wt.HANDLE, ctypes.c_int, ctypes.c_void_p, wt.DWORD)
    k32.AssignProcessToJobObject.argtypes = (wt.HANDLE, wt.HANDLE)
    k32.CloseHandle.argtypes = (wt.HANDLE,)

    class Basic(ctypes.Structure):
        _fields_ = [("PerProcessUserTimeLimit", ctypes.c_int64), ("PerJobUserTimeLimit", ctypes.c_int64),
                    ("LimitFlags", wt.DWORD), ("MinimumWorkingSetSize", ctypes.c_size_t),
                    ("MaximumWorkingSetSize", ctypes.c_size_t), ("ActiveProcessLimit", wt.DWORD),
                    ("Affinity", ctypes.c_size_t), ("PriorityClass", wt.DWORD), ("SchedulingClass", wt.DWORD)]

    class Extended(ctypes.Structure):
        _fields_ = [("Basic", Basic), ("IoInfo", ctypes.c_uint64 * 6), ("ProcessMemoryLimit", ctypes.c_size_t),
                    ("JobMemoryLimit", ctypes.c_size_t), ("PeakProcessMemoryUsed", ctypes.c_size_t),
                    ("PeakJobMemoryUsed", ctypes.c_size_t)]

    if _job is None:
        job = k32.CreateJobObjectW(None, None)
        if not job:
            return False
        info = Extended()
        info.Basic.LimitFlags = 0x2000   # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        if not k32.SetInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info)):
            k32.CloseHandle(job)
            return False
        _job = job
    return bool(k32.AssignProcessToJobObject(_job, int(proc._handle)))


def start_tied(command, **how) -> tuple[subprocess.Popen, bool]:
    """Starts a program and ties it to this process before it does anything, so that whatever it starts is tied too.
    Says also whether that worked."""
    proc = subprocess.Popen(command, creationflags=0x4, **how)   # CREATE_SUSPENDED
    try:
        tied = die_with_us(proc)
        code = ctypes.WinDLL("ntdll").NtResumeProcess(wt.HANDLE(int(proc._handle)))
        if code:
            raise OSError(f"Windows didn't let the program go on ({code & 0xffffffff:#x})")
    except BaseException:
        proc.kill()
        proc.wait()
        raise
    return proc, tied


def watch_listener(proc: subprocess.Popen, grace: float, every_s: float = 2.0) -> threading.Thread:
    """Closes the game when the launcher goes away or somebody asks for a stop. Long waits print nothing, so it sends an
    event of its own; the run then ends the way it does when the game is closed."""
    def loop() -> None:
        while not game_over(proc):
            emit("alive")
            if stopping():
                stop_game(proc, grace)
                return
            STOP.wait(every_s)

    th = threading.Thread(target=loop, daemon=True)
    th.start()
    return th


def read_agent(session: Path) -> dict:
    try:
        return json.loads(capture_m0.read_shared(session / "agent.json"))   # must not block the agent's next write
    except (OSError, json.JSONDecodeError):
        return {}


def one_run(a, rec: dict, variant: dict, run_id: str, session: Path, label: str = "") -> dict:
    """Launch, wait for the world, measure, close. Returns the run's status dict."""
    session.mkdir(parents=True)
    data_key, recorded = recorded_data_dir(rec)
    data = fresh_data_dir(run_id, builds.played_data(Path(rec["exe"]).parent, rec) if getattr(a, "own_settings", False) else None)
    try:
        return play(a, rec, variant, run_id, session, label, data_key, recorded, data)
    finally:
        if a.keep_data:
            data.with_name(run_id + ".temporary").unlink(missing_ok=True)
        else:
            drop_run_data(run_id)


def play(a, rec: dict, variant: dict, run_id: str, session: Path, label: str, data_key: str, recorded: Path, data: Path) -> dict:
    guard = SaveGuard(real_saves(recorded, Path(rec["exe"]).parent))
    drop = {k.upper() for k in (*DEFAULT_UNSET, *a.unset)}
    env = {k: v for k, v in rec["env"].items() if k.upper() not in drop}
    if not getattr(a, "own_settings", False):
        env = build_defaults(env, family(rec))
    env = game_env(env, data_key, data,
                   {"VIBENCH_SESSION": str(session), "VIBENCH_LABEL": label or f"vi-bench · {variant['name']}",
                    "VIBENCH_SETTLE_S": str(int(a.settle)), "NO_COLOR": "1",
                    **(f.agent_env() if (f := family(rec)) else {})}, variant["env"])
    _write_json(session / "launch.json", {"command_line": rec["command_line"], "cwd": rec["cwd"], "variant": variant, "data_dir": str(data)})
    log = (session / "game.log").open("wb")
    say(f"{run_id}: starting {Path(rec['exe']).name} ({variant['name']})")
    emit("stage", run_id=run_id, stage="starting", note=f"starting {Path(rec['exe']).name}")
    t_launch = time.monotonic()
    command, executable = rec["command_line"], launch.exe_to_start(rec)
    if ngfx := os.environ.get("VIBENCH_NGFX"):
        # Opt-in: start the game through NVIDIA Nsight Graphics' command line (VIBENCH_NGFX = ngfx.exe), which
        # injects its GPU Trace and records frames by its own options (VIBENCH_NGFX_ARGS, e.g. "--start-after-ms
        # 100000 --limit-to-frames 3 --auto-export"). The process vi-bench watches is ngfx's; it lives while the game does.
        m = re.match(r'\s*"([^"]+)"\s*(.*)$', command) or re.match(r"\s*(\S+)\s*(.*)$", command)
        passed = "; ".join(f"{k}={v}" for k, v in env.items()
                           if k.upper().startswith(("VIBENCH_", "VISE_")) or modules.family_of_var(k) or k == data_key)
        # (no --platform: Qt reads it as its own -platform and finds no plugin of that name)
        (session / "ngfx").mkdir(parents=True, exist_ok=True)   # ngfx refuses an output folder that is not there
        executable = None
        command = subprocess.list2cmdline([ngfx, "--activity", "GPU Trace Profiler",
                                           "--exe", m.group(1), "--dir", rec["cwd"], "--args", m.group(2),
                                           "--env", passed + ";", "--output-dir", str(session / "ngfx"),
                                           *os.environ.get("VIBENCH_NGFX_ARGS", "").split()])
        say(f"{run_id}: through Nsight Graphics: {command[:300]}")
    try:
        proc, tied = start_tied(command, executable=executable, cwd=rec["cwd"], env=env, stdin=subprocess.DEVNULL,
                                stdout=log, stderr=subprocess.STDOUT)
    except OSError:
        log.close()
        raise
    fam = family(rec)
    grace = fam.close_s if fam else 10
    result = {"run_id": run_id, "variant": variant["name"], "runner": str(Path(rec["exe"]).parent), "session": str(session),
              "muted": getattr(a, "mute", False)}
    try:
        if not tied:
            say(f"{run_id}: the game isn't tied to vi-bench: if vi-bench is killed, close the game by hand")
        _muted[proc.pid] = audio.Mute(proc.pid, rec["exe"], getattr(a, "mute", False), STATE / "muted.json")
        guard.watch(proc, grace)
        watch_listener(proc, grace)
        ret = drive(a, rec, variant, run_id, session, proc, result)
    except Exception as e:  # noqa: BLE001 (the saves are checked below whatever went wrong)
        ret = {**result, "status": "error", "reason": f"{type(e).__name__}: {e}"}
    finally:
        emit("stage", run_id=run_id, stage="closing", note="closing the game")
        try:
            closed = stop_game(proc, grace)
        except (OSError, subprocess.SubprocessError) as e:
            closed = f"not confirmed: {e}"
        for known in (_child, _left):
            known.pop(proc.pid, None)
        _plays_itself.discard(proc.pid)
        result["game_s"] = round(time.monotonic() - t_launch, 1)
        log.close()
        reset_token(Path(rec["exe"]).parent)
        # the runner folder's log is rewritten at every start: keep this run's copy (scene checks, errors)
        try:
            kept = builds.host_log(Path(rec["exe"]).parent)
            shutil.copy2(kept, session / kept.name)
        except OSError:
            pass
        if guard.check():   # here, so that Ctrl+C doesn't skip it either
            say(f"{run_id}: YOUR OWN SAVES CHANGED during the run: {guard.touched}")
    if guard.touched:
        ret["status"], ret["reason"] = "saves_touched", (
            f"your own saves changed during the run ({guard.touched}): this build may not use vi-bench's copy, or "
            "another program (a save sync, another game) wrote there. No more runs are started")
    ret["close"] = closed
    ret["game_s"] = result["game_s"]
    try:
        _write_json(session / "run.json", ret)
    except OSError as e:   # everything in it is in the summary too: no reason to lose the run
        say(f"{run_id}: run.json couldn't be written: {e}")
    return ret


def wait_compiled(limit_s: float, pattern: re.Pattern | None, run_id: str, log: Path, proc: subprocess.Popen) -> float | None:
    """Seconds waited until the runner's log reports no pipeline being made (twice in a row); None if the game
    exited. Without a pattern (the family's log doesn't say) nothing is waited for: the scene script's own
    steady-frames check covers every runner."""
    if not pattern:
        return 0.0
    t0 = time.monotonic()
    calm, last_said, seen = 0, -1, False
    pos = 0
    while time.monotonic() - t0 < limit_s:
        if game_over(proc):
            return None
        try:
            with log.open("rb") as f:
                f.seek(pos)
                chunk = f.read()
                pos += len(chunk)
        except OSError:
            chunk = b""
        for m in pattern.finditer(ANSI.sub("", chunk.decode("utf-8", "replace"))):
            seen = True
            dropped, making = int(m["dropped"]), int(m["making"])
            if dropped == 0 and making == 0:
                calm += 1
            else:
                calm = 0
        if seen and calm == 0 and making != last_said:   # the last word only: the first look reads the whole start
            say(f"{run_id}: pipelines still compiling: {making} being made, {dropped} draws dropped per frame")
            last_said = making
        if calm >= 2:
            break
        if not seen and time.monotonic() - t0 > 15:
            return 0.0  # this runner does not report its compiling
        time.sleep(1)
    else:
        say(f"{run_id}: pipelines still compiling after {limit_s:.0f} s; going on")
    w = round(time.monotonic() - t0, 1)
    if last_said >= 0:
        say(f"{run_id}: pipelines done after {w} s more")
    return w


def capture_result(cap: subprocess.Popen, limit_s: float) -> dict:
    """The capture's last line. Its own time-outs end it; one that hangs all the same is ended after limit_s, with
    everything it started (PresentMon)."""
    late = threading.Event()

    def end() -> None:
        late.set()
        for pid in procmem.process_tree(cap.pid):
            with contextlib.suppress(OSError):   # already gone
                Child(pid).kill()

    timer = threading.Timer(limit_s, end)
    timer.start()
    try:
        out = cap.stdout.read()
        cap.wait()
    finally:
        timer.cancel()
    if late.is_set():
        return {"status": "capture_failed", "exit_code": cap.returncode, "reason": f"the capture hung and was ended after {limit_s:.0f} s"}
    try:
        return json.loads(out.strip().splitlines()[-1])
    except (IndexError, json.JSONDecodeError):
        return {"status": "capture_failed", "exit_code": cap.returncode}


# Ends of a run before its scenes that another try may not have.
RETRIED = ("game_exited", "game_hung", "world_timeout", "agent_gave_up")


class StartWatch:
    """Tells a game that hangs on its way into the world from one that is only slow. Slow starts (hours of shaders
    even) write to their log every few seconds or keep the processor busy; a hung game does neither."""
    CRASHED_S, IDLE_S, FROZEN_S = 45, 120, 600
    IDLE_CORES = 0.05
    CRASH = re.compile(rb"unhandled exception[^\r\n]*", re.I)

    def __init__(self, log: Path, now=time.monotonic):
        self.log, self.now = log, now
        self.seen, self.since, self.cpu0 = None, now(), None

    def hung(self, pid: int, ticks) -> str | None:
        """Why the game counts as hung, or None. Ask about once a second. `pid`: the runner, whose child processes
        count too; `ticks`: the frames the agent counted."""
        pids = procmem.process_tree(pid)
        try:
            size = self.log.stat().st_size
        except OSError:
            size = 0
        if (pids, size, ticks) != self.seen:   # it did something
            self.seen, self.since, self.cpu0 = (pids, size, ticks), self.now(), self.cpu(pids)
            return None
        quiet = self.now() - self.since
        if quiet < self.CRASHED_S:
            return None
        cpu = self.cpu(pids)
        if cpu is not None and self.cpu0 is not None and (cpu - self.cpu0) / quiet < self.IDLE_CORES:
            if crash := self.crash():
                return f"the game hung after a crash ({crash}): nothing happened for {quiet:.0f} s"
            if quiet >= self.IDLE_S:
                return f"the game hung on its way into the world: no log line, no frame and no work for {quiet:.0f} s"
        if quiet >= self.FROZEN_S and any(map(procmem.window_hung, pids)):
            return f"the game hung on its way into the world: its window didn't respond and its log stood still for {quiet:.0f} s"
        return None

    @staticmethod
    def cpu(pids: list[int]) -> float | None:
        """None when one of them can't be read: then nothing is concluded from it."""
        used = [procmem.cpu_seconds(p) for p in pids]
        return None if None in used else sum(used)

    def crash(self) -> str | None:
        try:
            with self.log.open("rb") as f:
                f.seek(max(0, f.seek(0, os.SEEK_END) - 65536))
                found = self.CRASH.findall(f.read())
        except OSError:
            return None
        return ANSI.sub("", found[-1].decode("utf-8", "replace")).strip()[:120] if found else None


def last_error(log: Path) -> str:
    """What the runner itself said last before it ended, as ": ..." for a reason, else empty."""
    try:
        with log.open("rb") as f:
            f.seek(max(0, f.seek(0, os.SEEK_END) - 16384))
            lines = ANSI.sub("", f.read().decode("utf-8", "replace")).splitlines()[-12:]
    except OSError:
        return ""
    said = [m[1].strip() for x in lines if (m := re.match(r"(?:\S+Z\s+ERROR\s+|(?:fatal )?error:\s*)(.+)", x.strip(), re.I))]
    return f": {said[-1][:300]}" if said else ""


def drive(a, rec: dict, variant: dict, run_id: str, session: Path, proc: subprocess.Popen, result: dict) -> dict:
    t0, last_state = time.monotonic(), None
    world_s = max(a.world_timeout, variant.get("timeouts", {}).get("world_s", 0))
    watch = StartWatch(session / "game.log")
    while True:
        ag = read_agent(session)
        follow_game(a, proc, ag.get("pid"))
        if ag.get("state") != last_state:
            last_state = ag.get("state")
            say(f"{run_id}: agent {last_state} ({ag.get('note', '')})")
            emit("stage", run_id=run_id, stage="menus", note=ag.get("note") or last_state)
        if ag.get("state") == "world_ready":
            break
        if ag.get("state") == "gave_up":
            return {**result, "status": "agent_gave_up", "reason": ag.get("note")}
        if game_over(proc):
            return {**result, "status": "game_exited", "reason": f"exit code {game_exit_code(proc)} before the world was ready" + last_error(session / "game.log"),
                    "agent": ag}
        if why := watch.hung(proc.pid, ag.get("ticks")):
            return {**result, "status": "game_hung", "reason": why, "agent": ag}
        if time.monotonic() - t0 > world_s:
            return {**result, "status": "world_timeout", "reason": f"not in the world after {world_s:.0f} s", "agent": ag}
        time.sleep(1)
    result["to_world_s"] = round(time.monotonic() - t0, 1)
    say(f"{run_id}: in the world after {result['to_world_s']} s; settling {a.settle:.0f} s")
    emit("stage", run_id=run_id, stage="world", note=f"in the world after {result['to_world_s']:.0f} s")
    time.sleep(a.settle)
    if game_over(proc):
        return {**result, "status": "game_exited", "reason": "exited while settling"}
    emit("stage", run_id=run_id, stage="compiling", note="waiting for shaders to finish compiling")
    fam = family(rec)
    waited = wait_compiled(max(a.compile_timeout, variant.get("timeouts", {}).get("compile_s", 0)),
                           fam.log.get("compiling") if fam else None, run_id, session / "game.log", proc)
    if waited is None:
        return {**result, "status": "game_exited", "reason": "exited while pipelines were compiling"}
    result["compile_wait_s"] = waited

    storage = Path(rec["exe"]).parent / "scripts" / ".data" / "vibench_m0.json"
    emit("stage", run_id=run_id, stage="measuring", note="playing the scenes")
    pid = game_pid(proc)
    name = Path(rec["exe"]).name if pid == proc.pid else procmem.process_names().get(pid) or Path(rec["exe"]).name
    cmd = [sys.executable, str(HERE / "capture_m0.py"), "--presentmon", a.presentmon,
           "--process", name, "--storage", str(storage), "--label",
           "capture", "--out", str(session), "--start", "--set", a.set, "--pid", str(pid)]
    if getattr(a, "scenes", None):
        cmd += ["--scenes", a.scenes]
    cmd += ["--game-frames", str(session / "frames.txt"), *(["--in-game"] if getattr(a, "in_game_frames", False) else [])]
    begin_s, limit_s = 120, 1500 if a.set == "long" else 900
    cmd += ["--begin-timeout", str(begin_s), "--timeout", str(limit_s)]
    if SHOT_EXE:
        cmd += ["--shot-exe", str(SHOT_EXE)]
    cap, _ = start_tied(cmd, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, encoding="utf-8",
                        errors="replace")
    err_lines: list[str] = []

    def pump() -> None:
        # capture's progress, live: its "@ev" lines become events, the rest goes to capture.err
        for line in cap.stderr:
            err_lines.append(line)
            if line.startswith("@ev "):
                try:
                    e = json.loads(line[4:])
                    emit(e.pop("ev", "marker"), run_id=run_id, **e)
                except json.JSONDecodeError:
                    pass

    th = threading.Thread(target=pump, daemon=True)
    th.start()
    cres = capture_result(cap, limit_s + 180)
    th.join(5)
    (session / "capture.err").write_text("".join(err_lines), encoding="utf-8")
    if cres.get("status") == "process_exited":
        # exit code 0, or only the window gone (None): closed by someone. Anything else counts as a crash
        # (make_report). Not retried: a player who closes the game doesn't want it started again.
        rc = game_exit_code(proc)
        return {**result, "status": "process_exited", "game_exit_code": rc, "capture": cres,
                "reason": f"the game crashed while the scenes were playing (exit code {rc})" if rc else cres.get("reason")}
    return {**result, "status": cres.get("status"), "reason": cres.get("reason") or None, "capture": cres}


# ---------------------------------------------------------------------------------------------
# comparison

def t_p(t: float, df: float) -> float:
    """Two-sided p of Student's t, for any df >= 1 (Welch's is rarely whole): the regularised incomplete beta
    function I_x(df/2, 1/2) at x = df / (df + t^2), by its continued fraction."""
    def part(x: float, a: float, b: float) -> float:
        tiny = 1e-300
        c, d = 1.0, 1 - (a + b) * x / (a + 1)
        d = 1 / (d if abs(d) > tiny else tiny)
        h = d
        for m in range(1, 1000):
            for num in (m * (b - m) * x / ((a + 2 * m - 1) * (a + 2 * m)),
                        -(a + m) * (a + b + m) * x / ((a + 2 * m) * (a + 2 * m + 1))):
                d, c = 1 + num * d, 1 + num / c
                d = 1 / (d if abs(d) > tiny else tiny)
                c = c if abs(c) > tiny else tiny
                h *= d * c
            if abs(d * c - 1) < 1e-12:
                break
        return h

    if t == 0:
        return 1.0
    a, b, x = df / 2, 0.5, df / (df + t * t)
    y = t * t / (df + t * t)   # 1 - x, without losing it when t is tiny
    front = math.exp(math.lgamma(a + b) - math.lgamma(a) - math.lgamma(b) + a * math.log(x) + b * math.log(y))
    return front * part(x, a, b) / a if x < (a + 1) / (a + b + 2) else 1 - front * part(y, b, a) / b


def t95(df: float) -> float:
    """The t whose two-sided p is 0.05."""
    lo, hi = 1.9, 13.0
    for _ in range(50):
        mid = (lo + hi) / 2
        lo, hi = (mid, hi) if t_p(mid, df) > 0.05 else (lo, mid)
    return hi


FALSE_RATE = 0.05


def judge(rows: list[dict]) -> None:
    """Turns the p values of one comparison into verdicts. Dozens of metrics and phases are tested at once, so a
    plain 95 % test would call something a difference in most comparisons of a build with itself. Benjamini-Hochberg:
    of the differences reported, about 5 % are false."""
    ps = sorted(r["p"] for r in rows if r.get("p") is not None)
    limit = max((p for i, p in enumerate(ps, 1) if p <= FALSE_RATE * i / len(ps)), default=-1.0)
    for r in rows:
        if "p" in r:
            lower_better = r.pop("lower_better")
            real = r["p"] is not None and r["p"] <= limit
            r["verdict"] = ("better" if (r["diff"] < 0) == lower_better else "worse") if real else "no_clear_difference"


# Some runners print the draws per frame every ~5 s, for that stretch (the module's "draws" log pattern).
# Runners without it just have no "draws" metric.
DRAWS_RES = list({f.log["draws"].pattern: f.log["draws"] for f in modules.FAMILIES.values() if "draws" in f.log}.values())
DRAWS_STRETCH_S = 5.0
# Runners colour their log unless NO_COLOR is set (one_run sets it); a build that ignores it must not blind the patterns.
ANSI = re.compile(r"\x1b\[[0-9;]*m")


# larp-based builds say when a frame had to wait for a shader ("waits"). Waits of 20 ms pass unseen; from this on
# they are a stutter the build doesn't have once its shaders are there.
WAITS_RES = list({f.log["waits"].pattern: f.log["waits"] for f in modules.FAMILIES.values() if "waits" in f.log}.values())
WAIT_MS = 50


def log_time(m: re.Match) -> float:
    return datetime.fromisoformat(m["time"][:26]).replace(tzinfo=timezone.utc).timestamp()


def shader_waits(run_dir: Path) -> dict[str, dict]:
    """How often the frames of each phase stood still for a shader, from the build's own log: {phase: {count, longest_ms}}."""
    try:
        meta = json.loads((run_dir / "meta.json").read_text(encoding="utf-8"))
        text = ANSI.sub("", (run_dir.parent / "game.log").read_text(encoding="utf-8", errors="replace"))
        start, q0, freq = datetime.fromisoformat(meta["started_utc"]).timestamp(), meta["qpc_at_start"], meta["qpc_freq"]
        phases = [(n, start + (t0 - q0) / freq, start + (t1 - q0) / freq) for n, t0, t1 in analyze_m0.load_phases(run_dir)]
    except (OSError, ValueError, KeyError):
        return {}
    out: dict[str, dict] = {}
    for line in text.splitlines():
        m = next((m for rx in WAITS_RES if (m := rx.match(line))), None)
        if not m or (ms := int(m["ms"])) < WAIT_MS:
            continue
        t = log_time(m)   # written when the wait is over
        for name in (n for n, a, b in phases if a <= t <= b):
            w = out.setdefault(analyze_m0.kind_of(name), {"count": 0, "longest_ms": 0})
            w["count"], w["longest_ms"] = w["count"] + 1, max(w["longest_ms"], ms)
    return out


def waits_text(runs: list[dict]) -> str | None:
    """The runs' waits for shaders in words, None without any."""
    hit = [(ph.split(".", 1)[0], w) for r in runs for ph, w in (r.get("shader_waits") or {}).items()
           if not is_invalid(ph, r.get("invalid_scenes") or [])]
    if not hit:
        return None
    n = sum(w["count"] for _, w in hit)
    where = ", ".join(sorted({SCENE_WORDS.get(s, s) for s, _ in hit}))
    return (f"frames waited for shaders {n} time{'s' if n > 1 else ''} while measuring, up to {max(w['longest_ms'] for _, w in hit)} ms ({where}): "
            "run it again, the 1% low and the stutters should get better")


def runner_draws(log: Path) -> list[tuple[float, float]]:
    """(UTC epoch seconds, draws per frame) from the runner's periodic frame-rate line."""
    out = []
    if not log.is_file():
        return out
    with log.open(encoding="utf-8", errors="replace") as f:
        for line in f:
            line = ANSI.sub("", line)
            m = next((m for rx in DRAWS_RES if (m := rx.match(line))), None)
            if m:
                out.append((log_time(m), float(m["draws"])))
    return out




def run_means(run_dir: Path, trim: float, few: list[str] | None = None) -> dict[str, dict[str, float]]:
    """Per phase kind, the mean over that kind's phases in one run (runs are the independent unit). `few` gets the
    phases that are left out because they have hardly any frames."""
    meta = json.loads((run_dir / "meta.json").read_text(encoding="utf-8"))
    frames, _ = analyze_m0.load_frames(run_dir)
    freq = meta["qpc_freq"]
    tr = int(trim * freq)
    draws = runner_draws(run_dir.parent / "game.log") if "qpc_at_start" in meta else []
    t_start = datetime.fromisoformat(meta["started_utc"]).timestamp()
    acc: dict[str, dict[str, list[float]]] = {}
    windows = [(n, t0 + tr, t1 - tr, t0, t1) for n, t0, t1 in analyze_m0.load_phases(run_dir)]
    for name, w0, w1, t0, t1 in windows:
        sel = [f for f in frames if w0 <= f[0] <= w1]
        if len(sel) < 10:
            if few is not None:
                few.append(name)
            continue
        s = analyze_m0.stats(sel)
        k = acc.setdefault(analyze_m0.kind_of(name), {})
        for m in ("fps_avg", "ft_mean", "gpu_mean", "cpu_mean", "fps_low1", "ft_p99", "hitches"):
            if finite(s[m]):   # PresentMon has no GPU time for some cards
                k.setdefault(m, []).append(s[m])
        for m, x in stutter_counts([f[1] for f in sel]).items():
            k.setdefault(m, []).append(x)
        if draws:
            # only lines whose whole ~5 s stretch lies inside the phase
            u0 = t_start + (t0 - meta["qpc_at_start"]) / freq
            u1 = t_start + (t1 - meta["qpc_at_start"]) / freq
            inside = [d for t, d in draws if u0 + DRAWS_STRETCH_S <= t <= u1]
            if inside:
                k.setdefault("draws", []).append(st.fmean(inside))
    # counts add up over a kind's phases, the longest frame is the longest of them all
    how = {"stutters": sum, "big_hitches": sum, "seconds": sum, "longest_ms": max}
    return {k: {m: how.get(m, st.fmean)(v) for m, v in d.items()} for k, d in acc.items()}


STANDSTILLS = 10   # of 0.1 s and more, in a run: good ones have up to 4, a build that compiled while it played had 79


def standstills(means: dict[str, dict[str, float]]) -> dict | None:
    """The run's frames over 0.1 s, when there are too many for its numbers to mean much."""
    n = round(sum(m.get("big_hitches", 0) for m in means.values()))
    return {"count": n, "longest_ms": round(max(m.get("longest_ms", 0) for m in means.values()))} if n >= STANDSTILLS else None


def standstill_text(still: dict) -> str:
    return (f"the game stood still {still['count']} times (up to {still['longest_ms'] / 1000:.1f} s), most likely to compile "
            "shaders: run it again, and don't use these numbers")


# A frame cap holds frames at one length while the GPU has time to spare. Without a cap frames are only that even when
# the GPU is what they wait for: of 1296 phases of real, uncapped runs none is over both limits.
CAP_EVEN, CAP_GPU = 0.7, 0.9


def frame_cap(ft: list[float], gpu: list[float]) -> float | None:
    """The fps a phase was held at, if it looks capped. None as well when the card's GPU time isn't known."""
    if len(ft) < 100 or len(gpu) < len(ft) // 2:
        return None
    med = st.median(ft)
    even = sum(abs(x - med) <= 0.03 * med for x in ft) / len(ft)
    return round(1000 / med, 1) if even >= CAP_EVEN and st.fmean(gpu) <= CAP_GPU * st.fmean(ft) else None


def capped_scenes(run_dir: Path, trim: float) -> dict[str, float]:
    """The phases of a run that look held by a frame cap, with the fps they were held at."""
    try:
        frames, _ = analyze_m0.load_frames(run_dir)
        tr = int(trim * json.loads((run_dir / "meta.json").read_text(encoding="utf-8"))["qpc_freq"])
        phases = analyze_m0.load_phases(run_dir)
    except (OSError, ValueError, KeyError, SystemExit):
        return {}
    out = {}
    for name, t0, t1 in phases:
        sel = [f for f in frames if t0 + tr <= f[0] <= t1 - tr]
        if cap := frame_cap([f[1] for f in sel], [f[2] for f in sel if f[2] is not None]):
            out[analyze_m0.kind_of(name)] = cap
    return out


def cap_text(runs: list[dict]) -> str | None:
    """The runs' capped phases in words, None without any."""
    caps = {}
    for r in runs:
        for ph, fps in (r.get("capped") or {}).items():
            if not is_invalid(ph, r.get("invalid_scenes") or []):
                caps[ph.split(".", 1)[0]] = fps
    if not caps:
        return None
    where = ", ".join(f"{SCENE_WORDS.get(s, s)} at {fps:.0f} fps" for s, fps in sorted(caps.items()))
    return f"a frame cap or VSync seems to hold the fps ({where}): the GPU had time to spare, so the build may be faster than this"


def clock_gap(states: list[dict]) -> float:
    """How much faster, in percent, the GPU ran in the fastest than in the slowest of several runs' `gpu_state`s, over
    the phases they share."""
    shared = set.intersection(*(set(s) for s in states)) if len(states) > 1 else set()
    clocks = [st.fmean(s[p]["clock_mhz"] for p in shared) for s in states] if shared else []
    return 100 * (max(clocks) / min(clocks) - 1) if clocks and min(clocks) > 0 else 0.0


def finite(x) -> bool:
    """A number that can be reckoned with: a metric without data is NaN here and null in a file."""
    return isinstance(x, (int, float)) and math.isfinite(x)


BIG_HITCH_MS = 100
STUTTER_KEYS = ("stutters", "big_hitches", "longest_ms", "seconds")


def stutter_counts(ft: list[float]) -> dict[str, float]:
    """Stutters in one phase, as numbers people can picture: frames over 1.5 times the phase's median (the same
    frames as `hitches`, which is per minute), frames over 100 ms, and the longest frame."""
    med = st.median(ft)
    return {"stutters": sum(x > 1.5 * med for x in ft), "big_hitches": sum(x > BIG_HITCH_MS for x in ft),
            "longest_ms": max(ft), "seconds": sum(ft) / 1000}


def add_stutters(sm: dict, out: Path, trim: float) -> list[str]:
    """Adds the stutter counts to a summary from before they were kept, from its recordings. Nothing else in it
    changes. Returns the variants that got them."""
    added = []
    for v, runs in (sm.get("per_variant") or {}).items():
        found = []
        for r in sm.get("results", []):
            d = (r.get("capture") or {}).get("run_dir")
            if r.get("variant") != v or not d or r.get("status") != "done":
                continue
            d = Path(d)
            if not d.is_dir():   # the results folder was moved
                d = out / d.parent.name / d.name
            try:
                means = run_means(d, trim)
            except (OSError, ValueError, KeyError, SystemExit):
                continue
            bad = r.get("invalid_scenes") or []
            means = {k: m for k, m in means.items() if not is_invalid(k, bad)}
            if means:
                found.append(means)
        if not runs or len(found) != len(runs):
            continue   # a recording is gone: no telling which run is which
        for run, means in zip(runs, found):
            for kind, m in run.items():
                m.update({k: means[kind][k] for k in STUTTER_KEYS if kind in means})
        added.append(v)
    return added


def cmd_stutters(a) -> int:
    """The stutter counts of a result, per variant and scene. Adds them to results from before they were kept."""
    out = find_session(Path(a.out), a.session)
    p = out / "summary.json"
    try:
        sm = normalize(read_result(p))
    except (OSError, json.JSONDecodeError) as e:
        return finish(1, status="setup_error", reason=f"{a.session}: {e}")
    if not any("stutters" in ph for ph in sm.get("phases", [])) and add_stutters(sm, out, a.trim):
        sm["phases"] = phase_table(sm["per_variant"])
        _write_json(p, analyze_m0.clean(sm))
    rows = [{k: ph.get(k) for k in ("variant", "phase", "runs", "hitches", *STUTTER_KEYS)}
            for ph in sm.get("phases", []) if "stutters" in ph]
    return finish(0 if rows else 1, status="ok" if rows else "no_frame_data", session=str(out), phases=rows,
                  reason=None if rows else "the recordings of this result are gone or don't match its runs")


def phase_table(per_variant: dict[str, list[dict]]) -> list[dict]:
    """Per variant and phase: the mean over runs and the spread between runs (sd), for picking scenes."""
    out = []
    for v, runs in per_variant.items():
        for kind in sorted({k for r in runs for k in r}):
            row = {"variant": v, "phase": kind, "runs": sum(1 for r in runs if kind in r)}
            for m in ("fps_avg", "gpu_mean", "ft_mean", "cpu_mean", "fps_low1", "ft_p99", "hitches", "draws"):
                vals = [r[kind][m] for r in runs if kind in r and finite(r[kind].get(m))]
                if vals:
                    row[m] = st.fmean(vals)
                    if len(vals) > 1:
                        row[m + "_sd"] = st.stdev(vals)
                        row[m + "_sd_pct"] = 100 * row[m + "_sd"] / row[m] if row[m] else math.nan
            for m in STUTTER_KEYS:   # counts per run; the longest frame of any run
                vals = [r[kind][m] for r in runs if kind in r and finite(r[kind].get(m))]
                if vals:
                    row[m] = max(vals) if m == "longest_ms" else st.fmean(vals)
            out.append(row)
    return out


def count_floor(rates: list[float], seconds: list[float]) -> float:
    """The least variance a count per minute has from run to run. Rare events come at random (Poisson), so a count
    varies by about itself, and by one when there are next to none: two runs with the same few hitches say nothing
    about the spread. `rates` of both sides together, `seconds` measured per run."""
    per_min = 60 / st.fmean(seconds)
    return max(1.0, st.fmean(rates) / per_min) * per_min ** 2


PHASE_S = 14.0   # what is left of a measured phase after trimming, for results that don't have their "seconds"


def compare(per_variant: dict[str, list[dict]], baseline: str, names: dict[str, str] | None = None) -> list[dict]:
    """Welch's t, the verdicts judged together (judge): per variant (against the baseline), phase kind and metric. `names` renames the
    variants in the rows (when two sessions are compared)."""
    names = names or {}
    out = []
    lower_better = {"fps_avg": False, "ft_mean": True, "gpu_mean": True, "cpu_mean": True, "fps_low1": False,
                    "ft_p99": True, "hitches": True, "draws": None}   # draws says how busy the scene was: no verdict
    kinds = sorted({k for runs in per_variant.values() for r in runs for k in r})
    for v, runs in per_variant.items():
        if v == baseline:
            continue
        first = len(out)
        for kind in kinds:
            for m, low in lower_better.items():
                A = [r[kind][m] for r in per_variant[baseline] if kind in r and finite(r[kind].get(m))]
                B = [r[kind][m] for r in runs if kind in r and finite(r[kind].get(m))]
                if not A and not B:
                    continue   # nobody measured it: draws, or GPU time on some cards
                row = {"variant": names.get(v, v), "baseline": names.get(baseline, baseline), "phase": kind, "metric": m,
                       "n": [len(A), len(B)]}
                if len(A) < 2 or len(B) < 2:
                    out.append({**row, "verdict": "insufficient_runs"})
                    continue
                ma, mb, va, vb = st.fmean(A), st.fmean(B), st.variance(A), st.variance(B)
                ea, eb = va, vb   # the part of the spread that is only estimated from these few runs
                if m == "hitches":
                    floor = count_floor(A + B, [r[kind].get("seconds") or PHASE_S for r in (*per_variant[baseline], *runs) if kind in r])
                    va, vb = max(va, floor), max(vb, floor)
                se = math.sqrt(va / len(A) + vb / len(B))
                df = (va / len(A) + vb / len(B)) ** 2 / (((ea / len(A)) ** 2 / (len(A) - 1) + (eb / len(B)) ** 2 / (len(B) - 1)) or 1e-12)
                df = min(df, 200)
                d = mb - ma
                h = t95(df) * se if se else 0.0
                lo, hi = d - h, d + h
                out.append({**row, "baseline_mean": ma, "variant_mean": mb, "diff": d, "ci95": [lo, hi],
                            "diff_pct": 100 * d / ma if ma else None,   # hitches is often 0 in a still scene
                            # no spread at all on both sides says nothing about the spread: no p
                            **({"verdict": "not_judged"} if low is None else
                               {"p": t_p(d / se, df) if se else None, "lower_better": low})})
        judge(out[first:])
    return out


def bad_setup(reason: str) -> SystemExit:
    return SystemExit(finish(1, status="setup_error", reason=reason))


NAME_MAX = 40   # of a variant: it is in the names of folders and files, and Windows stops at 260 characters


def check_variants(a, variants: list[dict]) -> list[dict]:
    """Names become folder names and tell results apart: usable and different, whatever the case."""
    for v in variants:
        n = v["name"]
        if not n or len(n) > NAME_MAX or n != n.strip(" .") or re.search(r'[<>:"/\\|?*\x00-\x1f]', n):
            raise bad_setup(f"variant name {n!r}: use 1 to {NAME_MAX} characters that are allowed in a folder name")
    names = [v["name"] for v in variants]
    if len({n.lower() for n in names}) != len(names):
        raise bad_setup(f"variant names must differ: {names}")
    if a.runs < 1:
        raise bad_setup(f"runs must be at least 1, not {a.runs}")
    return variants


PLAN_KEYS = ("set", "runs", "variants", "rt", "own_settings", "mute", "scenes", "keep_shader_memory")
SCENE_ITEM = re.compile(r"[A-Za-z0-9_]+(:[A-Za-z0-9_]+(\+[A-Za-z0-9_]+)*)?")
VARIANT_KEYS = ("name", "runner", "env")
ENV_NAME = re.compile(r"[A-Za-z_][A-Za-z0-9_]*")


def read_plan(path: str) -> dict:
    try:
        plan = json.loads(Path(path).read_text(encoding="utf-8-sig"))
    except (OSError, ValueError) as e:
        raise bad_setup(f"can't read the plan {path}: {e}") from e
    if not isinstance(plan, dict) or not isinstance(plan.get("variants", []), list) \
            or not all(isinstance(v, dict) and isinstance(v.get("env") or {}, dict) for v in plan.get("variants", [])):
        raise bad_setup("the plan must be an object with a list of variants, each an object")
    for key, allowed in (("set", SET_CHOICES), ("rt", ("on", "off", None))):
        if key in plan and plan[key] not in allowed:
            raise bad_setup(f"the plan's {key} is {plan[key]!r}, not one of {', '.join(x for x in allowed if x)}")
    for what, d, known in (("plan", plan, PLAN_KEYS), *(("variant", v, VARIANT_KEYS) for v in plan.get("variants", []))):
        if unknown := sorted(set(d) - set(known)):
            raise bad_setup(f"the {what} has a field vi-bench doesn't know: {', '.join(unknown)} (it knows {', '.join(known)})")
    for key in ("own_settings", "mute", "keep_shader_memory"):
        if type(plan.get(key, False)) is not bool:
            raise bad_setup(f"the plan's {key} is {plan[key]!r}, not true or false")
    for v in plan.get("variants", []):
        for k, x in (v.get("env") or {}).items():
            if not ENV_NAME.fullmatch(k) or type(x) not in (str, int, float):
                raise bad_setup(f"variant {v.get('name')}: {k!r}: {x!r} is not a variable's name with a text or a number")
    if type(plan.get("runs", 1)) is not int:
        raise bad_setup(f"the plan's runs is {plan['runs']!r}, not a whole number")
    sc = plan.get("scenes")
    if sc is not None and (not isinstance(sc, list) or not sc
                           or not all(isinstance(x, str) and SCENE_ITEM.fullmatch(x) for x in sc)):
        raise bad_setup(f"the plan's scenes is {sc!r}, not a list of scene ids, each optionally with phases (\"fast_drive\", "
                        f"\"street_crowd:empty_slow\", \"highway_interchange:populated+empty_slow\")")
    if sc:
        known = set(re.findall(r'\{ id = "([A-Za-z0-9_]+)"', SCRIPT_SRC.read_text(encoding="utf-8")))
        if unknown := sorted({x.split(":")[0] for x in sc} - known):
            raise bad_setup(f"the plan's scenes has no such scene: {', '.join(unknown)} (known: {', '.join(sorted(known))})")
    return plan


def parse_variants(a) -> list[dict]:
    """Variants from --plan, else from --variant (all on --runner). Each: {name, runner, env}."""
    if getattr(a, "plan", None):
        plan = read_plan(a.plan)
        a.set = plan.get("set", a.set)
        a.runs = int(plan.get("runs", a.runs))
        a.own_settings = bool(plan.get("own_settings", getattr(a, "own_settings", False)))
        a.rt = plan.get("rt", a.rt)
        a.mute = bool(plan.get("mute", getattr(a, "mute", False)))
        a.keep_shader_memory = bool(plan.get("keep_shader_memory", getattr(a, "keep_shader_memory", False)))
        a.scenes = ",".join(plan["scenes"]) if plan.get("scenes") else None
        out = []
        for v in plan.get("variants", []):
            if not v.get("runner"):
                raise SystemExit(finish(1, status="setup_error", reason=f"plan variant {v.get('name')}: no runner folder"))
            out.append({"name": str(v.get("name") or folder_label(v["runner"])[:NAME_MAX].strip(" .")), "runner": str(Path(v["runner"]).resolve()),
                        "env": {str(k): str(x) for k, x in (v.get("env") or {}).items()}})
        if not out:
            raise SystemExit(finish(1, status="setup_error", reason="the plan has no variants"))
        return check_variants(a, out)
    if not a.runner:
        raise SystemExit(finish(1, status="setup_error", reason="give --runner or --plan"))
    variants = []
    for spec in a.variant:
        name, _, rest = spec.partition(":")
        env = {}
        for pair in filter(None, rest.split(",")):
            k, sep, v = pair.partition("=")
            if not sep or not ENV_NAME.fullmatch(k.strip()):
                raise bad_setup(f"variant {name}: '{pair}' is not NAME=VALUE (a value with a comma needs a plan file)")
            env[k.strip()] = v
        variants.append({"name": name, "runner": str(Path(a.runner).resolve()), "env": env})
    return check_variants(a, variants) or [{"name": "default", "runner": str(Path(a.runner).resolve()), "env": {}}]


LOCK_AT = 1 << 20   # the locked byte, far behind the process id, so others can still read that


def take_lock() -> int | None:
    """One benchmark at a time: a byte of STATE/bench.lock, locked by Windows. Windows lets go of it when this
    process ends, however it ends, so a lock is never left over. None: another vi-bench has it."""
    STATE.mkdir(parents=True, exist_ok=True)
    fd = os.open(STATE / "bench.lock", os.O_RDWR | os.O_CREAT)
    try:
        os.lseek(fd, LOCK_AT, os.SEEK_SET)
        msvcrt.locking(fd, msvcrt.LK_NBLCK, 1)
    except OSError:
        os.close(fd)
        return None
    os.ftruncate(fd, 0)
    os.lseek(fd, 0, os.SEEK_SET)
    os.write(fd, str(os.getpid()).encode())
    return fd


def release_lock(fd: int) -> None:
    os.lseek(fd, LOCK_AT, os.SEEK_SET)
    msvcrt.locking(fd, msvcrt.LK_UNLCK, 1)
    os.close(fd)


def locked() -> int:
    return finish(9, status="locked", reason=f"another benchmark is running (it holds {STATE / 'bench.lock'})")


def refuse_running_games(exes: list[str]) -> None:
    """A game that is already open (played, or left by explore) would share the GPU, the build's script folder and
    PresentMon's process name with the benchmark. Also one of another build, if vi-bench has prepared that."""
    mine = {n.lower() for e in exes for n in game_exes(Path(e))}
    open_, looked = set(), {}
    for pid, name in procmem.process_names().items():
        if name.lower() in mine:
            open_.add(name)
        elif path := procmem.exe_path(pid):
            for d in Path(path).parent, Path(path).parent.parent:   # the game can be in the runner's folder "native"
                if d not in looked:
                    rec = None
                    with contextlib.suppress(OSError, ValueError, KeyError):   # a broken record: that build's own check says so
                        rec = builds.load_launch(d) if builds.has_agent(d) else None
                    looked[d] = {n.lower() for n in game_exes(Path(rec["exe"]))} if rec else set()
                if name.lower() in looked[d]:
                    open_.add(name)
    open_ = sorted(open_)
    if open_:
        raise bad_setup(f"{', '.join(open_)} is already running: close the game first")


# Scene checks (vibench_m0.luau) without which a scene didn't measure what its name says: the first kind spoils the
# whole scene, the second only its empty phases. The others (.player, .load_scene...) are information.
SCENE_CHECKS = {"teleport", "clock", "weather", "rain", "camera", "route", "drive", "drive_task", "moving",
                "speed", "idle_cam", "sea", "stage", "action"}
EMPTY_CHECKS = {"spawn_block", "clear_area", "time_scale"}


def invalid_scenes(failed_checks: list[str]) -> list[str]:
    """Scenes, and "<scene>.empty" for only the empty phases, that failed checks make worthless."""
    out = set()
    for c in failed_checks:
        if "." not in c:
            continue   # about the whole run, such as "idle_cam": its scenes have checks of their own
        scene, what = c.split(".", 1)[0], c.rsplit(".", 1)[-1]
        if what in SCENE_CHECKS:
            out.add(scene)
        elif what in EMPTY_CHECKS:
            out.add(f"{scene}.empty")
    return sorted(out)


def is_invalid(phase: str, invalid: list[str]) -> bool:
    scene, _, kind = phase.partition(".")
    return scene in invalid or (kind.startswith("empty") and f"{scene}.empty" in invalid)


# Other programs on the GPU (a video, a second game) slow the benchmark down. A program counts from this share of the
# time of any one part of the GPU, on average. Windows' own drawing of the desktop isn't a program to close. The video
# part is idle unless a video plays, and next to a running game (high clocks) a YouTube video takes only about 1.4 %.
OTHER_GPU_PCT, VIDEO_PCT = 1.0, 0.4
GPU_IGNORED = {"dwm.exe", "system", "csrss.exe", "vi-bench.exe"}
ENGINE_WORDS = {"VideoDecode": "video", "VideoEncode": "recording", "3D": "graphics", "Copy": "copying"}


def busy_programs(samples: list[dict[tuple[str, str], float]]) -> list[dict]:
    """The programs over the limits in the mean of the samples, the busiest first: {process, percent: {engine: mean}}."""
    total: dict[str, dict[str, float]] = {}
    for s in samples:
        for (proc, engine), v in s.items():
            if proc.lower() not in GPU_IGNORED:
                t = total.setdefault(proc, {})
                t[engine] = t.get(engine, 0) + v / len(samples)
    out = [{"process": p, "percent": {e: round(v, 1) for e, v in es.items() if v >= 0.1}}
           for p, es in total.items() if any(v >= (VIDEO_PCT if e == "VideoDecode" else OTHER_GPU_PCT) for e, v in es.items())]
    return sorted(out, key=lambda x: -max(x["percent"].values()))


def gpu_text(b: dict) -> str:
    parts = sorted(b["percent"].items(), key=lambda kv: -kv[1])
    return f"{b['process']} ({', '.join(f'{ENGINE_WORDS.get(e, e)} {v:.1f} %' for e, v in parts if v >= 0.3)})"


def gpu_texts(results: list[dict]) -> list[str]:
    """Every program that was busy in any of the runs, with its busiest run."""
    worst: dict[str, dict] = {}
    for b in (b for r in results for b in r.get("other_gpu") or []):
        old = worst.get(b["process"])
        if not old or max(b["percent"].values()) > max(old["percent"].values()):
            worst[b["process"]] = b
    return [gpu_text(b) for b in worst.values()]


def other_gpu(run_dir: Path) -> list[dict]:
    """The other programs that used the GPU while scenes were measured (not in the loading in between)."""
    samples: dict[int, dict[tuple[str, str], float]] = {}
    try:
        wins = [(t0, t1) for _, t0, t1 in analyze_m0.load_phases(run_dir)]
        with (run_dir / "gpu_others.csv").open(encoding="utf-8", newline="") as f:
            for row in csv.DictReader(f):
                t = int(row["qpc"])
                if any(t0 <= t <= t1 for t0, t1 in wins):
                    s = samples.setdefault(t, {})
                    if row["process"]:
                        s[row["process"], row["engine"]] = float(row["percent"])
    except (OSError, KeyError, TypeError, ValueError):
        pass
    return busy_programs(list(samples.values()))


# Windows' own work for the game (its graphics driver and sound among it) and vi-bench's window
CPU_IGNORED = {"system", "registry", "memory compression", "secure system", "csrss.exe", "dwm.exe", "audiodg.exe", "vi-bench.exe"}
OTHER_CPU_CORES = 0.5   # of one program on average: less isn't worth a line


def busy_on_cpu(samples: list[dict[str, float]]) -> list[dict]:
    """The programs over the limit in the mean of the samples, the busiest first: {process, cores}."""
    total = Counter()
    for s in samples:
        total.update({p: c / len(samples) for p, c in s.items() if p.lower() not in CPU_IGNORED})
    return [{"process": p, "cores": round(c, 1)} for p, c in total.most_common() if c >= OTHER_CPU_CORES]


def cpu_text(b: dict) -> str:
    return f"{b['process']} ({b['cores']:.1f} {'core' if b['cores'] == 1 else 'cores'})"


def cpu_texts(results: list[dict]) -> list[str]:
    """Every program that kept the CPU busy in any of the runs, with its busiest run."""
    worst: dict[str, dict] = {}
    for b in (b for r in results for b in r.get("other_cpu") or []):
        if b["process"] not in worst or b["cores"] > worst[b["process"]]["cores"]:
            worst[b["process"]] = b
    return [cpu_text(b) for b in worst.values()]


def other_cpu(run_dir: Path) -> list[dict]:
    """The other programs that kept the CPU busy while scenes were measured."""
    samples: dict[int, dict[str, float]] = {}
    try:
        wins = [(t0, t1) for _, t0, t1 in analyze_m0.load_phases(run_dir)]
        with (run_dir / "cpu_others.csv").open(encoding="utf-8", newline="") as f:
            for row in csv.DictReader(f):
                if any(t0 <= int(row["qpc"]) <= t1 for t0, t1 in wins):
                    s = samples.setdefault(int(row["qpc"]), {})
                    if row["process"]:
                        s[row["process"]] = float(row["cores"])
    except (OSError, KeyError, TypeError, ValueError):
        pass
    return busy_on_cpu(list(samples.values()))


def input_scenes(run_dir: Path) -> list[str]:
    """The phases during which somebody used the keyboard or mouse; none in results from before this was recorded."""
    try:
        with (run_dir / "cpu.csv").open(encoding="utf-8", newline="") as f:
            used = [int(r["qpc"]) for r in csv.DictReader(f) if r.get("input") == "1"]
        return sorted({analyze_m0.kind_of(n) for n, t0, t1 in analyze_m0.load_phases(run_dir) if any(t0 <= t <= t1 for t in used)})
    except (OSError, KeyError, TypeError, ValueError):
        return []


HOT_PCT = 10   # of a scene's samples with the GPU held back by its temperature, before it is worth a line


def _num(row: list[str], i: int, base: int = 10) -> float | int | None:
    """One value of nvidia-smi's line; None where the card doesn't report it ([N/A])."""
    try:
        return int(row[i].strip(), base) if base != 10 else float(row[i])
    except (IndexError, ValueError):
        return None


def gpu_state(run_dir: Path) -> dict[str, dict]:
    """Per phase, the GPU's mean clock, temperature and power, and the share of the time its temperature held it
    back (NVIDIA's reasons 0x20 and 0x40). {} without gpu.csv (AMD, Intel)."""
    out = {}
    try:
        wins = analyze_m0.load_phases(run_dir)
        with (run_dir / "gpu.csv").open(encoding="utf-8", newline="") as f:
            cards: dict[str, list[dict]] = {}
            for r in csv.reader(f):
                if r and r[0].isdigit():
                    row = {"t": int(r[0]), "clock": _num(r, 1), "temp": _num(r, 3), "power": _num(r, 4), "use": _num(r, 5), "held": _num(r, 6, 16)}
                    cards.setdefault(r[7].strip() if len(r) > 7 else "", []).append(row)   # no card number: an older result
    except (OSError, KeyError, ValueError):
        return out
    def mean(rows: list[dict], key: str) -> float | None:
        vals = [r[key] for r in rows if r[key] is not None]
        return st.fmean(vals) if vals else None

    played = {c: [r for r in rows if any(t0 <= r["t"] <= t1 for _, t0, t1 in wins)] for c, rows in cards.items()}
    if not played:
        return out
    rows = played[max(played, key=lambda c: mean(played[c], "use") or 0)]   # of several cards the one that worked
    for name, t0, t1 in wins:
        sel = [r for r in rows if t0 <= r["t"] <= t1]
        means = {k: mean(sel, v) for k, v in (("clock_mhz", "clock"), ("temp_c", "temp"), ("power_w", "power"))}
        if means["clock_mhz"] is None:
            continue
        held = [r["held"] for r in sel if r["held"] is not None]
        out[name] = {k: round(v) for k, v in means.items() if v is not None}
        out[name]["hot_pct"] = round(100 * sum(1 for h in held if h & 0x60) / len(held)) if held else 0
    return out


def cpu_state(run_dir: Path) -> dict[str, dict]:
    """Per phase, the CPU's mean speed, load, speed limit and temperature, as far as the PC says; {} without cpu.csv."""
    out: dict[str, dict] = {}
    try:
        wins = analyze_m0.load_phases(run_dir)
        with (run_dir / "cpu.csv").open(encoding="utf-8", newline="") as f:
            rows = [(int(r[0]), r) for r in csv.reader(f) if r and r[0].isdigit()]
    except (OSError, KeyError, ValueError):
        return out
    for name, t0, t1 in wins:
        sel = [r for t, r in rows if t0 <= t <= t1]
        for i, key in enumerate(("clock_mhz", "busy_pct", "limit_pct", "temp_c"), 1):
            if vals := [v for r in sel if (v := _num(r, i)) is not None]:
                out.setdefault(name, {})[key] = round(st.fmean(vals))
    return out


DRIFT_PCT = 5.0


def scene_drift(run_dir: Path, trim: float) -> dict[str, float]:
    """Per phase with a still camera, how much the GPU's time per frame rose (or fell) from the first third of the
    measuring to the last, in percent. Much of it means the scene wasn't finished (a street still filling). {} when
    the run's files don't say: a figure for a warning never costs a run."""
    try:
        freq = json.loads((run_dir / "meta.json").read_text(encoding="utf-8"))["qpc_freq"]
        frames, phases = analyze_m0.load_frames(run_dir)[0], analyze_m0.load_phases(run_dir)
    except (OSError, ValueError, KeyError):
        return {}
    out = {}
    for name, t0, t1 in phases:
        if name.endswith((".drive", ".walk", ".action")):
            continue   # the view changes, or what happens in it
        t0, t1 = t0 + trim * freq, t1 - trim * freq
        third = (t1 - t0) / 3
        first, last = ([g for t, _, g, _ in frames if a <= t <= b and g] for a, b in ((t0, t0 + third), (t1 - third, t1)))
        if len(first) >= 10 and len(last) >= 10:
            out[name] = round(100 * (st.fmean(last) / st.fmean(first) - 1), 1)
    return out


def setup_differences(a: list[dict], b: list[dict]) -> list[str]:
    """Scenes that two results played in another place, at another hour or in other weather, from the first run of
    each that says so. Older results don't."""
    x, y = (next((r["setup"] for r in rs if r.get("setup")), {}) for rs in (a, b))
    out = []
    for scene in sorted(x.keys() & y.keys()):
        p, q = x[scene], y[scene]
        what = [w for w in ("hour", "weather") if p.get(w) != q.get(w)]
        if any(p.get(k) and q.get(k) and math.dist(p[k], q[k]) > 1 for k in ("spot", "cam")):
            what.insert(0, "place")
        if what:
            out.append(f"{SCENE_WORDS.get(scene, scene)} (another {' and '.join(what)})")
    return out


def hot_scenes(results: list[dict]) -> dict | None:
    """Where the temperature held the GPU back in any run: {"temp_c": highest mean, "phases": [...]}."""
    hot = [(ph, s.get("temp_c")) for r in results for ph, s in (r.get("gpu_state") or {}).items() if s["hot_pct"] >= HOT_PCT]
    return {"temp_c": max((t for _, t in hot if t is not None), default=None), "phases": sorted({p for p, _ in hot})} if hot else None


# PresentMon's frame types that are the game's own frames; any other (AMD_AFMF, Intel_XEFG...) is a made-up one.
OWN_FRAMES = {"", "na", "notset", "unspecified", "application", "repeated"}


def generated_frames(run_dir: Path) -> str | None:
    """Says so when the frames look generated although frame generation is off. Drivers and games that report it
    name the frame's type. For the others (DLSS): a generated frame costs a small part of a real one, so every
    second frame or more has little GPU time. In 13 runs without it (four builds, 2026-12-14/15) not one frame did."""
    try:
        wins = analyze_m0.load_phases(run_dir)
        types: dict[str, int] = {}
        with analyze_m0.recording(run_dir).open(newline="", encoding="utf-8-sig", errors="replace") as f:
            for row in csv.DictReader(f):
                t = (row.get("FrameType") or "").strip()
                types[t] = types.get(t, 0) + 1
        frames, _ = analyze_m0.load_frames(run_dir)
    except (OSError, KeyError, ValueError, SystemExit):
        return None
    made = {t: n for t, n in types.items() if t.lower().replace(" ", "") not in OWN_FRAMES}
    if sum(made.values()) > 0.1 * sum(types.values()):
        return f"it showed generated frames ({', '.join(sorted(made))}) although frame generation is off: the fps is too high"
    cheap = n = 0
    for _, t0, t1 in wins:
        gpu = sorted(f[2] for f in frames if t0 <= f[0] <= t1 and f[2] is not None)
        if len(gpu) >= 30:
            n += len(gpu)
            cheap += sum(1 for x in gpu if x < 0.25 * gpu[int(0.9 * len(gpu))])
    if n and cheap >= 0.3 * n:
        return (f"{100 * cheap / n:.0f} % of its frames took almost no GPU time: they look generated although frame "
                "generation is off, so the fps is too high")
    return None


def warn_gpu_now(seconds: int = 3) -> None:
    """Before the first run: says which programs to close."""
    load, samples, cpu, cores = procmem.GpuLoad(), [], procmem.CpuLoad(), []
    for _ in range(seconds):
        time.sleep(1)
        samples.append(load.sample() or {})
        cores.append(cpu.sample([os.getpid()]))
    load.close()
    busy = [gpu_text(b) for b in busy_programs(samples)]
    if busy:
        say(f"other programs are using the GPU, close them for a result that counts: {', '.join(busy)}")
        emit("gpu_busy", programs=busy)
    if busy := [cpu_text(b) for b in busy_on_cpu(cores)]:
        say(f"other programs keep the CPU busy, close them for a result that counts: {', '.join(busy)}")
        emit("cpu_busy", programs=busy)


def scenes_version() -> int:
    """Raised in the scene script when a scene changes so that its numbers no longer compare with older ones."""
    m = re.search(r"^local SCENES_VERSION = (\d+)", SCRIPT_SRC.read_text(encoding="utf-8"), re.M)
    return int(m.group(1)) if m else 1


NO_RIGHT = "Windows doesn't let this account record frame times with PresentMon"


def capture_problem(presentmon: str | Path) -> str | None:
    """Why PresentMon can't record on this account, or None. A trial recording of about a second, before the game
    starts: otherwise the missing right only shows after the menus and the shader compiling."""
    if not Path(presentmon).is_file():
        return f"no PresentMon at {presentmon}"
    try:
        r = subprocess.run([str(presentmon), "--process_name", "vibench-none.exe", "--session_name", "vibench-check",
                            "--stop_existing_session", "--timed", "1", "--terminate_after_timed", "--no_console_stats", "--no_csv"],
                           stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=30)
    except subprocess.TimeoutExpired:
        return None   # no clear answer: the run itself will tell
    except OSError as e:
        return f"PresentMon doesn't start: {e}"
    if r.returncode == 0:
        return None
    text = r.stdout.replace(b"\0", b"").decode("utf-8", "replace")   # some of its output is UTF-16
    if "access denied" in text.lower():
        return NO_RIGHT
    errors = [x.strip() for x in text.splitlines() if x.strip().lower().startswith("error")]
    return f"PresentMon can't record (exit code {r.returncode}): {errors[0] if errors else text.strip()[-300:]}"


def build_part(sm: dict, names: list[str], out: Path, others: list[dict]) -> dict:
    """One build's part of a session, as a result of its own: only its variants' runs and numbers. `comparison` keeps
    what was found about them, also against a baseline of another build (`with`: where those results are)."""
    results = [r for r in sm["results"] if r.get("variant") in names]
    return {**sm, "session": str(out), "with": others,
            "reports": [r for r in sm["reports"] if r["variant"] in names],
            "variants": [v for v in sm["variants"] if v["name"] in names],
            "runs_done": sum(1 for r in results if r["status"] == "done"),
            "runs_planned": sm["runs_planned"] * len(names) // len(sm["variants"]), "results": results,
            "per_variant": {n: runs for n, runs in sm["per_variant"].items() if n in names},
            "phases": [p for p in sm["phases"] if p["variant"] in names],
            "comparison": [c for c in sm["comparison"] if c["variant"] in names]}


def game_exes(exe: Path) -> list[str]:
    """The names a build's game may run under: its runner, and the programs of the same name some runners start from
    their `native` folder ("x.exe" or "x-native.exe")."""
    own = exe.stem.lower()   # not every name that starts so: a shader maker beside the game isn't the game
    inner = [p.name for p in (exe.parent / "native").glob("*.exe") if p.stem.lower() in (own, own + "-native")]
    return list(dict.fromkeys([exe.name, *inner]))


def account_to_add() -> str | None:
    """The account to put into the group that may record. None when it is in it already, signed in again or not, or
    when the user said no before."""
    try:
        who = admin.account()
        return None if (STATE / "recording-declined").exists() or admin.is_member(who) else who
    except OSError as e:
        say(f"whether this account may record frame times isn't known: {e.strerror or e}")
        return None


def ask_for_rights(variants: list[dict], recs: dict, keep: bool = False, who: str | None = None) -> None:
    """Every build runs with the same shader memory on an NVIDIA card (nvheap.py). Where it isn't, Windows asks the
    user once for all of them, and in the same prompt for the account `who` that should be able to record frame times
    (admin.py). Declined, the run goes on, and its results say what it had."""
    names = {r: game_exes(Path(rec["exe"])) for r, rec in recs.items()}
    now = nvheap.read(every := sorted({n for ns in names.values() for n in ns}))   # None: no NVIDIA card
    other = [n for n in every if now[n] != nvheap.WANTED_MIB] if now else []
    if (other or who) and not keep:
        why = [*([f"to give {', '.join(other)} {nvheap.WANTED_MIB // 1024} GB of shader memory in the NVIDIA driver"] if other else []),
               *(["to let this account record frame times (it joins the group Performance Log Users)"] if who else [])]
        note = f"Windows asks for administrator rights, {' and '.join(why)}"
        say(note)
        emit("stage", stage="starting", note=note)
        failed = admin.ask(other, nvheap.WANTED_MIB, who)
        if other:
            now = nvheap.read(every) or now
            if any(now[n] != nvheap.WANTED_MIB for n in other):
                say(f"the shader memory stays as it is: {failed['shader_memory'] or 'the driver kept its own value'}. With too little of it a build can lose the graphics card (0x887A0005)")
        if who and failed["recording"]:
            say(f"this account still can't record with PresentMon: {failed['recording']}. vi-bench won't ask for it again")
            with contextlib.suppress(OSError):
                (STATE / "recording-declined").touch()
    if now is None:
        return
    for v in variants:
        v["shader_memory_mib"] = min(now[n] for n in names[v["runner"]])


def run_variants(a, variants: list[dict], kind: str) -> tuple[Path, dict, list, dict]:
    """Runs every variant a.runs times, interleaved. Returns (session folder, summary, results, per_variant)."""
    recs, infos = {}, {}
    for v in variants:
        recs.setdefault(v["runner"], load_launch(Path(v["runner"])))
    refuse_running_games([r["exe"] for r in recs.values()])
    for r in recs.values():   # before anything is installed or started: one build's fault must not end a running session
        recorded_data_dir(r)
    if why := too_deep(f"{datetime.now():%Y%m%d-%H%M%S}-r01-{max((v['name'] for v in variants), key=len)}-a1"):
        raise bad_setup(why)
    blocked = capture_problem(a.presentmon)
    if blocked and not Path(a.presentmon).is_file():
        raise bad_setup(blocked)
    a.in_game_frames = bool(blocked)
    for v in variants:
        r = v["runner"]
        if r not in infos:
            install(Path(r))
            infos[r] = builds.detect(r, lab=False)   # the cached Lab list: no waiting for the network
    # Every run plays at the PortWatch Lab's settings unless asked not to (--own-settings), so every run
    # can give a report card; a variant's own env still wins (then its card says it isn't Lab-ready).
    lab = {"applied": not getattr(a, "own_settings", False), "gpus": gpu_names(), "cpu": cpu_name()}
    lab["upscaler"] = upscaler_for(lab["gpus"])
    for v in variants:
        fam = modules.FAMILIES.get(infos[v["runner"]].get("family") or "")
        fam = fam and fam.for_build(infos[v["runner"]].get("module"))
        # RT on for every build unless --rt off, so results compare, not each build's own setting. With the build's
        # own settings only an RT that was asked for is set; v["rt"] is what the run really asks of the build.
        rt = getattr(a, "rt", None) or (None if not lab["applied"] else "on")
        v["lab_env"], v["lab_missing"] = lab_env(fam, lab["upscaler"], rt) if fam and lab["applied"] else ({}, [])
        v["picture_env"] = picture_env(fam, lab["upscaler"]) if fam and lab["applied"] else {}
        v["rt_env"], no_rt = fam.env_for({"rt": rt}) if fam and rt else ({}, [])
        if no_rt and rt == "off":   # said before anything runs: the results would claim what the build never did
            raise bad_setup(f"{Path(v['runner'])}: this build has no switch that turns ray tracing off, so it can't be measured with --rt off")
        vise = builds.vise_state(Path(v["runner"])).get("version") or ""
        if a.set == "synthetic" and vise.startswith("0."):
            raise bad_setup(f"{Path(v['runner'])}: its VISE {vise} can't build the synthetic scenes. Update it to {builds.VISE_VERSION}, or take it out: vi-bench works without it")
        v["no_dlss"] = lab["applied"] and lab["upscaler"] == "dlss" and not builds.has_dlss(Path(v["runner"]))
        if v["no_dlss"]:
            say(f"{v['name']}: {builds.NO_DLSS}")
        v["timeouts"] = (infos[v["runner"]].get("module") or {}).get("timeouts") or {}
        v["own_env"] = dict(v["env"])
        v["env"] = with_env(v["picture_env"], v["lab_env"], v["rt_env"], v["env"])
        v["rt"] = fam.rt_asked(with_env({} if lab["applied"] else recs[v["runner"]]["env"], v["env"])) if fam else None
    ask_for_rights(variants, recs, getattr(a, "keep_shader_memory", False), account_to_add() if blocked == NO_RIGHT else None)
    if blocked:
        say(f"{blocked}. The frame times come from inside the game instead, without GPU times" +
            (". If the account was allowed to, that counts after you sign out of Windows and in again" if blocked == NO_RIGHT else ""))
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    # results\<build folder>\<session>: one per build, so a comparison never mixes two builds' files
    outs, parts = {}, {}   # variant -> folder, folder -> variants
    for v in variants:
        g = group_name(v["runner"])
        d = next((d for d in parts if d.parent.name.lower() == g.lower()), Path(a.out) / g / stamp)
        outs[v["name"]] = d
        parts.setdefault(d, []).append(v["name"])
    for d in parts:
        d.mkdir(parents=True)
    out = outs[variants[0]["name"]]
    results, per_variant = [], {v["name"]: [] for v in variants}
    halt = None   # why no more runs may start

    def save(reports: list[dict], finished: bool) -> dict:
        """Writes each build's summary.json. After every run, so a crash or a forced end doesn't cost the finished ones."""
        system = None
        for r in results:
            try:
                system = json.loads((Path(r["capture"]["run_dir"]) / "meta.json").read_text(encoding="utf-8")).get("system")
                break
            except (OSError, KeyError, TypeError, json.JSONDecodeError):
                continue
        sm = {"schema": "vi-bench.m0.bench/2", "kind": kind, "set": a.set, "scenes": getattr(a, "scenes", None), "created": stamp, "session": str(out), "finished": finished,
              "scenes_version": scenes_version(), "lab_settings": lab["applied"], "upscaler": lab["upscaler"], "gpus": lab["gpus"], "reports": reports,
              "variants": [{**v, "build": {k: infos[v["runner"]].get(k) for k in BUILD_KEYS}} for v in variants],
              "runs_done": sum(1 for r in results if r["status"] == "done"), "runs_planned": a.runs * len(variants),
              "clock_gap_pct": round(clock_gap([s for r in results if (s := r.get("gpu_state"))]), 1),
              "halted": halt, "system": system, "results": results,
              "per_variant": per_variant, "phases": phase_table(per_variant), "comparison": []}

        def write() -> None:
            for d, names in parts.items():
                if any(r["variant"] in names for r in results):
                    others = [{"group": o.parent.name, "session": str(o), "variants": ns} for o, ns in parts.items() if o != d]
                    try:
                        _write_json(d / "summary.json", analyze_m0.clean(build_part(sm, names, d, others)))
                    except OSError as e:   # the other builds' results, and the next try after the next run, still count
                        say(f"{d / 'summary.json'} couldn't be written: {e}")
        write()   # before comparing too: an error there must not cost the runs
        if len(variants) > 1:
            sm["comparison"] = compare(per_variant, variants[0]["name"])
            write()
        return sm

    order = [v for _ in range(a.runs) for v in variants]
    emit("plan", session=str(out), kind=kind, set=a.set, scenes=getattr(a, "scenes", None), runs=a.runs, total=len(order),
         variants=[{"name": v["name"], "runner": v["runner"], "build": infos[v["runner"]].get("name"),
                    "version": infos[v["runner"]].get("version"), "exact": infos[v["runner"]].get("exact")}
                   for v in variants])
    warn_gpu_now()
    for i, v in enumerate(order, 1):
        if stopping() or halt:
            break   # keep the runs that are done, start no more
        rec = recs[v["runner"]]
        for attempt in range(1, a.retries + 2):
            run_id = f"{stamp}-r{i:02d}-{v['name']}-a{attempt}"
            run_dir = outs[v["name"]] / run_id[len(stamp) + 1:]   # short: Windows stops at 260 characters
            say(f"run {i}/{len(order)} ({v['name']}), attempt {attempt}")
            emit("run_start", run_id=run_id, i=i, n=len(order), variant=v["name"], attempt=attempt)
            label = f"vi-bench · run {i}/{len(order)} · {v['name']}" + (f" · attempt {attempt}" if attempt > 1 else "")
            try:
                r = one_run(a, rec, v, run_id, run_dir, label)
            except Exception as e:  # noqa: BLE001 (one broken run must not cost the others)
                r = {"run_id": run_id, "session": str(run_dir), "status": "error", "reason": f"{type(e).__name__}: {e}"}
            r["attempt"], r["variant"] = attempt, v["name"]
            if r["status"] in ("saves_touched", "no_frames"):   # the next run would fail in the same way
                halt = r["reason"]
            elif stopping() and r["status"] != "done":
                r["status"], r["reason"] = "stopped", "stopped by the user" if STOP.is_set() else "the launcher was closed"
            r["settings_problems"] = settings_problems(family(rec), v, run_dir / "game.log")
            for p in r["settings_problems"]:
                say(f"{run_id}: {p}")
            results.append(r)
            say(f"{run_id}: {r['status']} {r.get('reason') or ''}")
            if r["status"] == "done":
                few = []
                try:
                    means = run_means(Path(r["capture"]["run_dir"]), a.trim, few)
                except (OSError, SystemExit, KeyError, ValueError) as e:
                    means = {}
                    r["status"], r["reason"] = "no_frame_data", f"capture has no usable frames: {e}"
                if few:
                    r["few_frames_scenes"] = sorted(set(few))
                    say(f"{run_id}: left out, under 10 frames: {', '.join(r['few_frames_scenes'])}")
                if still := standstills(means):
                    r["standstills"] = still
                    say(f"{run_id}: {standstill_text(still)}")
                rd = Path(r["capture"].get("run_dir") or "")
                made = generated_frames(rd) if means else None
                if made:
                    r["settings_problems"].append(made)
                    say(f"{run_id}: {made}")
                state = gpu_state(rd) if means else {}
                if state:
                    r["gpu_state"] = state
                if cpu := cpu_state(rd) if means else {}:
                    r["cpu_state"] = cpu
                if setup := _read_json(rd / "setup.json") if means else {}:
                    r["setup"] = setup
                r["drift_pct"] = scene_drift(rd, a.trim) if means else {}
                if moved := [f"{k} {x:+.0f} %" for k, x in r["drift_pct"].items() if abs(x) >= DRIFT_PCT]:
                    say(f"{run_id}: the GPU's load changed while measuring: {', '.join(moved)}")
                if capped := capped_scenes(rd, a.trim) if means else {}:
                    r["capped"] = capped
                    say(f"{run_id}: {cap_text([r]) or 'a scene that is left out looks capped'}")
                if waits := shader_waits(rd) if means else {}:
                    r["shader_waits"] = waits
                    say(f"{run_id}: {waits_text([r]) or 'a scene that is left out waited for shaders'}")
                if r["capture"].get("frames_from") == "game":
                    say(f"{run_id}: frame times from inside the game: no GPU times, and no frame-time log for PortWatch")
                if lost := r["capture"].get("lost_events"):
                    say(f"{run_id}: Windows dropped {lost} of PresentMon's events: frames may be missing from this run")
                skipped = [c.rsplit(".", 1)[0] for c in (r["capture"].get("failed_checks") or []) if c.endswith(".spot")]
                if skipped:
                    r["skipped_scenes"] = skipped
                    say(f"{run_id}: scenes skipped, no saved spot: {', '.join(skipped)}")
                failed = r["capture"].get("failed_checks") or []
                bad = invalid_scenes(failed)
                if bad:
                    means = {k: m for k, m in means.items() if not is_invalid(k, bad)}
                    r["invalid_scenes"] = bad
                    causes = [c for c in failed if c.rsplit(".", 1)[-1] in SCENE_CHECKS | EMPTY_CHECKS]
                    say(f"{run_id}: left out, a check failed: {', '.join(causes)}")
                busy = other_gpu(Path(r["capture"]["run_dir"])) if means else []
                if busy:
                    r["other_gpu"] = busy
                    say(f"{run_id}: other programs used the GPU while measuring: {', '.join(map(gpu_text, busy))}")
                if loud := other_cpu(rd) if means else []:
                    r["other_cpu"] = loud
                    say(f"{run_id}: other programs kept the CPU busy while measuring: {', '.join(map(cpu_text, loud))}")
                if touched := input_scenes(rd) if means else []:
                    r["input_scenes"] = touched
                    say(f"{run_id}: the keyboard or mouse was used while measuring: {', '.join(touched)}")
                unsteady = sorted({c.split(".", 1)[0] for c in failed if c.endswith(".steady")} - {"start"})
                if unsteady:
                    r["unsteady_scenes"] = unsteady
                    say(f"{run_id}: frame times weren't steady when measuring began: {', '.join(unsteady)}")
                if means:
                    per_variant[v["name"]].append(means)
                elif r["status"] == "done":
                    r["status"], r["reason"] = "no_frame_data", "no phase had enough frames"
                say(f"{run_id}: {r['status']} {r.get('reason') or ''}")
                try:   # as the report card works it out: all frames together
                    fps = report_values(rd, a.trim, lambda ph: (real_gameplay(ph) or a.set == "synthetic") and not is_invalid(ph, bad))["fps_avg"]
                except (OSError, ValueError, KeyError, SystemExit):
                    fps = None
                emit("run_end", run_id=run_id, i=i, n=len(order), variant=v["name"], status=r["status"],
                     reason=r.get("reason"), means=means, fps=fps)
                break
            emit("run_end", run_id=run_id, i=i, n=len(order), variant=v["name"], status=r["status"], reason=r.get("reason"))
            if r["status"] not in RETRIED:
                break  # scene or capture problems: retrying the same way won't help
            time.sleep(5)
        if any(per_variant.values()):
            try:
                save([], finished=False)
            except (OSError, ArithmeticError, ValueError) as e:
                say(f"the result so far couldn't be written: {e}")

    ok = sum(1 for r in results if r["status"] == "done")
    if ok == 0 and results:
        say("no run produced frame data: see each run's run.json, capture.err and game.log")
    keep = ok > 0 or not stopping()   # stopped before anything was measured: no result to list
    reports = []
    for v in variants if keep and a.set in CARD_SETS else []:
        d = outs[v["name"]]
        if not any(r["variant"] in parts[d] for r in results):
            continue   # ended before this build's turn
        try:
            reports.append(make_report(d, v, infos[v["runner"]], results, per_variant.get(v["name"]) or [], a, lab,
                                       first=v["name"] == parts[d][0]))
        except (OSError, ValueError, KeyError) as e:
            say(f"no report card for {v['name']}: {e}")
    for d in parts:
        with contextlib.suppress(OSError):
            d.rmdir()   # only if empty: no run of this build was started
    if keep:
        return out, save(reports, finished=True), results, per_variant
    return out, {"runs_done": ok, "runs_planned": a.runs * len(variants), "halted": halt, "reports": [], "phases": [],
                 "comparison": []}, results, per_variant


def print_table(summary: dict) -> None:
    say(f"{'variant':<10} {'phase':<34} {'runs':>4} {'fps':>6} {'gpu ms':>8} {'sd':>6} {'ft ms':>8} {'sd':>6} {'p99 ms':>7} {'hitch/min':>9} {'draws':>7}")
    for p in summary["phases"]:
        def f(m, w, d=2):
            return f"{p[m]:>{w}.{d}f}" if m in p else " " * (w - 1) + "-"
        say(f"{p['variant']:<10} {p['phase']:<34} {p['runs']:>4} {f('fps_avg', 6, 1)} {f('gpu_mean', 8)} {f('gpu_mean_sd', 6)} "
            f"{f('ft_mean', 8)} {f('ft_mean_sd', 6)} {f('ft_p99', 7)} {f('hitches', 9, 1)} {f('draws', 7, 0)}")
    for c in summary["comparison"]:
        if c["metric"] in ("gpu_mean", "ft_mean") and "diff" in c:
            say(f"{c['variant']} vs {c['baseline']} {c['phase']:<10} {c['metric']:<9} {c['diff']:+.3f} ms "
                f"[{c['ci95'][0]:+.3f}, {c['ci95'][1]:+.3f}] {c['verdict']}")


def cmd_run(a, variants: list[dict] | None = None, kind: str = "benchmark") -> int:
    variants = variants or parse_variants(a)
    lock = take_lock()
    if lock is None:
        return locked()
    try:
        PROGRESS.begin()
        clear_run_data()
        out, summary, results, per_variant = run_variants(a, variants, kind)
        return run_result(a, variants, out, summary, results)
    finally:
        PROGRESS.end(5, {"status": "crashed", "reason": "vi-bench ended with an error or Ctrl+C"})   # if it hasn't ended by itself
        release_lock(lock)


def run_result(a, variants: list[dict], out: Path, summary: dict, results: list[dict]) -> int:
    print_table(summary)
    ok, planned = summary["runs_done"], summary["runs_planned"]
    code = 0 if ok == planned else (4 if ok == 0 else 3)
    written = out / "summary.json"
    others = list(dict.fromkeys(str(p) for v in variants
                                if (p := Path(a.out) / group_name(v["runner"]) / out.name / "summary.json") != written and p.is_file()))
    status = "done" if code == 0 else "stopped" if stopping() else "failed" if code == 4 else "partial"
    failed = [r.get("reason") for r in results if r["status"] != "done" and r.get("reason")]
    return finish(code, status=status, reason=summary["halted"] or (failed[-1] if failed and code else None), halted=summary["halted"], summary=str(written) if written.is_file() else None, other_summaries=others, runs_done=ok, reports=summary["reports"],
                  verdicts=[{k: c[k] for k in ("variant", "phase", "metric", "verdict")} | ({"diff": c["diff"]} if "diff" in c else {})
                            for c in summary["comparison"] if c["metric"] in ("gpu_mean", "ft_mean", "fps_avg")])


# ---------------------------------------------------------------------------------------------
# PortWatch Lab report

CARD_SETS = ("quick", "medium", "long", "short", "report")   # the sets a PortWatch report can be made from
SET_CHOICES = (*CARD_SETS, "synthetic")


def gpu_names() -> list[str]:
    try:
        r = subprocess.run(["powershell", "-NoProfile", "-Command",
                            "(Get-CimInstance Win32_VideoController).Name"], capture_output=True, text=True, timeout=20)
        return [x.strip() for x in r.stdout.splitlines() if x.strip()]
    except (OSError, subprocess.SubprocessError):
        return []


def real_gpus(gpus: list[str]) -> list[str]:
    """Without the virtual adapters that remote desktops and headsets add; all of them when none has a maker's name."""
    return [g for g in gpus if re.search(r"nvidia|geforce|\bamd\b|radeon|\bintel\b", g, re.I)] or gpus


def upscaler_for(gpus: list[str]) -> str:
    """The Lab's upscaler for this PC: DLSS on NVIDIA, XeSS on Intel Arc, FSR otherwise (AMD)."""
    names = " ".join(gpus).lower()
    if "nvidia" in names or "geforce" in names or "rtx" in names:
        return "dlss"
    if "intel" in names and "arc" in names:
        return "xess"
    return "fsr"


def real_gameplay(phase: str) -> bool:
    """Phases that are the game as people play it: the crowd and traffic as the game makes them, or
    driving or walking. Not the empty or slow-motion phases (benchmark tools only). PortWatch numbers come from these."""
    return phase.partition(".")[2] in ("populated", "drive", "walk")


# what PortWatch asks of a frame-time log (its lab-hardware.js, LOG_RULE, 2026-12-16)
LOG_MIN_SECONDS, LOG_MIN_FRAMES = 60, 300
LOG_NOTE = " Frame-time log: the PresentMon recording, cut to these scenes."


def write_frame_log(runs: list[tuple[Path, list[str]]], trim: float, dest: Path) -> dict:
    """The PresentMon recording cut to the frames the report card counts (report_values), as PortWatch's optional
    frame-time log. Only whole rows are left out: the ones kept are PresentMon's own text. `runs`: each run's
    folder and its invalid scenes. Nothing is written when the log would be too short for PortWatch."""
    head, kept, ms = None, [], 0.0
    for run_dir, bad in runs:
        meta = json.loads((run_dir / "meta.json").read_text(encoding="utf-8"))
        tr = int(trim * meta["qpc_freq"])
        wins = [(t0 + tr, t1 - tr) for name, t0, t1 in analyze_m0.load_phases(run_dir)
                if real_gameplay(name) and not is_invalid(name, bad)]
        lines = (run_dir / "presentmon.csv").read_text(encoding="utf-8-sig", errors="replace").splitlines()
        if head is not None and lines[0] != head:
            raise ValueError("the runs' recordings have different columns")
        head = lines[0]
        cols = head.split(",")
        cq, cf = (cols.index(analyze_m0.pick(cols, c)) for c in (analyze_m0.QPC_COLS, analyze_m0.FRAME_COLS))
        chain = [cols.index(c) for c in ("ProcessID", "SwapChainAddress") if c in cols]
        rows = [(x, line) for line in lines[1:] if len(x := line.split(",")) == len(cols)]
        counts = Counter(tuple(x[i] for i in chain) for x, _ in rows)
        main = counts.most_common(1)[0][0] if counts else ()
        sel = []
        for x, line in rows:
            q, ft = analyze_m0.num(x[cq]), analyze_m0.num(x[cf])
            if (q is not None and ft is not None and ft > 0 and tuple(x[i] for i in chain) == main
                    and any(t0 <= q <= t1 for t0, t1 in wins)):
                sel.append((q, line))
                ms += ft
        kept += [line for _, line in sorted(sel, key=lambda s: s[0])]
    seconds = round(ms / 1000, 1)
    if seconds < LOG_MIN_SECONDS or len(kept) < LOG_MIN_FRAMES:
        return {"path": None, "frames": len(kept), "seconds": seconds,
                "reason": f"only {seconds:.0f} s of real gameplay: PortWatch takes logs from {LOG_MIN_SECONDS} s"}
    dest.write_text("\n".join([head, *kept]) + "\n", encoding="utf-8")
    return {"path": str(dest), "frames": len(kept), "seconds": seconds, "reason": None}


def frame_log(out: Path, done: list[dict], variant: str, first: bool, trim: float) -> dict:
    """The frame-time log of one variant's finished runs, in the session's folder."""
    runs = []
    for r in done:
        d = Path(r["capture"]["run_dir"])
        runs.append((d, r.get("invalid_scenes") or []))
    try:
        return write_frame_log(runs, trim, out / f"portwatch-log-{out.parent.name}{'' if first else '-' + variant}-{out.name}.csv")
    except (OSError, ValueError, KeyError, IndexError, SystemExit) as e:
        return {"path": None, "frames": 0, "seconds": 0, "reason": str(e)}


def cmd_framelog(a) -> int:
    """The frame-time log for a result from before vi-bench wrote one: next to its report card, and named in it."""
    out = find_session(Path(a.out), a.session)
    try:
        sm = normalize(read_result(out / "summary.json"))
    except (OSError, json.JSONDecodeError) as e:
        return finish(1, status="setup_error", reason=f"{a.session}: {e}")
    logs = []
    for p in sorted(out.glob("report*.json")):
        card = read_result(p)
        if not card.get("ok", True):
            continue
        first = p.name == "report.json"
        name = card.get("variant") or next(iter(sm.get("per_variant") or {}), "default")
        done = [r for r in sm.get("results", []) if r.get("variant") == name and r["status"] == "done"]
        log = frame_log(out, done, name, first, a.trim)
        card["frame_log"] = log
        note = (card.get("form") or {}).get("note")
        if log["path"] and note and LOG_NOTE not in note:
            card["form"]["note"] = note + LOG_NOTE
        _write_json(p, analyze_m0.clean(card))
        say(f"{name}: {log['path'] or log['reason']}")
        logs.append({"variant": name, **log})
    ok = any(x["path"] for x in logs)
    return finish(0 if ok else 1, status="ok" if ok else "no_log", session=str(out), logs=logs,
                  reason=None if ok else "; ".join(x["reason"] for x in logs) or "this result has no report card")


def report_values(run_dir: Path, trim: float, want=real_gameplay) -> dict:
    """Numbers over the phases `want` accepts, as the Lab works them out: average fps over all their
    frames, 1 % low as the mean of the slowest 1 % of frame times, the highest (mean of the fastest 1 %),
    and the memory peaks while they played."""
    meta = json.loads((run_dir / "meta.json").read_text(encoding="utf-8"))
    frames, _ = analyze_m0.load_frames(run_dir)
    tr = int(trim * meta["qpc_freq"])
    wins = [(name, t0 + tr, t1 - tr) for name, t0, t1 in analyze_m0.load_phases(run_dir) if want(name)]
    if not wins:
        raise ValueError("no real-gameplay scene in the capture")
    sel = [f for f in frames if any(t0 <= f[0] <= t1 for _, t0, t1 in wins)]
    if len(sel) < 30:
        raise ValueError(f"only {len(sel)} frames in the real-gameplay scenes")
    s = analyze_m0.stats(sel)
    ft = sorted(f[1] for f in sel)
    n1 = max(1, len(ft) // 100)
    out = {"frames": len(sel), "seconds": round(sum(f[1] for f in sel) / 1000, 1),
           "scenes": sorted({n for n, _, _ in wins}),
           "fps_avg": round(s["fps_avg"], 1), "fps_low1": round(s["fps_low1"], 1),
           "fps_high1": round(1000.0 / st.fmean(ft[:n1]), 1), "gpu_ms": round(s["gpu_mean"], 2)}
    ram, vram = [], []
    try:
        with (run_dir / "mem.csv").open(encoding="utf-8") as f:
            next(f)
            for line in f:
                q, r, v = (line.strip().split(",") + ["", "", ""])[:3]
                if q and any(t0 - tr <= int(q) <= t1 + tr for _, t0, t1 in wins):
                    if r:
                        ram.append(int(r))
                    if v:
                        vram.append(int(v))
    except (OSError, StopIteration, ValueError):
        pass
    out["ram_gb"] = round(max(ram) / 2**30, 1) if ram else None
    out["vram_gb"] = round(max(vram) / 2**30, 1) if vram else None
    return out


def cpu_name() -> str | None:
    try:
        r = subprocess.run(["powershell", "-NoProfile", "-Command", "(Get-CimInstance Win32_Processor).Name"],
                           capture_output=True, text=True, timeout=20)
        return " / ".join(x.strip() for x in r.stdout.splitlines() if x.strip()) or None
    except (OSError, subprocess.SubprocessError):
        return None


def settings_problems(fam: modules.Family | None, variant: dict, log: Path) -> list[str]:
    """What the runner's own log says about the settings the run asked for: refused ones, and a render or output
    resolution that isn't the Lab's. And DLSS that isn't there."""
    none = [builds.NO_DLSS] if variant.get("no_dlss") else []
    if not fam or not log.is_file():
        return none
    text = ANSI.sub("", log.read_text(encoding="utf-8", errors="replace"))
    asked, out = variant.get("env") or {}, none
    if "refused" in fam.log:
        extra = {k for k in variant.get("picture_env") or {} if k not in (variant.get("own_env") or {})}   # nothing PortWatch asks for
        if no := sorted({f"{m['var']}={m['value']}" for m in fam.log["refused"].finditer(text) if m["var"] in extra}):
            say(f"the build doesn't take {', '.join(no)}: its picture may differ from the other builds'")
        asked = {k: x for k, x in asked.items() if k not in extra}
        out += sorted({f"the build refused {m['var']}={m['value']}" for m in fam.log["refused"].finditer(text) if m["var"] in asked})
    if "render" in fam.log and variant.get("lab_env"):
        sizes = sorted({(m["render"], m["output"]) for m in fam.log["render"].finditer(text)})
        out += [f"it rendered {r} to {o}, not {LAB_RENDER[0]} to {LAB_RENDER[1]}" for r, o in sizes if (r, o) != LAB_RENDER]
    return out


LAB_RENDER = ("2560x1440", "3840x2160")


def lab_env(fam: modules.Family, upscaler: str, rt: str) -> tuple[dict, list[str]]:
    """PortWatch's rule for a report, in the family's variables, and the settings it has no way to make: 4K output
    from 1440p (Quality), no frame generation. SDR, so the screenshot needs no tone mapping; the runner's small fps
    overlay on screen; the highest frame cap."""
    return fam.env_for({"output": "3840x2160", "upscaling": "quality", "frame_generation": "off", "hdr": "off",
                        "overlay": "on", "frame_rate": "max", "upscaler": upscaler, "rt": rt})


# What NVIDIA recommends for the one mode vi-bench uses, Quality, on every RTX generation: its "Recommended" is K for DLAA,
# Quality and Balanced, M for Performance and L for Ultra Performance, and RTX 20 and 30 are better off with K in all
# of them (M and L need FP8, which those cards don't have). Another mode or a newer DLSS may need another one.
DLSS_PRESET = "K"


def picture_env(fam: modules.Family, upscaler: str) -> dict:
    """The same picture and DLSS model for every build, or two PCs with the same build and card differ: left to the
    build, one street took 30.4 ms of GPU time instead of 25.7 (2027-01-02). No sharpening, Reflex, depth of field,
    vignette or dark edges, and DLSS preset K. PortWatch doesn't ask for it, so what a build lacks is no fault."""
    return fam.env_for({"picture": "plain", **({"dlss_model": DLSS_PRESET} if upscaler == "dlss" else {})})[0]


SET_TEXT = {"quick": "quick check", "medium": "medium run", "long": "benchmark", "synthetic": "synthetic run",
            "short": "medium run", "report": "quick check"}


def form_version(info: dict) -> str:
    """The form's Version: the version, then the commit and build date (the exe's build id), the git commit,
    or the exe's hash."""
    version = info.get("version") or ""
    if info.get("commit"):
        return f"{version} ({info['commit']}{', built ' + info['built'][:10] if info.get('built') else ''})".strip()
    if info.get("git") and info["git"].get("commit"):
        return f"{version} ({info['git']['commit']})".strip()
    if info.get("exe_id"):
        return f"{version} (exe {info['exe_id'][:8]})".strip()
    return version


def make_report(out: Path, v: dict, info: dict, results: list, means: list, a, lab: dict, first: bool) -> dict:
    """The PortWatch result of one variant: real gameplay only (real_gameplay), averaged over its runs;
    the busy street's screenshot; memory peaks; minutes and crashes. Written after every run, any set.
    The form (PortWatch Lab, 2026-12-14) asks for build, PC, version, upscaler, RT, how far it got,
    time played, crashes, the #evidence link and notes: the numbers go into the notes."""
    mine = [r for r in results if r.get("variant") == v["name"]]
    done = [r for r in mine if r["status"] == "done"]
    crashes = sum(1 for r in mine if r["status"] in ("game_exited", "game_hung") or r.get("game_exit_code"))
    fam = modules.FAMILIES.get(info.get("family") or "")
    vals, errors = [], []
    for r in done:
        try:
            bad = r.get("invalid_scenes") or []
            vals.append(report_values(Path(r["capture"]["run_dir"]), a.trim,
                                      lambda ph, bad=bad: real_gameplay(ph) and not is_invalid(ph, bad)))
        except (OSError, ValueError, KeyError, SystemExit) as e:
            errors.append(str(e))
    path = out / ("report.json" if first else f"report-{v['name']}.json")
    card = {"schema": "vi-bench.report/3", "session": str(out), "created": out.name, "variant": v["name"],
            "set": a.set, "runs": len(done), "path": str(path)}
    if not vals:
        card |= {"ok": False, "reason": (errors[0] if errors else "no run finished") if done or not mine else
                 (mine[-1].get("reason") or mine[-1]["status"])}
        _write_json(path, analyze_m0.clean(card))
        return {"variant": v["name"], "path": str(path), "ok": False}

    def avg(k):
        return round(st.fmean(x[k] for x in vals), 1)

    def peak(k):
        xs = [x[k] for x in vals if x.get(k) is not None]
        return max(xs) if xs else None

    scenes = sorted({sc for x in vals for sc in x["scenes"]})
    recorder = "counted inside the game" if any(r["capture"].get("frames_from") == "game" for r in done) else "PresentMon"
    m = {"fps_avg": avg("fps_avg"), "fps_low1": avg("fps_low1"), "fps_high1": avg("fps_high1"),
         "gpu_ms": round(st.fmean(x["gpu_ms"] for x in vals), 2), "frames": sum(x["frames"] for x in vals),
         "seconds": round(sum(x["seconds"] for x in vals), 1), "ram_gb": peak("ram_gb"), "vram_gb": peak("vram_gb"),
         "runs": len(vals), "scenes": scenes}
    # the file is named after its scene: never one that a failed check left out, or a synthetic one
    pic = next((x for r in done for x in r["capture"].get("shots", [])
                if x.get("ok") and not Path(x["path"]).stem.startswith("synthetic_") and Path(x["path"]).stem not in (r.get("invalid_scenes") or [])), {})
    shot = Path(pic["path"]) if pic else None
    labinfo = info.get("lab") or {}
    pack_shot = None
    if shot and shot.is_file():
        tag = (labinfo.get("id") or folder_label(v["runner"]))[:NAME_MAX].strip(" .")
        pack_shot = out / f"portwatch-{tag}{'' if first else '-' + v['name']}-{out.name}.png"
        shutil.copy2(shot, pack_shot)
    size = (pic.get("width") or 0, pic.get("height") or 0)
    shot_ok = bool(pack_shot) and all(abs(got / want - 1) <= 0.03 for got, want in zip(size, (3840, 2160)))
    minutes = max(1, round(sum(r.get("game_s") or 0 for r in mine) / 60))
    version = form_version(info)
    missing = v.get("lab_missing") or []
    refused = sorted({p for r in done for p in r.get("settings_problems") or []})
    lab_ok = bool(v.get("lab_env")) and not missing and not refused and all(v["env"].get(k) == x for k, x in v["lab_env"].items())
    left_out, unsteady = ([SCENE_WORDS.get(x, x) for x in sorted({s.split(".")[0] for r in done for s in r.get(k) or []})]
                          for k in ("invalid_scenes", "unsteady_scenes"))
    cap = (fam.frame_cap if fam else 0) or 0
    at_cap = bool(cap) and m["fps_avg"] >= cap * 0.95
    rt = v.get("rt")
    up = lab["upscaler"] if lab["applied"] else None   # unknown: the build's own settings decide
    upscaler_text = {"dlss": "DLSS Quality", "fsr": "FSR Quality", "xess": "XeSS Ultra Quality"}.get(up, up)
    names = [SCENE_WORDS.get(x.split(".")[0], x.split(".")[0]) for x in scenes]
    runs_text = f" over {len(vals)} runs" if len(vals) > 1 else ""
    mem = ", ".join(t for t in (f"VRAM up to {m['vram_gb']} GB" if m["vram_gb"] else "",
                                f"RAM up to {m['ram_gb']} GB" if m["ram_gb"] else "") if t)
    note = (f"vi-bench {SET_TEXT.get(a.set, a.set)}, real gameplay only ({', '.join(names)}: full crowds and traffic, "
            f"no empty or slow-motion scenes){runs_text}: average {m['fps_avg']} fps, 1% low {m['fps_low1']} fps, "
            f"high {m['fps_high1']} fps ({m['frames']} frames, {recorder}). {mem + '. ' if mem else ''}"
            + (f"4K output from 1440p ({upscaler_text}), RT {rt or 'unknown'}, no frame generation, SDR." if lab["applied"] else
               f"Played at the build's own settings, RT {rt or 'as the build sets it'}."))
    if at_cap:
        note += f" The runner caps at {cap} fps, so the average is held at the cap."
    if crashes == 0 and minutes >= 10:
        note += f" No crash in {minutes} min."
    log = frame_log(out, done, v["name"], first, a.trim)
    if log["path"]:
        note += LOG_NOTE
    pc = " + ".join(x for x in [", ".join(real_gpus(lab["gpus"])), lab.get("cpu") or ""] if x)
    card |= {
        "ok": True, "lab_ready": lab_ok and shot_ok,
        "not_ready": (None if lab_ok and shot_ok else "own_settings" if not lab_ok and not missing and not refused else
                      "settings" if not lab_ok else "screenshot_size" if pack_shot else "no_screenshot"),
        "build": {k: info.get(k) for k in ("name", "version", "folder", "exe_id", "build_id", "exact", "git")},
        "lab_build": labinfo.get("id"), "lab_build_name": labinfo.get("name"), "lab_match": labinfo.get("match"),
        "form_url": f"{builds.LAB_REPORT_URL}/{labinfo['id']}" if labinfo.get("id") else builds.LAB_REPORT_URL,
        "gpus": lab["gpus"], "cpu": lab.get("cpu"), "env": v["env"],
        "form": {"build": labinfo.get("name"), "pc": pc, "version": version, "upscaler": up, "rt": rt,
                 # the benchmark proves "In the world"; the tester knows whether it is playable
                 "reached_measured": "world", "reached": "playable", "minutes": minutes, "crashes": crashes,
                 "note": note,
                 # no longer on the form (2026-12-14), kept for older readers
                 "fps_avg": m["fps_avg"], "fps_low": m["fps_low1"], "fps_max": m["fps_high1"],
                 "vram_gb": m["vram_gb"], "ram_gb": m["ram_gb"]},
        "measured": m, "screenshot": str(pack_shot) if pack_shot else None, "frame_log": log,
        "screenshot_rule": "3840x2160 in the world with the fps overlay: post it in #evidence on Discord, then paste the message link into the form",
        "warnings": ([] if lab_ok else ["Not played at the Lab's rule (own settings or a variable that changes them): "
                                        "fine to compare, but don't send it to PortWatch."])
                    + [f"Check the settings: {p}." for p in refused]
                    + ([f"vi-bench can't set this build's {', '.join(missing).replace('_', ' ')}."] if missing else [])
                    + ([f"Average fps is at the runner's {cap} fps cap."] if at_cap else [f"{t[0].upper()}{t[1:]}."] if (t := cap_text(done)) else [])
                    + ([] if pack_shot else ["There is no usable screenshot (none was taken, see capture.err, or a check of its scene failed), and PortWatch needs one."])
                    + ([f"The screenshot is {size[0]}x{size[1]}, PortWatch needs 3840x2160."] if pack_shot and not shot_ok else [])
                    + ([f"Left out, a check failed: {', '.join(left_out)}."] if left_out else [])
                    + ([f"Other programs used the GPU while measuring, so the fps may be too low: {', '.join(gpu_texts(done))}."] if gpu_texts(done) else [])
                    + ([f"Other programs kept the CPU busy while measuring, which can lower the 1 % low and cause stutters: {', '.join(t)}."] if (t := cpu_texts(done)) else [])
                    + ([f"Frame times weren't steady when measuring began: {', '.join(unsteady)}."] if unsteady else [])
                    + ([] if labinfo.get("id") else ["This build isn't matched to a PortWatch Lab build: pick it in the form."]),
    }
    _write_json(path, analyze_m0.clean(card))
    say(f"PortWatch result {v['name']}: {m['fps_avg']} fps average over {len(scenes)} real-gameplay scene(s), "
        f"1% low {m['fps_low1']}; screenshot {pack_shot or 'missing'}")
    return {"variant": v["name"], "path": str(path), "ok": True, "lab_ready": lab_ok and shot_ok, "fps_avg": m["fps_avg"],
            "fps_low": m["fps_low1"], "screenshot": str(pack_shot) if pack_shot else None}


SCENE_WORDS = {"highway_interchange": "highway interchange", "street_crowd": "busy street",
               "street_night_storm": "street at night in a storm", "city_drive": "city drive", "city_walk": "walk through the city", "fast_drive": "fast drive",
               "water": "on the water", "indoor_day": "indoor day",
               "indoor_night": "indoor night", "synthetic_action": "synthetic action",
               "synthetic_drive": "synthetic drive", "synthetic_crowd": "synthetic crowd", "synthetic_lights": "synthetic lights"}


def running() -> dict | None:
    """The progress of the benchmark that is running now. The process's age tells it from a stranger that got its id;
    an ended process still has one while the program that started it holds on to it, so the list is asked too."""
    now = _read_json(progress_file())
    if not now or "ended" in now or not now.get("born"):
        return None
    pid = now["pid"]
    return now if pid in procmem.process_names() and procmem.born(pid) == now["born"] else None


def cmd_status(a) -> int:
    """What the benchmark that runs now is doing, else how the last one ended."""
    if now := running():
        return finish(0, **{**now, "status": "stopping" if stop_file().exists() else "running"})
    last = _read_json(progress_file())
    if not last:
        return finish(0, status="idle", reason="no benchmark has run yet")
    if "ended" not in last:
        last |= {"status": "killed", "reason": "vi-bench was ended before the benchmark was; runs finished until then are in its results"}
    last["run_exit_code"] = last.pop("exit_code", None)
    return finish(0, **last)


def cmd_stop(a) -> int:
    """Asks the running benchmark to close the game and keep the finished runs."""
    now = running()
    if not now:
        return finish(1, status="idle", reason="no benchmark is running")
    try:
        stop_file().touch()
    except OSError as e:
        return finish(1, status="failed", reason=f"the benchmark couldn't be asked to stop: {e}")
    return finish(0, status="stopping", pid=now["pid"], session=now.get("session"))


def cmd_report(a) -> int:
    """One run of one build for a PortWatch report: the benchmark set (every scene)
    by default, `--set quick` for just the busy street."""
    a.plan, a.variant, a.own_settings = None, [], False
    a.runs = 1
    code = cmd_run(a, variants=[{"name": "report", "runner": str(Path(a.runner).resolve()), "env": {}}], kind="report")
    return code


# ---------------------------------------------------------------------------------------------
# builds, results (for the GUI and agents)

def cmd_detect(a) -> int:
    return finish(0, status="ok", build=builds.detect(a.folder, lab=not a.offline))


def cmd_game(a) -> int:
    """Where the game is. Found by itself on most PCs; --folder says it, for every build."""
    if a.folder and not launch.choose_game(Path(a.folder)):
        return finish(1, status="setup_error", reason=f"the game isn't in {a.folder}: choose the folder with the game's exe")
    found = launch.game_folder()
    return finish(0 if found else 1, status="ok" if found else "setup_error", game=str(found) if found else None,
                  reason=None if found else "the game wasn't found: say where it is with --folder")


def cmd_prepare(a) -> int:
    try:
        r = builds.prepare(a.folder)
    except (RuntimeError, OSError) as e:
        return finish(1, status="setup_error", reason=str(e))
    say(f"prepared {a.folder}: {len(r['installed'])} file(s) installed")
    return finish(0, status="ok", **r)


def cmd_unprepare(a) -> int:
    folder = Path(a.folder).resolve()
    if not folder.is_dir():
        return finish(1, status="setup_error", reason=f"{folder} does not exist")
    try:
        rec = builds.load_launch(folder)
    except (OSError, ValueError, KeyError):   # a broken record goes too
        rec = None
    exe = Path(rec["exe"]) if rec else builds.runner_exe(folder)
    refuse_running_games([str(exe)] if exe else [])
    try:
        r = builds.unprepare(folder)
    except OSError as e:
        return finish(1, status="setup_error", reason=f"not everything could be removed: {e}. Close programs that use the folder and try again")
    say(f"{folder}: {len(r['removed'])} item(s) removed")
    return finish(0, status="ok", **r)


def cmd_modules(a) -> int:
    """The build modules; --check validates them; --folder shows what a run of that build would set. The game
    isn't started."""
    if a.check:
        bad = modules.check()
        launchers.load(problems=bad)
        return finish(1 if bad else 0, status="invalid" if bad else "ok", problems=bad,
                      families=list(modules.FAMILIES), builds=list(modules.BUILDS))
    if a.folder:
        info = builds.detect(a.folder, lab=False, hash_exe=False)
        fam = modules.FAMILIES.get(info.get("family") or "")
        if not fam or not info.get("exe"):
            return finish(1, status="no_module", reason="; ".join(info.get("problems") or []))
        rec = builds.load_launch(Path(a.folder))
        fam = fam.for_build(info.get("module"))
        wanted, missing = lab_env(fam, upscaler_for(gpu_names()), a.rt or "on")
        out = {"family": fam.id, "title": fam.title, "exe": info["exe"], "build": info.get("module"), "launch": info["launch"],
               "data_folder_variable": fam.data_dir_env, "sets": wanted, "cannot_set": missing, "sets_for_the_same_picture": picture_env(fam, upscaler_for(gpu_names())),
               "not_read_by_this_exe": [k for k in wanted if not builds._reads(Path(info["exe"]), k.encode("ascii"))]}
        if rec:
            drop = {k.upper() for k in DEFAULT_UNSET}
            kept = build_defaults({k: v for k, v in rec["env"].items() if k.upper() not in drop}, fam)
            out["keeps"] = {k: v for k, v in kept.items() if fam.owns(k)}
        return finish(0, status="ok", **out)
    return finish(0, status="ok", families={f.id: {"title": f.title, "prefix": f.prefix} for f in modules.FAMILIES.values()},
                  builds=modules.BUILDS)


def cmd_scan(a) -> int:
    if a.launchers:
        return finish(0, status="ok", folders=builds.launcher_builds())
    if not a.folder:
        return finish(1, status="setup_error", reason="give --folder or --launchers")
    return finish(0, status="ok", folders=builds.scan(a.folder))


def read_result(p: Path) -> dict:
    """A summary or report card. Both name their files with full paths: in a results folder that was moved since, those
    lead to where it is now."""
    here = str(p.parent)

    def moved(x):
        if isinstance(x, dict):
            return {k: moved(v) for k, v in x.items()}
        if isinstance(x, list):
            return [moved(v) for v in x]
        return here + x[len(old):] if isinstance(x, str) and x.startswith(old) and x[len(old):][:1] in ("", "\\") else x

    d = json.loads(p.read_text(encoding="utf-8"))
    old = d.get("session")
    return moved(d) if old and old != here else d


def normalize(sm: dict) -> dict:
    """fps_avg from the mean frame time where a summary lacks it."""
    def fix(m: dict) -> dict:
        m = dict(m)
        if m.get("fps_avg") is None and m.get("ft_mean"):
            m["fps_avg"] = 1000.0 / m["ft_mean"]
        return m
    sm["per_variant"] = {v: [{k: fix(m) for k, m in run.items()} for run in runs]
                         for v, runs in (sm.get("per_variant") or {}).items()}
    if sm["per_variant"]:
        sm["phases"] = phase_table(sm["per_variant"])
    return sm


# Results are kept per build: <results>\<build folder name>\<session stamp>\<run folders>. A comparison of
# two builds is one result in each build's folder, with the same stamp.
BUILD_KEYS = ("name", "version", "exe_id", "build_id", "commit", "built", "exact", "exe_modified", "git", "family", "lab")
STAMP_RE = re.compile(r"\d{8}-\d{6}")


def folder_label(runner: str | Path) -> str:
    """The name a build's results are kept under: its folder's, see builds.own_folder."""
    src = builds.source_of(Path(runner))
    if src and src.get("group"):
        return src["group"]   # downloaded: builds\<lab id>\<tag>, every version of a build in one group
    return builds.own_folder(runner)


def group_name(runner: str | None) -> str:
    name = folder_label(runner) if runner else ""
    return re.sub(r'[<>:"/\\|?*]', "_", name)[:60].strip(" .") or "other builds"


def session_dirs(root: Path) -> list[Path]:
    """Every session folder, newest first (by stamp, across builds)."""
    if not root.is_dir():
        return []
    found = [d for g in root.iterdir() if g.is_dir() and not STAMP_RE.fullmatch(g.name)
             for d in g.iterdir() if d.is_dir() and STAMP_RE.fullmatch(d.name)]
    found += [d for d in root.iterdir() if d.is_dir() and STAMP_RE.fullmatch(d.name)]   # the oldest layout
    return sorted(found, key=lambda d: d.name, reverse=True)


def find_session(root: Path, name: str, variant: str = "") -> Path:
    """The folder of SESSION or BUILD/SESSION. A comparison of two builds has one per build: `variant` tells which."""
    p = Path(name)
    if p.is_absolute():
        return p
    hits = [d for d in session_dirs(root) if d.name == name]
    if len(hits) > 1 and variant:
        hits = [d for d in hits if variant in session_variants(d)] or hits
    if len(hits) > 1:
        raise SystemExit(finish(1, status="setup_error", reason=f"{name}: several builds have this result, say which: "
                                + ", ".join(f"{d.parent.name}/{d.name}" for d in hits)))
    return hits[0] if hits else root / name


def session_variants(d: Path) -> list[str]:
    try:
        return [v.get("name") for v in json.loads((d / "summary.json").read_text(encoding="utf-8")).get("variants") or []]
    except (OSError, json.JSONDecodeError, AttributeError):
        return []


def session_runner(d: Path) -> str | None:
    """The (first) build a session ran: from its summary, else from a run's launch.json (oldest results)."""
    try:
        v = (json.loads((d / "summary.json").read_text(encoding="utf-8")).get("variants") or [{}])[0]
        if v.get("runner"):
            return v["runner"]
    except (OSError, json.JSONDecodeError, IndexError, AttributeError):
        pass
    for lj in sorted(d.glob("*/launch.json")):
        try:
            cmd = json.loads(lj.read_text(encoding="utf-8")).get("command_line") or ""
        except (OSError, json.JSONDecodeError):
            continue
        m = re.match(r'\s*"([^"]+)"|\s*(\S+)', cmd)
        if m:
            return str(Path(m.group(1) or m.group(2)).parent)
    return None


def load_summary(ref: str, root: Path, variant: str = "") -> dict:
    p = find_session(root, ref, variant)
    if p.is_dir():
        p = p / "summary.json"
    return normalize(read_result(p))


def session_view(sm: dict, folder: Path) -> dict:
    """A compact view of one result for the GUI's list."""
    variants = sm.get("variants") or []
    # report cards: one per variant (report.json for the first, report-<variant>.json for the others)
    reports = []
    for f in sorted(folder.glob("report*.json"), key=lambda f: (f.name != "report.json", f.name)):
        try:
            r = read_result(f)
        except (OSError, json.JSONDecodeError):
            continue
        form = r.get("form") or {}
        reports.append({"variant": r.get("variant") or (variants[0].get("name") if variants else "report"),
                        "path": str(f), "ok": r.get("ok", True), "lab_ready": r.get("lab_ready", True),
                        "fps_avg": form.get("fps_avg"), "fps_low": form.get("fps_low"),
                        "screenshot": r.get("screenshot"), "lab_build": r.get("lab_build")})
    rep = next((r for r in reports if r["ok"]), None)
    ok, planned = sm.get("runs_done", 0), sm.get("runs_planned", 0)
    results = sm.get("results", [])
    first_runner = None if any(v.get("runner") for v in variants) else session_runner(folder)

    def view(v: dict) -> dict:
        b = v.get("build") or {}
        exact = b.get("exact") or (builds.build_identity(b.get("version"), b.get("build_id"), b.get("exe_id"),
                                                         b.get("exe_modified"))["exact"] if b else None)
        runner = v.get("runner") or first_runner
        label = builds.own_folder(runner) if runner else None
        name = b.get("name")
        if name and name.lower() in builds.GENERIC_DIRS:   # an older result, named after a folder like "native"
            name = label or name
        return {"name": v.get("name"), "runner": runner, "folder": label, "group": group_name(runner),
                "build": name, "version": b.get("version"), "exact": exact or None}
    return {
        "session": folder.name, "path": str(folder), "created": sm.get("created") or folder.name,
        "kind": sm.get("kind", "benchmark"), "set": sm.get("set"),
        "variants": [view(v) for v in variants],
        "runs_done": ok, "runs_planned": planned, "halted": sm.get("halted"),
        "status": "unfinished" if sm.get("finished") is False else "done" if ok and ok == planned else ("failed" if not ok else "partial"),
        "phases": [{k: ph.get(k) for k in ("variant", "phase", "runs", "fps_avg", "fps_avg_sd_pct", "gpu_mean",
                                           "gpu_mean_sd_pct", "fps_low1", "ft_p99", "hitches", *STUTTER_KEYS)}
                   for ph in sm.get("phases", [])],
        "verdicts": [{k: c.get(k) for k in ("variant", "baseline", "phase", "metric", "diff", "diff_pct", "ci95", "verdict")}
                     for c in sm.get("comparison", []) if c.get("metric") in ("fps_avg", "gpu_mean", "fps_low1")
                     and c.get("baseline") in [v.get("name") for v in variants]],   # not against another build: that is Compare's
        "with": [w["group"] for w in sm.get("with") or []],
        "skipped": sorted({x for r in sm.get("results", []) for x in (r.get("skipped_scenes") or
                           [c.rsplit(".", 1)[0] for c in ((r.get("capture") or {}).get("failed_checks") or []) if c.endswith(".spot")])}),
        **{k: sorted({x.split(".", 1)[0] for r in sm.get("results", []) for x in r.get(f"{k}_scenes") or []})
           for k in ("invalid", "unsteady", "few_frames", "input")},
        "capped": cap_text(results), "shader_waits": waits_text(results),
        "standstills": max((s for r in results if (s := r.get("standstills"))), key=lambda s: s["count"], default=None),
        "clock_gap_pct": sm.get("clock_gap_pct"),
        "other_gpu": gpu_texts(results), "other_cpu": cpu_texts(results), "hot": hot_scenes(results),
        "settings_problems": sorted({p for r in results for p in r.get("settings_problems") or []}),
        "in_game_frames": any((r.get("capture") or {}).get("frames_from") == "game" for r in sm.get("results", []) if r.get("status") == "done"),
        "shader_memory_mib": min((m for v in variants if (m := v.get("shader_memory_mib"))), default=None),
        "report": rep, "reports": reports, "lab_settings": sm.get("lab_settings"),
    }


def cmd_sessions(a) -> int:
    root = Path(a.out)
    out = []
    for d in session_dirs(root):
        try:
            view = session_view(normalize(read_result(d / "summary.json")), d)
        except (OSError, json.JSONDecodeError, KeyError, TypeError):
            continue
        # the build folder the result is kept under
        named = d.parent != root and d.parent.name.lower() not in builds.GENERIC_DIRS   # older results can be under "native"
        view["group"] = d.parent.name if named else group_name(session_runner(d))
        out.append(view)
        if len(out) >= a.limit:
            break
    return finish(0, status="ok", root=str(root), sessions=out)


def known_problems(sm: dict, runs: list[dict]) -> list[str]:
    """What a session already knows against the numbers of one of its variants (`runs`: that variant's results)."""
    def scenes(key: str) -> str:
        return ", ".join(sorted({SCENE_WORDS.get(s, s) for r in runs for x in r.get(key) or [] for s in [x.split(".", 1)[0]]}))

    out = [f"check the settings: {p}" for p in sorted({p for r in runs for p in r.get("settings_problems") or []})]
    if x := scenes("invalid_scenes"):
        out.append(f"left out in at least one run, a check failed: {x}")
    if x := scenes("unsteady_scenes"):
        out.append(f"frame times weren't steady when measuring began: {x}")
    if x := scenes("input_scenes"):
        out.append(f"the keyboard or mouse was used in at least one run: {x}")
    if x := scenes("few_frames_scenes"):
        out.append(f"left out in at least one run, under 10 frames: {x}")
    out += [standstill_text(s) for r in runs if (s := r.get("standstills"))][:1]
    out += [t for t in (cap_text(runs), waits_text(runs)) if t]
    moved = {SCENE_WORDS.get(s, s) for r in runs for ph, x in (r.get("drift_pct") or {}).items() if abs(x) >= DRIFT_PCT for s in [ph.split(".", 1)[0]]}
    if moved:
        out.append(f"the GPU's load changed by {DRIFT_PCT:.0f} % or more while measuring in at least one run: {', '.join(sorted(moved))}")
    if sm.get("halted"):
        out.append(f"the session ended early: {sm['halted']}")
    elif sm.get("finished") is False:
        out.append("the session wasn't finished")
    if failed := sum(r.get("status") != "done" for r in runs):
        out.append(f"{failed} of its {len(runs)} attempts failed")
    return out


def cmd_compare(a) -> int:
    """Two results against each other: SESSION[:VARIANT] each (a session's first variant by default)."""
    root = Path(a.out)
    sides, facts, versions, others, loud, clocks, known, runs = {}, {}, {}, {}, {}, {}, {}, {}
    for tag, ref in (("A", a.a), ("B", a.b)):
        sess, _, var = ref.partition(":") if not Path(ref).is_absolute() else (ref, "", "")
        if Path(ref).is_absolute() and ":" in Path(ref).name:
            sess, _, var = ref.rpartition(":")
        try:
            sm = load_summary(sess, root, var)
        except (OSError, json.JSONDecodeError) as e:
            return finish(1, status="setup_error", reason=f"{ref}: {e}")
        pv = sm.get("per_variant") or {}
        var = var or next(iter(pv), "")
        if var not in pv:
            return finish(1, status="setup_error", reason=f"{ref}: no variant {var!r} (has {list(pv)})")
        vr = next((v for v in sm.get("variants", []) if v.get("name") == var), {})
        b = vr.get("build") or {}
        cards = (sm.get("system") or {}).get("gpus") or []
        drivers = sorted({g.get("DriverVersion") or "" for g in (cards if isinstance(cards, list) else [cards])} - {""})
        own = sm.get("lab_settings") is False
        # older results name an RT for the build's own settings that was never set
        facts[tag] = {"ray tracing": None if own and "rt_env" not in vr else vr.get("rt"), "upscaler": None if own else sm.get("upscaler"), "GPU": ", ".join(sm.get("gpus") or []),
                      "DLSS preset": None if own or sm.get("upscaler") != "dlss" else
                      next((str(x).upper() for k, x in (vr.get("env") or {}).items() if k.upper().endswith("_DLSS_PRESET")), "the build's choice"),
                      "GPU driver": ", ".join(drivers), "shader memory in the NVIDIA driver": f"{m} MB" if (m := vr.get("shader_memory_mib")) else None,
                      "settings": None if sm.get("lab_settings") is None else "the Lab's" if sm["lab_settings"] else "the build's own"}
        mine = runs[tag] = [r for r in sm.get("results", []) if r.get("variant") == var]
        others[tag], loud[tag] = gpu_texts(mine), cpu_texts(mine)
        known[tag] = known_problems(sm, mine)
        versions[tag] = sm.get("scenes_version") or 1
        clocks[tag] = {}
        for r in sm.get("results", []):
            for ph, s in (r.get("gpu_state") or {}).items() if r.get("variant") == var else ():
                clocks[tag].setdefault(ph, []).append(s["clock_mhz"])
        label = f"{Path(sess).name}:{var}"
        sides[tag] = {"label": label, "runs": pv[var], "build": b.get("name"), "version": b.get("version"),
                      "set": sm.get("set"), "kind": sm.get("kind", "benchmark")}
    per = {"A": sides["A"]["runs"], "B": sides["B"]["runs"]}
    names = {"A": sides["A"]["label"], "B": sides["B"]["label"]}
    rows = compare(per, "A", names)
    table = phase_table({names["A"]: per["A"], names["B"]: per["B"]})
    warn = []
    if sides["A"]["set"] != sides["B"]["set"]:
        warn.append(f"different scene sets ({sides['A']['set']} vs {sides['B']['set']}): only shared scenes compare")
    if versions["A"] != versions["B"]:
        warn.append(f"the scenes changed in between (version {versions['A']} vs {versions['B']}): some scenes differ, and averages don't compare")
    if differ := setup_differences(runs["A"], runs["B"]):
        warn.append(f"played differently, so these don't compare: {', '.join(differ)}")
    warn += [f"{sides[t]['label']}: {p}" for t, ps in known.items() for p in ps]
    warn += [f"other programs used the GPU during {sides[t]['label']}: {', '.join(o)}" for t, o in others.items() if o]
    warn += [f"other programs kept the CPU busy during {sides[t]['label']}: {', '.join(o)}" for t, o in loud.items() if o]
    warn += [f"different {k}: {x} vs {facts['B'][k]}" for k, x in facts["A"].items() if x and facts["B"][k] and x != facts["B"][k]]
    shared = clocks["A"].keys() & clocks["B"].keys()
    if shared:
        x, y = (st.fmean(st.fmean(clocks[t][p]) for p in shared) for t in "AB")
        if abs(y / x - 1) > 0.02:
            warn.append(f"the GPU ran at different clocks ({x:.0f} vs {y:.0f} MHz on average): part of the difference is the card's, not the build's")
    return finish(0, status="ok", a={k: v for k, v in sides["A"].items() if k != "runs"},
                  b={k: v for k, v in sides["B"].items() if k != "runs"}, phases=table, comparison=rows, warnings=warn)


# ---------------------------------------------------------------------------------------------
# explore: the game in the world for the user to pick spots (on a copy of vi-bench's save, never the
# user's saves), left running; savespot saves the current place without keys

def with_lock(command, wait_s: float = 0):
    """explore, savespot and prepare write into the build: never while a benchmark runs.
    `wait_s`: for short commands, which the launcher can start for several builds at once."""
    def run(a) -> int:
        until = time.monotonic() + wait_s
        while (lock := take_lock()) is None and time.monotonic() < until:
            time.sleep(0.2)
        if lock is None:
            return locked()
        try:
            return command(a)
        finally:
            release_lock(lock)
    return run


def explore(a) -> int:
    runner = Path(a.runner)
    rec = load_launch(runner)
    refuse_running_games([rec["exe"]])
    install(runner)
    sdst = runner / "scripts" / "vibench_m0.luau"
    sdst.write_text(SCRIPT_SRC.read_text(encoding="utf-8"), encoding="utf-8")  # no tokens
    session = STATE / "explore-session"
    shutil.rmtree(session, ignore_errors=True)
    session.mkdir(parents=True)
    for old in (STATE / "run-data").glob("explore-*"):
        if old.is_dir():
            drop_run_data(old.name)  # an earlier explore's copy (fails quietly while in use)
    run_id = "explore-" + datetime.now().strftime("%Y%m%d-%H%M%S")
    data_key, _ = recorded_data_dir(rec)
    data = fresh_data_dir(run_id)
    drop = {k.upper() for k in DEFAULT_UNSET}
    env = {k: v for k, v in rec["env"].items() if k.upper() not in drop}
    env = game_env(env, data_key, data, {"VIBENCH_SESSION": str(session), "VIBENCH_LABEL": "vi-bench · explore",
                                         "VIBENCH_SETTLE_S": "0", "VIBENCH_KEEPAWAKE_S": "0",   # the user holds the camera
                                         **(f.agent_env() if (f := family(rec)) else {})})
    log = (session / "game.log").open("wb")
    proc = subprocess.Popen(rec["command_line"], executable=launch.exe_to_start(rec), cwd=rec["cwd"], env=env, stdin=subprocess.DEVNULL, stdout=log,
                            stderr=subprocess.STDOUT,
                            creationflags=subprocess.DETACHED_PROCESS | subprocess.CREATE_NEW_PROCESS_GROUP)
    say(f"explore: started pid {proc.pid}, data copy {data}")
    t0 = time.monotonic()
    while time.monotonic() - t0 < a.world_timeout:
        ag = read_agent(session)
        if ag.get("state") == "world_ready":
            say(f"explore: in the world after {time.monotonic() - t0:.0f} s; the game stays open")
            return finish(0, status="world_ready", pid=proc.pid, data_dir=str(data))
        if ag.get("state") == "gave_up" or game_over(proc):
            return finish(4, status="failed", reason=ag.get("note") or f"exit code {proc.returncode}")
        time.sleep(1)
    return finish(4, status="world_timeout", pid=proc.pid)


def savespot(a) -> int:
    runner = Path(a.runner)
    sdst = runner / "scripts" / "vibench_m0.luau"
    stamp = datetime.now().strftime("%Y%m%d%H%M%S")
    tok = f"{a.kind}:{a.label}:{stamp}" if a.label else f"{a.kind}:{stamp}"
    src = sdst.read_text(encoding="utf-8")
    out, n = re.subn(r'^local SAVESPOT_TOKEN: string\? = [^\r\n]*?(?=\s*-- vibench:savespot)',
                     f'local SAVESPOT_TOKEN: string? = "{tok}"', src, count=1, flags=re.M)
    if n != 1:
        return finish(1, status="setup_error", reason="no SAVESPOT_TOKEN line in the installed script")
    vlog = builds.host_log(runner)
    start = vlog.stat().st_size if vlog.exists() else 0
    sdst.write_text(out, encoding="utf-8")
    t0 = time.monotonic()
    while time.monotonic() - t0 < 20:
        time.sleep(1)
        try:
            with vlog.open("rb") as f:
                f.seek(start)
                new = f.read().decode("utf-8", "replace")
        except OSError:
            continue
        for line in new.splitlines():
            if "SPOT " in line or "spot not saved" in line or "savespot:" in line:
                say(line.strip())
                if "SPOT " in line:
                    time.sleep(1.0)   # the script writes its storage right after the log line
                    remember_spots(runner, force=True)
                return finish(0 if "SPOT " in line else 1, status="saved" if "SPOT " in line else "not_saved",
                              token=tok, line=line.strip())
    return finish(1, status="no_answer", token=tok, reason=f"no SPOT line in {vlog.name} within 20 s (script reloaded?)")


def cmd_shader_memory(a) -> int:
    return (with_lock(shader_memory, 5) if a.set or a.reset else shader_memory)(a)


def shader_memory(a) -> int:
    names = game_exes(Path(load_launch(Path(a.folder))["exe"]))
    if (now := nvheap.read(names)) is None:
        return finish(1, status="setup_error", reason="no NVIDIA driver answers here")
    why = None
    if a.set or a.reset:
        why = admin.ask(names, None if a.reset else nvheap.WANTED_MIB)["shader_memory"]
        now = nvheap.read(names) or now
    return finish(1 if why else 0, status="failed" if why else "ok", reason=why, shader_memory_mib=now)


class Arguments(argparse.ArgumentParser):
    """Wrong arguments end like every other setup error: with a JSON line."""

    def error(self, message: str):
        self.print_usage(sys.stderr)
        raise bad_setup(f"{self.prog}: {message}")


def main() -> int:
    ap = Arguments(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--events", action="store_true", help="JSON-lines progress on stdout (for the GUI)")
    sub = ap.add_subparsers(dest="cmd", required=True)
    def run_args(s):
        s.add_argument("--presentmon", default=str(PRESENTMON_DEFAULT))
        s.add_argument("--compile-timeout", type=float, default=1200,
                       help="seconds to wait in the world for a runner that reports pipeline compiling (VODKA, LarpCity) to finish")
        s.add_argument("--settle", type=float, default=3, help="seconds in the world before the scene starts")
        s.add_argument("--world-timeout", type=float, default=1800, help="seconds to reach the world (first compile is slow)")
        s.add_argument("--retries", type=int, default=2, help="extra attempts when the game crashes at start")
        s.add_argument("--trim", type=float, default=0.5)
        s.add_argument("--keep-data", action="store_true", help="keep each run's data folder")
        s.add_argument("--unset", action="append", default=[], help="a recorded variable to leave out (besides <PREFIX>_INPUT_SCRIPT, <PREFIX>_SETTINGS_SCRIPT)")
        s.add_argument("--out", default=str(SESSIONS_DEFAULT))
        s.add_argument("--rt", choices=("on", "off"), help="ray tracing (default: on for every build, so results compare)")
        s.add_argument("--keep-shader-memory", action="store_true",
                       help="leave the NVIDIA driver's shader memory as it is (default: 2 GB for every build, Windows asks once per program)")
        s.add_argument("--mute", action="store_true", help="mute the game in the Windows volume mixer during the runs (it does the same work)")

    sub.add_parser("status", help="what the running benchmark is doing, or how the last one ended")
    sub.add_parser("stop", help="stop the running benchmark: closes the game, keeps the finished runs")
    s = sub.add_parser("report", help="one run for a PortWatch Lab report (screenshot, fps, memory)")
    s.add_argument("--runner", required=True)
    s.add_argument("--set", choices=CARD_SETS, default="long",
                   help="long (default: every scene) or quick (the busy street only)")
    run_args(s)
    s = sub.add_parser("detect", help="what a build folder is and what it still needs")
    s.add_argument("--folder", required=True)
    s.add_argument("--offline", action="store_true", help="don't look the build up in PortWatch's list (cached list only)")
    s = sub.add_parser("game", help="where the game is on this PC; --folder says it once for every build")
    s.add_argument("--folder")
    s = sub.add_parser("prepare", help="install the agent and the scene script into a build folder")
    s.add_argument("--folder", required=True)
    s = sub.add_parser("unprepare", help="take out of a build folder what prepare put there")
    s.add_argument("--folder", required=True)
    s = sub.add_parser("shader-memory", help="a build's shader memory in the NVIDIA driver; Windows asks before a change")
    s.add_argument("--folder", required=True)
    s.add_argument("--set", action="store_true", help="give it the 2 GB every run uses")
    s.add_argument("--reset", action="store_true", help="back to the driver's own value")
    s = sub.add_parser("modules", help="the build modules: list, --check, or what one would do for --folder")
    s.add_argument("--check", action="store_true", help="validate every module file")
    s.add_argument("--folder", help="show what is recognised in a build folder and what a run would set")
    s.add_argument("--rt", choices=("on", "off"))
    s = sub.add_parser("scan", help="build folders in a folder")
    s.add_argument("--folder")
    s.add_argument("--launchers", action="store_true", help="the builds other launchers have installed on this PC")
    s = sub.add_parser("sessions", help="past results, newest first")
    s.add_argument("--out", default=str(SESSIONS_DEFAULT))
    s.add_argument("--limit", type=int, default=200)
    s = sub.add_parser("framelog", help="write the PortWatch frame-time log of an older result")
    s.add_argument("session", help="a session's name or folder")
    s.add_argument("--out", default=str(SESSIONS_DEFAULT))
    s.add_argument("--trim", type=float, default=0.5)
    s = sub.add_parser("stutters", help="a result's stutters per scene (adds them to older results)")
    s.add_argument("session", help="a session's name or folder")
    s.add_argument("--out", default=str(SESSIONS_DEFAULT))
    s.add_argument("--trim", type=float, default=0.5)
    s = sub.add_parser("compare", help="two results against each other")
    s.add_argument("a", help="SESSION[:VARIANT], the baseline")
    s.add_argument("b", help="SESSION[:VARIANT]")
    s.add_argument("--out", default=str(SESSIONS_DEFAULT))

    s = sub.add_parser("run")
    s.add_argument("--runner")
    s.add_argument("--plan", help="a JSON plan: {set, runs, variants: [{name, runner, env}]}")
    s.add_argument("--variant", action="append", default=[], help="NAME[:K=V,K=V]; the first is the baseline")
    s.add_argument("--runs", type=int, default=3, help="runs per variant (default 3)")
    s.add_argument("--own-settings", action="store_true",
                   help="play at the build's own settings instead of the PortWatch Lab's (4K from 1440p, no frame generation, SDR, fps overlay)")
    s.add_argument("--set", choices=SET_CHOICES, default="medium",
                   help="scene set: quick (the busy street, about 2 min a run), medium (the most telling scenes, about 5.5 min), "
                        "long (every scene: the benchmark and PortWatch run, about 7 min), or synthetic (four scenes built at sea, the same "
                        "in every run, about 9 min; never part of a PortWatch report)")
    run_args(s)
    s = sub.add_parser("explore", help="start the game in the world on vi-bench's save and leave it open")
    s.add_argument("--runner", required=True)
    s.add_argument("--world-timeout", type=float, default=1800)
    s = sub.add_parser("savespot", help="save the current place in a running game as a spot")
    s.add_argument("--runner", required=True)
    s.add_argument("kind", choices=("busyadd", "boat", "indoor", "fastroad"))
    s.add_argument("--label", help="a word for a busy view (letters and _)")
    a = ap.parse_args()
    global EVENTS
    EVENTS = a.events
    if EVENTS and a.cmd in ("run", "report"):
        watch_stdin()
    return {"run": cmd_run, "explore": with_lock(explore),
            "savespot": with_lock(savespot), "report": cmd_report, "status": cmd_status, "stop": cmd_stop, "detect": cmd_detect, "game": cmd_game, "prepare": with_lock(cmd_prepare, 5), "unprepare": with_lock(cmd_unprepare, 5), "shader-memory": cmd_shader_memory,
            "scan": cmd_scan, "modules": cmd_modules, "sessions": cmd_sessions, "framelog": cmd_framelog, "stutters": cmd_stutters, "compare": cmd_compare}[a.cmd](a)


if __name__ == "__main__":
    sys.exit(main())
