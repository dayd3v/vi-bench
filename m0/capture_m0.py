"""vi-bench M0 capture helper (Windows, Python 3.11, standard library only).

Starts PresentMon for the game's process, watches the scene script's storage file for markers,
stamps each new marker with QueryPerformanceCounter (the clock PresentMon's --qpc_time uses) and
stops when the script reports "done" or "abort". Optionally samples GPU clock and temperature
with nvidia-smi (NVIDIA only; skipped elsewhere).

PresentMon needs an account in "Performance Log Users" or an administrator. Without it, or when another program's
event trace blocks it, the frame times come from inside the game (--game-frames, written by the agent plugin): the
same frames, but no GPU times. --in-game doesn't start PresentMon at all. One line in PowerShell:

    python capture_m0.py --presentmon C:\\tools\\PresentMon-x64.exe --process vodka.exe --storage "<runner folder>\\scripts\\.data\\vibench_m0.json" --label default

The game must have been started by vi-bench (`bench.py explore`): in any other the scene script does nothing.
Then press Ctrl+F8 in the game, or pass --start to start the run without keys (for agents).
One run folder is written under runs\\.

Output for scripts and agents: progress goes to stderr; the last line on stdout is one JSON object,
{"status", "exit_code", "run_dir", "failed_checks", "markers", "shots"}. Lines on stderr that start with
"@ev " are JSON events (markers, screenshots) for bench.py, which passes them on to the GUI.

With --pid, the game's RAM (private working set) and VRAM (dedicated GPU memory) are sampled every second
into mem.csv. With --shot-exe, a "shot" marker from the script (report set) takes a screenshot of the game's
monitor into shots\\<scene>.png. Exit codes:
  0 done   1 setup error   2 aborted in the game   3 the run never began (script not loaded,
  syntax error in the log, or the player not in the world)   4 PresentMon or the game exited
  5 time-out   6 the scene script was stopped   7 PresentMon records no frames   130 stopped with Ctrl+C
"""

from __future__ import annotations

import argparse
import csv
import ctypes
import json
import os
import platform
import shutil
import signal
import subprocess
import sys
import threading
import re
import time
from datetime import datetime, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import procmem  # noqa: E402
from builds import host_log  # noqa: E402

_k32 = ctypes.windll.kernel32


def qpc() -> int:
    v = ctypes.c_longlong()
    _k32.QueryPerformanceCounter(ctypes.byref(v))
    return v.value


def qpc_freq() -> int:
    v = ctypes.c_longlong()
    _k32.QueryPerformanceFrequency(ctypes.byref(v))
    return v.value


def read_shared(path: Path) -> str:
    """Read a file without blocking a writer that replaces it.

    VISE saves storage by writing a temp file and renaming it over the old one. Python's open()
    on Windows does not share delete access, so a rename that lands while we read fails and VISE
    silently drops that write (lost markers, a 'done' that never arrives). Opening with
    FILE_SHARE_READ|WRITE|DELETE lets the rename go through.
    """
    if os.name != "nt":
        return path.read_text(encoding="utf-8")
    import msvcrt
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.CreateFileW.restype = ctypes.c_void_p
    k32.CreateFileW.argtypes = [ctypes.c_wchar_p, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p,
                                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_void_p]
    h = k32.CreateFileW(str(path), 0x80000000, 0x7, None, 3, 0x80, None)  # GENERIC_READ, share all, OPEN_EXISTING
    if h in (None, ctypes.c_void_p(-1).value):
        raise OSError(ctypes.get_last_error(), "CreateFileW failed", str(path))
    fd = msvcrt.open_osfhandle(h, os.O_RDONLY)
    with open(fd, "r", encoding="utf-8") as f:
        return f.read()


def read_json(path: Path) -> dict | None:
    for _ in range(5):
        try:
            return json.loads(read_shared(path))
        except (OSError, json.JSONDecodeError):
            time.sleep(0.005)
    return None


def gpu_clock_sampler(out: Path, stop: threading.Event) -> None:
    """Every second, the GPU's clocks, temperature, power and why it is held back (NVIDIA only)."""
    exe = shutil.which("nvidia-smi")
    if not exe:
        return
    q = "clocks.gr,clocks.mem,temperature.gpu,power.draw,utilization.gpu,clocks_throttle_reasons.active,index"
    with out.open("w", encoding="utf-8") as f:
        f.write("qpc," + q + "\n")
        while not stop.is_set():
            try:
                r = subprocess.run([exe, f"--query-gpu={q}", "--format=csv,noheader,nounits"],
                                   capture_output=True, text=True, timeout=5)
                t = qpc()
                for line in filter(str.strip, r.stdout.splitlines()):   # one per card, the card's number last
                    f.write(f"{t},{line.strip()}\n")
                f.flush()
            except (OSError, subprocess.SubprocessError):
                pass
            stop.wait(1.0)


def cpu_sampler(out: Path, stop: threading.Event) -> None:
    """Every second, the CPU's speed, load, speed limit and (with HWiNFO running) temperature, and whether somebody
    used the keyboard or mouse."""
    cpu, touched = procmem.Cpu(), procmem.last_input()
    with out.open("w", encoding="utf-8") as f:
        f.write("qpc,mhz,busy,limit,temp,input\n")
        while not stop.wait(1.0):
            s, before, touched = cpu.sample(), touched, procmem.last_input()
            f.write(",".join([str(qpc()), *("" if s[k] is None else f"{s[k]:.1f}" for k in ("mhz", "busy", "limit", "temp")), str(int(touched != before))]) + "\n")
            f.flush()
    cpu.close()


def ev(event: str, **kw) -> None:
    """A JSON event on stderr for bench.py (and from there the GUI)."""
    print("@ev " + json.dumps({"ev": event, **kw}), file=sys.stderr, flush=True)


def has_window(pid: int) -> bool:
    u32, found = ctypes.windll.user32, []

    @ctypes.WINFUNCTYPE(ctypes.c_int, ctypes.c_void_p, ctypes.c_void_p)
    def cb(hwnd, _):
        p = ctypes.c_uint32()
        u32.GetWindowThreadProcessId(ctypes.c_void_p(hwnd), ctypes.byref(p))
        if p.value == pid and u32.IsWindowVisible(ctypes.c_void_p(hwnd)):
            found.append(hwnd)
            return 0
        return 1

    u32.EnumWindows(cb, None)
    return bool(found)


WINDOW_GONE_S = 5.0
NO_FRAMES_S = 20.0


def no_frames(pm_csv: Path, playing_s: float) -> str | None:
    """Why the run is worthless when PresentMon has recorded nothing this long after the scenes began: it makes its
    file with the first frame. Another program's stuck event trace makes Windows drop them all (2026-12-28)."""
    if playing_s < NO_FRAMES_S or pm_csv.exists():
        return None
    return (f"PresentMon recorded no frame in the first {playing_s:.0f} s. Another program's event trace, such as a hardware "
            "monitor's, often blocks it: restart the PC, or end that trace")


def frames_come(game_frames: Path | None) -> bool:
    """Whether the game itself is writing down its frames right now: it does so four times a second."""
    try:
        before = game_frames.stat().st_size if game_frames else 0
        time.sleep(1.0)
        return bool(game_frames) and game_frames.stat().st_size > before
    except OSError:
        return False


def keep_game_frames(game_frames: Path | None, out: Path, freq: int) -> None:
    """The frames the game wrote down, as a recording like PresentMon's: when each began and how long it took."""
    try:
        at = [int(x) for x in read_shared(game_frames).split("\n")[:-1]] if game_frames else []   # the last line may be half written
    except (OSError, ValueError) as e:
        say(f"the frame times from inside the game can't be read: {e}")
        return
    if len(at) > 1:
        rows = (f"{a},{(b - a) * 1000 / freq:.4f}\n" for a, b in zip(at, at[1:]))
        out.write_text("CPUStartQPC,FrameTime\n" + "".join(rows), encoding="utf-8")


def exit_watch(pid: int | None):
    """A function that says why the game is gone, or None while it runs: its process exited, or the window it had
    has been away for WINDOW_GONE_S (some builds keep a process running without one). PresentMon's own exit is
    not enough: it kept running after a game was closed (2026-12-14). The process handle is held, so a reused
    id can't fool it."""
    if not pid or os.name != "nt":
        return lambda: None
    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.OpenProcess.restype = ctypes.c_void_p
    k32.WaitForSingleObject.argtypes = [ctypes.c_void_p, ctypes.c_uint32]
    h = k32.OpenProcess(0x00100000, False, pid)  # SYNCHRONIZE
    if not h:
        gone = "the game had already exited" if ctypes.get_last_error() == 87 else None  # 87: no such process
        return lambda: gone
    seen: float | None = None   # when its window was last there
    checked = 0.0

    def gone() -> str | None:
        nonlocal seen, checked
        if k32.WaitForSingleObject(h, 0) == 0:  # WAIT_OBJECT_0
            return "the game exited before the scenes were finished"
        now = time.monotonic()
        if now - checked >= 1.0:
            checked = now
            if has_window(pid):
                seen = now
        if seen is not None and checked - seen >= WINDOW_GONE_S:
            return "the game's window was closed before the scenes were finished"
        return None

    return gone


def script_watch(vise_log: Path):
    """A function that returns the error when VISE has stopped the scene script for good, else None: without it a
    run whose script died waited for its timeout with the checklist frozen (2026-12-15)."""
    try:
        start = vise_log.stat().st_size
    except OSError:
        start = 0
    checked = 0.0

    def stopped() -> str | None:
        nonlocal checked
        now = time.monotonic()
        if now - checked < 2.0:
            return None
        checked = now
        try:
            with vise_log.open("rb") as f:
                f.seek(start)
                new = f.read().decode("utf-8", "replace")
        except OSError:
            return None
        if not re.search(r"on_tick handler stopped;[^\r\n]*vibench_m0\.luau", new):
            return None
        errors = re.findall(r"\[ERROR\] (vibench_m0\.luau:[^\r\n]*)", new)
        return f"the scene script stopped: {errors[-1] if errors else f'see {vise_log.name}'}"

    return stopped


def mem_sampler(pid: int, out: Path, stop: threading.Event) -> None:
    gpu = procmem.GpuMem()
    with out.open("w", encoding="utf-8") as f:
        f.write("qpc,ram_bytes,vram_bytes\n")
        while not stop.is_set():
            ram, vram = procmem.ram_bytes(pid), gpu.bytes_for(pid)
            f.write(f"{qpc()},{'' if ram is None else ram},{'' if vram is None else vram}\n")
            f.flush()
            stop.wait(1.0)
    gpu.close()


def other_gpu_sampler(pid: int, out: Path, stop: threading.Event) -> None:
    """Every second, what the other programs take of the GPU; a sample without any still gets its (empty) line."""
    load = procmem.GpuLoad()
    with out.open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f)
        w.writerow(("qpc", "process", "engine", "percent"))
        while not stop.wait(1.0):
            got = load.sample(pid)
            if got is None:
                continue
            t = qpc()
            w.writerows([(t, p, e, round(v, 2)) for (p, e), v in got.items()] or [(t, "", "", 0)])
            f.flush()
    load.close()


def other_cpu_sampler(pid: int, out: Path, stop: threading.Event) -> None:
    """Every second, how many CPU cores the other programs keep busy. Not the game, nor the engine that started this
    and the game, with all their children."""
    load, roots = procmem.CpuLoad(), [pid, os.getpid(), os.getppid()]
    with out.open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f)
        w.writerow(("qpc", "process", "cores"))
        while not stop.wait(1.0):
            got = {p: c for p, c in load.sample(roots).items() if c >= 0.02}
            t = qpc()
            w.writerows([(t, p, round(c, 2)) for p, c in got.items()] or [(t, "", 0)])
            f.flush()


def take_shot(exe: str, target: list[str], out: Path, shots: list) -> None:
    try:
        r = subprocess.run([exe, *target, "--out", str(out)], capture_output=True, text=True, timeout=20)
        res = json.loads(r.stdout.strip().splitlines()[-1]) if r.stdout.strip() else {"ok": False, "error": r.stderr.strip()}
    except (OSError, subprocess.SubprocessError, json.JSONDecodeError, IndexError) as e:
        res = {"ok": False, "error": str(e)}
    res["qpc"] = qpc()
    shots.append(res)
    say(f"  screenshot: {res.get('path') if res.get('ok') else 'failed: ' + str(res.get('error'))}")
    ev("shot", **res)


def system_info() -> dict:
    info = {"platform": platform.platform(), "machine": platform.machine(), "cpu": platform.processor()}
    try:
        r = subprocess.run(["powershell", "-NoProfile", "-Command",
                            "Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion | ConvertTo-Json"],
                           capture_output=True, text=True, timeout=20)
        info["gpus"] = json.loads(r.stdout) if r.stdout.strip() else None
    except (OSError, subprocess.SubprocessError, json.JSONDecodeError):
        info["gpus"] = None
    return info


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--presentmon", required=True, help="path to the PresentMon console exe")
    ap.add_argument("--process", required=True, help="the runner's exe name, e.g. vodka.exe")
    ap.add_argument("--storage", required=True, help="the script's storage file (<scripts>\\.data\\vibench_m0.json)")
    ap.add_argument("--label", default="run", help="a name for what is being measured (build, setting)")
    ap.add_argument("--out", default=str(Path(__file__).parent / "runs"), help="parent folder for run folders")
    ap.add_argument("--start", action="store_true", help="start the run without keys, by rewriting the script's autorun token")
    ap.add_argument("--set", default="long",
                    help="the scene set the run plays (with --start); short = medium, report = quick")
    ap.add_argument("--scenes", help="the run plays only these scenes (with --start): id or id:phase+phase, comma-separated")
    ap.add_argument("--pid", type=int, help="the game's process id: samples its RAM and VRAM into mem.csv, and the other programs' GPU load into gpu_others.csv")
    ap.add_argument("--shot-exe", help="vibench-shot.exe: takes the screenshot when the script asks (report set)")
    ap.add_argument("--script", help="the installed script (default: vibench_m0.luau two folders above --storage)")
    ap.add_argument("--game-frames", type=Path, help="the agent's frames.txt: frame times from inside the game, for when PresentMon has none")
    ap.add_argument("--in-game", action="store_true", help="don't start PresentMon: only the frame times from inside the game")
    ap.add_argument("--begin-timeout", type=float, default=120, help="seconds to wait for the run to begin (default 120)")
    ap.add_argument("--timeout", type=float, default=900, help="seconds for the whole run (default 900)")
    a = ap.parse_args()

    storage = Path(a.storage)
    script = Path(a.script) if a.script else storage.parent.parent / "vibench_m0.luau"
    if not storage.parent.parent.is_dir():
        return finish(1, "setup_error", None, reason=f"no scripts folder at {storage.parent.parent}")
    if a.start and not script.is_file():
        return finish(1, "setup_error", None, reason=f"--start: no script at {script}")
    if a.in_game and not frames_come(a.game_frames):
        return finish(1, "setup_error", None, reason="PresentMon isn't allowed to record, and this build's VISE is too old to give any frame times from inside the game")
    if not a.in_game and not Path(a.presentmon).is_file():
        return finish(1, "setup_error", None, reason=f"no PresentMon at {a.presentmon}")
    stamp = datetime.now().strftime("%Y%m%d-%H%M%S")
    run_dir = Path(a.out) / f"{stamp}-{a.label}"
    run_dir.mkdir(parents=True)

    # the wall clock and the QPC clock read together: lines up runner logs (UTC) with the markers (QPC)
    q0, t0 = qpc(), datetime.now(timezone.utc)
    meta = {"label": a.label, "process": a.process, "started_utc": t0.isoformat(), "qpc_at_start": q0,
            "qpc_freq": qpc_freq(), "system": system_info(), "presentmon": a.presentmon}
    (run_dir / "meta.json").write_text(json.dumps(meta, indent=2), encoding="utf-8")

    pm_csv = run_dir / "presentmon.csv"
    pm = None if a.in_game else subprocess.Popen(
        # by id where it is known: a name is learned from trace events, and Windows can drop those under load
        [a.presentmon, *(["--process_id", str(a.pid)] if a.pid else ["--process_name", a.process]), "--output_file", str(pm_csv), "--qpc_time",
         "--stop_existing_session", "--session_name", "vibench", "--terminate_on_proc_exit", "--no_console_stats", "--track_frame_type"],
        creationflags=subprocess.CREATE_NEW_PROCESS_GROUP | subprocess.HIGH_PRIORITY_CLASS,   # it must keep up with the game's events
        stdout=(run_dir / "presentmon.out").open("w"), stderr=subprocess.STDOUT,
    )

    stop = threading.Event()
    sampler = threading.Thread(target=gpu_clock_sampler, args=(run_dir / "gpu.csv", stop), daemon=True)
    sampler.start()
    threading.Thread(target=cpu_sampler, args=(run_dir / "cpu.csv", stop), daemon=True).start()
    if a.pid:
        threading.Thread(target=mem_sampler, args=(a.pid, run_dir / "mem.csv", stop), daemon=True).start()
        threading.Thread(target=other_gpu_sampler, args=(a.pid, run_dir / "gpu_others.csv", stop), daemon=True).start()
        threading.Thread(target=other_cpu_sampler, args=(a.pid, run_dir / "cpu_others.csv", stop), daemon=True).start()
    shots: list[dict] = []
    shot_threads: list[threading.Thread] = []

    last = read_json(storage) if storage.exists() else None
    # Markers already in the file belong to earlier runs: ignore exactly those (seq and t_ms), and
    # everything numbered below the highest of them.
    old_markers = list((last or {}).get("markers") or []) + ([last["marker"]] if (last or {}).get("marker") else [])
    stale = {(int(m.get("seq", 0)), m.get("t_ms")) for m in old_markers}
    last_seq = max((int(m.get("seq", 0)) for m in old_markers), default=0) - 1
    last_mtime = storage.stat().st_mtime_ns if storage.exists() else 0
    say(f"capturing into {run_dir}; last marker seq {last_seq}; Ctrl+C stops")

    if a.start:
        time.sleep(2.0)  # let PresentMon's session start first
        pick = f".scenes={a.scenes}" if a.scenes else ""
        if pick and not re.fullmatch(r"\.scenes=[\w:+,]+", pick):
            stop_pm(pm)
            return finish(1, "setup_error", run_dir, reason=f"scenes {a.scenes!r}: only letters, digits, _ : + ,")
        token = f"{a.set}{pick}-" + datetime.now().strftime("%Y%m%d%H%M%S%f")
        src = script.read_text(encoding="utf-8")
        new, n = re.subn(r"^local AUTORUN_TOKEN: string\? = .*?-- vibench:autorun",
                         f'local AUTORUN_TOKEN: string? = "{token}" -- vibench:autorun', src, count=1, flags=re.M)
        if n != 1:
            stop_pm(pm)
            return finish(1, "setup_error", run_dir, reason=f"no autorun line in {script}")
        script.write_text(new, encoding="utf-8")
        say(f"autorun token {token} written; VISE reloads the script and starts the run in the world")
    else:
        say("waiting for Ctrl+F8 in the game")

    # Markers are timed on the script's clock (t_ms, vise.perf.now_ms) and converted to QPC with the
    # offset seen when they arrive; the smallest arrival delay gives the best offset. A marker read
    # late, or only from the list of recent ones, is still placed exactly.
    freq = qpc_freq()
    seen: dict[int, dict] = {}
    offset_ms: float | None = None
    finished = False
    status, code, reason, began, began_at = "timeout", 5, "", False, 0.0
    t_start = time.monotonic()
    game_gone = exit_watch(a.pid)
    script_stopped = script_watch(host_log(storage.parent.parent.parent))
    try:
        while not finished:
            elapsed = time.monotonic() - t_start
            if why := game_gone():
                status, code, reason = "process_exited", 4, why
                break
            if why := script_stopped():
                status, code, reason = "script_error", 6, why
                break
            if pm and pm.poll() is not None:
                status, code, reason = "process_exited", 4, "PresentMon exited: the game closed, or see presentmon.out"
                break
            if pm and began and (why := no_frames(pm_csv, time.monotonic() - began_at)):
                if frames_come(a.game_frames):
                    say(f"{why}. This run goes on with the frame times from inside the game, without GPU times")
                    stop_pm(pm)
                    pm = None
                    continue
                status, code, reason = "no_frames", 7, why
                break
            if not began and elapsed > a.begin_timeout:
                status, code = "never_began", 3
                reason = f"no begin marker: check {host_log(storage.parent.parent.parent).name} for the script (loaded? syntax error? \"started by vi-bench\"?) and that the player is in the world"
                break
            if elapsed > a.timeout:
                status, code, reason = "timeout", 5, f"run not finished after {a.timeout:.0f} s"
                break
            try:
                m_ns = storage.stat().st_mtime_ns
            except OSError:
                m_ns = last_mtime
            if m_ns != last_mtime:
                t_ms_now = qpc() * 1000.0 / freq
                data = read_json(storage)
                if data is None:
                    time.sleep(0.005)
                    continue  # mid-write: read again, keep the change pending
                last_mtime = m_ns
                recent = list(data.get("markers") or [])
                if data.get("marker"):
                    recent.append(data["marker"])
                for m in sorted(recent, key=lambda m: m.get("seq", 0)):
                    sq = int(m.get("seq", 0))
                    if sq <= last_seq or sq in seen or m.get("t_ms") is None or (sq, m.get("t_ms")) in stale:
                        continue
                    seen[sq] = m
                    if sq == max(int(x.get("seq", 0)) for x in recent if (int(x.get("seq", 0)), x.get("t_ms")) not in stale):
                        off = t_ms_now - float(m["t_ms"])
                        offset_ms = off if offset_ms is None else min(offset_ms, off)
                    say(f"  marker {sq}: {m.get('kind')} {m.get('phase')}")
                    ev("marker", **{k: v for k, v in m.items() if k != "t_ms"})
                    if m.get("kind") == "shot" and a.shot_exe:
                        scene = str(m.get("phase") or "shot").split(".")[0]
                        t = threading.Thread(target=take_shot, args=(a.shot_exe, ["--pid", str(a.pid)] if a.pid else ["--process", a.process], run_dir / "shots" / f"{scene}.png", shots))
                        t.start()
                        shot_threads.append(t)
                    if m.get("kind") == "begin" and not began:
                        began, began_at = True, time.monotonic()
                    if m.get("kind") in ("done", "abort"):
                        if "checks" in data:
                            (run_dir / "checks.json").write_text(json.dumps(data["checks"], indent=2), encoding="utf-8")
                        if data.get("setup"):   # where, when and in which weather each scene was played
                            (run_dir / "setup.json").write_text(json.dumps(data["setup"]), encoding="utf-8")
                        status, code = ("done", 0) if m["kind"] == "done" else ("aborted", 2)
                        finished = True
            time.sleep(0.005)
    except KeyboardInterrupt:
        status, code, reason = "interrupted", 130, "stopped with Ctrl+C"
    finally:
        with (run_dir / "markers.csv").open("w", encoding="utf-8") as f:
            f.write("qpc,seq,kind,phase,script_t_ms\n")
            for sq in sorted(seen):
                m = seen[sq]
                q = int((float(m["t_ms"]) + (offset_ms or 0.0)) * freq / 1000.0)
                f.write(f"{q},{sq},{m.get('kind')},{m.get('phase')},{m.get('t_ms')}\n")
        n_markers = len(seen)
        for t in shot_threads:
            t.join(25)
        (run_dir / "shots.json").write_text(json.dumps(shots, indent=2), encoding="utf-8") if shots else None
        stop.set()
        time.sleep(1.0)
        if pm:
            stop_pm(pm)
        elif pm_csv.exists():   # its first frames came too late: one run never mixes two recordings
            pm_csv.replace(run_dir / "presentmon-unused.csv")
        keep_game_frames(a.game_frames, run_dir / "frames.csv", freq)
    return finish(code, status, run_dir, reason=reason, markers=n_markers, shots=shots, in_game=pm is None)


def say(msg: str) -> None:
    print(msg, file=sys.stderr, flush=True)


def stop_pm(pm: subprocess.Popen | None) -> None:
    if pm and pm.poll() is None:
        os.kill(pm.pid, signal.CTRL_BREAK_EVENT)
        try:
            pm.wait(10)
        except subprocess.TimeoutExpired:
            pm.kill()


def lost_events(run_dir: Path | None) -> int:
    """Trace events Windows dropped before PresentMon read them, as it says itself: frames may be missing."""
    try:
        m = re.search(rb"(\d+) ETW events were lost", (run_dir / "presentmon.out").read_bytes().replace(b"\0", b"")) if run_dir else None
    except OSError:
        return 0
    return int(m[1]) if m else 0


def finish(code: int, status: str, run_dir: Path | None, reason: str = "", markers: int = 0, shots: list | None = None,
           in_game: bool = False) -> int:
    failed = []
    if run_dir and (run_dir / "checks.json").exists():
        checks = json.loads((run_dir / "checks.json").read_text(encoding="utf-8"))
        failed = sorted(k for k, v in checks.items() if not v.get("ok"))
    result = {"status": status, "exit_code": code, "run_dir": str(run_dir) if run_dir else None,
              "failed_checks": failed, "markers": markers, "reason": reason, "shots": shots or [],
              "lost_events": lost_events(run_dir), "frames_from": "game" if in_game else "presentmon"}
    if run_dir:
        (run_dir / "status.json").write_text(json.dumps(result, indent=2), encoding="utf-8")
    say(f"{status}: {reason or run_dir}")
    print(json.dumps(result), flush=True)
    return code


if __name__ == "__main__":
    sys.exit(main())
