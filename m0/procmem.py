"""What processes take of the PC, from Windows alone (standard library only): the game's memory, as the PortWatch
Lab asks for it, the GPU time of every other program (GpuLoad) and the CPU's speed and temperature (Cpu).

- RAM: the private working set (Task Manager's "Memory" column in Details), from GetProcessMemoryInfo.
- VRAM: the process's dedicated GPU memory, summed over its adapters, from the "GPU Process Memory"
  performance counters (any GPU vendor; WDDM 2.x). English counter names, so it works on any Windows
  language.

    python procmem.py --pid 1234          one JSON line: {"ram_gb", "vram_gb"}
"""

from __future__ import annotations

import ctypes
import ctypes.wintypes as wt
import json
import re
import struct
import sys
import time
import winreg

_pdh = ctypes.WinDLL("pdh")
_k32 = ctypes.WinDLL("kernel32", use_last_error=True)
_psapi = ctypes.WinDLL("psapi")

PDH_FMT_LARGE = 0x00000400
PDH_FMT_DOUBLE = 0x00000200
PDH_FMT_NOCAP100 = 0x00008000
PDH_MORE_DATA = 0x800007D2
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
PROCESS_VM_READ = 0x0010


class PROCESS_MEMORY_COUNTERS_EX2(ctypes.Structure):
    _fields_ = [("cb", wt.DWORD), ("PageFaultCount", wt.DWORD), ("PeakWorkingSetSize", ctypes.c_size_t),
                ("WorkingSetSize", ctypes.c_size_t), ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                ("QuotaPagedPoolUsage", ctypes.c_size_t), ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                ("QuotaNonPagedPoolUsage", ctypes.c_size_t), ("PagefileUsage", ctypes.c_size_t),
                ("PeakPagefileUsage", ctypes.c_size_t), ("PrivateUsage", ctypes.c_size_t),
                ("PrivateWorkingSetSize", ctypes.c_size_t), ("SharedCommitUsage", ctypes.c_ulonglong)]


class PDH_FMT_COUNTERVALUE(ctypes.Structure):
    _fields_ = [("CStatus", wt.DWORD), ("largeValue", ctypes.c_longlong)]


class PDH_FMT_COUNTERVALUE_ITEM_W(ctypes.Structure):
    _fields_ = [("szName", ctypes.c_wchar_p), ("FmtValue", PDH_FMT_COUNTERVALUE)]


def ram_bytes(pid: int) -> int | None:
    """Private working set; falls back to the working set on Windows before 10 1809."""
    h = _k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ, False, pid) or \
        _k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not h:
        return None
    try:
        c = PROCESS_MEMORY_COUNTERS_EX2()
        c.cb = ctypes.sizeof(c)
        if _psapi.GetProcessMemoryInfo(wt.HANDLE(h), ctypes.byref(c), c.cb):
            return int(c.PrivateWorkingSetSize or c.WorkingSetSize)
        return None
    finally:
        _k32.CloseHandle(wt.HANDLE(h))


def cpu_seconds(pid: int) -> float | None:
    """The processor time a process has used so far, over all cores."""
    h = _k32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
    if not h:
        return None
    try:
        t = [wt.FILETIME() for _ in range(4)]   # created, ended, kernel, user
        if not _k32.GetProcessTimes(wt.HANDLE(h), *map(ctypes.byref, t)):
            return None
        return sum((x.dwHighDateTime << 32 | x.dwLowDateTime) / 1e7 for x in t[2:])
    finally:
        _k32.CloseHandle(wt.HANDLE(h))


def window_hung(pid: int) -> bool:
    """Whether Windows calls one of the process' visible windows "not responding"."""
    u32 = ctypes.WinDLL("user32")
    hung = []

    @ctypes.WINFUNCTYPE(wt.BOOL, wt.HWND, wt.LPARAM)
    def each(hwnd: int, _: int) -> bool:
        owner = wt.DWORD()
        u32.GetWindowThreadProcessId(wt.HWND(hwnd), ctypes.byref(owner))
        if owner.value == pid and u32.IsWindowVisible(wt.HWND(hwnd)) and u32.IsHungAppWindow(wt.HWND(hwnd)):
            hung.append(hwnd)
        return True

    u32.EnumWindows(each, 0)
    return bool(hung)


class GpuMem:
    """Dedicated GPU memory per process, from one PDH query kept open (cheap to sample)."""

    def __init__(self) -> None:
        self.q = wt.HANDLE()
        self.c = wt.HANDLE()
        self.ok = False
        if _pdh.PdhOpenQueryW(None, None, ctypes.byref(self.q)) != 0:
            return
        if _pdh.PdhAddEnglishCounterW(self.q, "\\GPU Process Memory(*)\\Dedicated Usage", None, ctypes.byref(self.c)) != 0:
            return
        _pdh.PdhCollectQueryData(self.q)
        self.ok = True

    def bytes_for(self, pid: int) -> int | None:
        if not self.ok or _pdh.PdhCollectQueryData(self.q) != 0:
            return None
        size, count = wt.DWORD(0), wt.DWORD(0)
        r = _pdh.PdhGetFormattedCounterArrayW(self.c, PDH_FMT_LARGE, ctypes.byref(size), ctypes.byref(count), None) & 0xFFFFFFFF
        if r != PDH_MORE_DATA and r != 0:
            return None
        buf = (ctypes.c_byte * size.value)()
        r = _pdh.PdhGetFormattedCounterArrayW(self.c, PDH_FMT_LARGE, ctypes.byref(size), ctypes.byref(count), buf)
        if r != 0:
            return None
        items = ctypes.cast(buf, ctypes.POINTER(PDH_FMT_COUNTERVALUE_ITEM_W))
        prefix, total, seen = f"pid_{pid}_", 0, False
        for i in range(count.value):
            it = items[i]
            if it.szName and it.szName.startswith(prefix) and it.FmtValue.CStatus in (0, 1):
                total += it.FmtValue.largeValue
                seen = True
        return total if seen else None

    def close(self) -> None:
        if self.q:
            _pdh.PdhCloseQuery(self.q)


class PDH_FMT_COUNTERVALUE_DOUBLE(ctypes.Structure):
    _fields_ = [("CStatus", wt.DWORD), ("doubleValue", ctypes.c_double)]


class PDH_FMT_COUNTERVALUE_ITEM_DOUBLE(ctypes.Structure):
    _fields_ = [("szName", ctypes.c_wchar_p), ("FmtValue", PDH_FMT_COUNTERVALUE_DOUBLE)]


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [("dwSize", wt.DWORD), ("cntUsage", wt.DWORD), ("th32ProcessID", wt.DWORD),
                ("th32DefaultHeapID", ctypes.c_size_t), ("th32ModuleID", wt.DWORD), ("cntThreads", wt.DWORD),
                ("th32ParentProcessID", wt.DWORD), ("pcPriClassBase", ctypes.c_long), ("dwFlags", wt.DWORD),
                ("szExeFile", wt.WCHAR * 260)]


def _processes() -> dict[int, tuple[int, str]]:
    """Every running process: id to (parent's id, exe name). Needs no rights on the processes."""
    _k32.CreateToolhelp32Snapshot.restype = wt.HANDLE
    snap = wt.HANDLE(_k32.CreateToolhelp32Snapshot(2, 0))   # TH32CS_SNAPPROCESS
    e, out = PROCESSENTRY32W(), {}
    e.dwSize = ctypes.sizeof(e)
    more = _k32.Process32FirstW(snap, ctypes.byref(e))
    while more:
        out[e.th32ProcessID] = (e.th32ParentProcessID, e.szExeFile)
        more = _k32.Process32NextW(snap, ctypes.byref(e))
    _k32.CloseHandle(snap)
    return out


def process_names() -> dict[int, str]:
    return {pid: name for pid, (_, name) in _processes().items()}


def _asked(pid: int, ask):
    """What `ask` finds out with a handle to the process; None when Windows doesn't let us have one."""
    _k32.OpenProcess.restype = wt.HANDLE
    h = _k32.OpenProcess(0x1000, False, pid)   # PROCESS_QUERY_LIMITED_INFORMATION
    if not h:
        return None
    try:
        return ask(wt.HANDLE(h))
    finally:
        _k32.CloseHandle(wt.HANDLE(h))


def born(pid: int) -> int | None:
    """When a process was created, in Windows' own count; also of an ended one that somebody still has open."""
    def ask(h):
        t = [ctypes.c_ulonglong() for _ in range(4)]
        return t[0].value if _k32.GetProcessTimes(h, *map(ctypes.byref, t)) else None
    return _asked(pid, ask)


def exe_path(pid: int) -> str | None:
    def ask(h):
        text, n = ctypes.create_unicode_buffer(32768), wt.DWORD(32768)
        return text.value if _k32.QueryFullProcessImageNameW(h, 0, text, ctypes.byref(n)) else None
    return _asked(pid, ask)


def process_tree(pid: int) -> list[int]:
    """The running ones of a process and everything it started, as far as Windows still knows. Windows uses the ids of
    ended processes again and leaves them in their children: one that is older than its "parent" is a stranger. One
    that doesn't say its age counts, but nothing is looked for below it."""
    parents, tree, age = {p: parent for p, (parent, _) in _processes().items()}, [pid], {pid: born(pid)}
    for p in tree:   # grows while it is walked
        if age[p] is None:
            continue
        for c in [c for c, parent in parents.items() if parent == p and c not in age]:
            age[c] = born(c)
            if age[c] is None or age[c] >= age[p]:
                tree.append(c)
    return [p for p in tree if p in parents]


_ENGINE = re.compile(r"pid_(\d+)_luid_(\w+?)_phys_\d+_eng_\d+_engtype_(.*)")


class GpuLoad:
    """GPU time per program and engine type ("3D", "VideoDecode"...), in percent since the last call, from the
    "GPU Engine" counters (what Task Manager shows; any GPU vendor)."""

    def __init__(self) -> None:
        self.q, self.c, self.names = wt.HANDLE(), wt.HANDLE(), {}
        self.ok = (_pdh.PdhOpenQueryW(None, None, ctypes.byref(self.q)) == 0 and _pdh.PdhAddEnglishCounterW(
            self.q, "\\GPU Engine(*)\\Utilization Percentage", None, ctypes.byref(self.c)) == 0)
        if self.ok:
            _pdh.PdhCollectQueryData(self.q)

    def sample(self, game: int | None = None) -> dict[tuple[str, str], float] | None:
        """{(exe name, engine type): percent} of every process but `game`, on the GPU the game uses (all GPUs
        while it uses none); None when Windows gives no numbers."""
        if not self.ok or _pdh.PdhCollectQueryData(self.q) != 0:
            return None
        size, count = wt.DWORD(0), wt.DWORD(0)
        r = _pdh.PdhGetFormattedCounterArrayW(self.c, PDH_FMT_DOUBLE, ctypes.byref(size), ctypes.byref(count), None) & 0xFFFFFFFF
        if r != PDH_MORE_DATA:
            return None
        buf = (ctypes.c_byte * size.value)()
        if _pdh.PdhGetFormattedCounterArrayW(self.c, PDH_FMT_DOUBLE, ctypes.byref(size), ctypes.byref(count), buf) != 0:
            return None
        items = ctypes.cast(buf, ctypes.POINTER(PDH_FMT_COUNTERVALUE_ITEM_DOUBLE))
        busy = []
        for i in range(count.value):
            v = items[i].FmtValue
            if v.CStatus in (0, 1) and v.doubleValue > 0.05 and (m := _ENGINE.match(items[i].szName or "")):
                busy.append((int(m[1]), m[2], m[3], v.doubleValue))
        return self.others(busy, game)

    def others(self, busy: list[tuple[int, str, str, float]], game: int | None) -> dict[tuple[str, str], float]:
        mine: dict[str, float] = {}
        for pid, luid, _, v in busy:
            if pid == game:
                mine[luid] = mine.get(luid, 0) + v
        gpu = max(mine, key=mine.get) if mine else None
        if any(pid not in self.names for pid, *_ in busy):
            self.names = process_names()
        out: dict[tuple[str, str], float] = {}
        for pid, luid, engine, v in busy:
            if pid != game and gpu in (None, luid):
                k = (self.names.get(pid, f"process {pid}"), engine)
                out[k] = out.get(k, 0) + v
        return out

    def close(self) -> None:
        if self.q:
            _pdh.PdhCloseQuery(self.q)


_ntdll = ctypes.WinDLL("ntdll")


def cpu_times() -> dict[tuple[int, int], tuple[int, str, int]]:
    """{(process id, creation time): (parent's id, exe name, CPU time in 100 ns)} of every process, from one call that
    needs no rights on them (SYSTEM_PROCESS_INFORMATION, 64 bit)."""
    size = wt.ULONG(1 << 20)
    while True:
        buf = ctypes.create_string_buffer(size.value)
        r = _ntdll.NtQuerySystemInformation(5, buf, size, ctypes.byref(size)) & 0xFFFFFFFF
        if r != 0xC0000004:   # STATUS_INFO_LENGTH_MISMATCH: more processes than fit
            break
        size.value += 1 << 16
    out, at, base = {}, 0, ctypes.addressof(buf)
    while r == 0:
        step, = struct.unpack_from("<I", buf, at)
        born_, user, kernel, length = struct.unpack_from("<qqqH", buf, at + 32)
        name, = struct.unpack_from("<Q", buf, at + 64)
        pid, parent = struct.unpack_from("<QQ", buf, at + 80)
        inside = base <= name and name + length <= base + len(buf)
        out[pid, born_] = (parent, ctypes.wstring_at(name, length // 2) if length and inside else "", user + kernel)
        if not step:
            break
        at += step
    return out


class CpuLoad:
    """CPU time per program since the last call, in cores (1.0 = one core all the time), without `roots` and everything
    they started."""

    def __init__(self) -> None:
        self.t, self.before = time.perf_counter(), cpu_times()

    def sample(self, roots: list[int]) -> dict[str, float]:
        t, now = time.perf_counter(), cpu_times()
        mine = {k for k in now if k[0] in roots}
        born_ = {pid: b for pid, b in now}
        grew = True
        while grew:   # a parent's id can have been used again: a child is never older than its parent
            more = {k for k, (parent, *_) in now.items() if k not in mine and (parent, born_.get(parent)) in mine and k[1] >= born_[parent]}
            mine |= more
            grew = bool(more)
        out: dict[str, float] = {}
        for k, (_, name, spent) in now.items():
            if k[0] and k not in mine and (d := spent - self.before.get(k, (0, "", 0))[2]) > 0:   # 0 is the idle time
                out[name or f"process {k[0]}"] = out.get(name or f"process {k[0]}", 0) + d / 1e7 / (t - self.t)
        self.t, self.before = t, now
        return out


class _LastInput(ctypes.Structure):
    _fields_ = [("cbSize", wt.UINT), ("dwTime", wt.DWORD)]


def last_input() -> int:
    """When the keyboard or mouse was last used, in Windows' ticks; only good for telling whether it changed. A pad
    doesn't count, so vi-bench's own doesn't either."""
    i = _LastInput(ctypes.sizeof(_LastInput))
    return i.dwTime if ctypes.windll.user32.GetLastInputInfo(ctypes.byref(i)) else 0


HWINFO_KEY = r"Software\HWiNFO64\VSB"


def cpu_temp() -> float | None:
    """The CPU's temperature as HWiNFO reports it, while it runs with the sensor switched on for its gadget; Windows
    itself has none. AMD's "CPU (Tctl/Tdie)" or Intel's "CPU Package"."""
    try:
        with winreg.OpenKey(winreg.HKEY_CURRENT_USER, HWINFO_KEY) as k:
            for i in range(200):
                label = str(winreg.QueryValueEx(k, f"Label{i}")[0])
                if label.startswith(("CPU (Tctl", "CPU Package")):
                    unit = str(winreg.QueryValueEx(k, f"Value{i}")[0])
                    if "°" in unit or unit.rstrip().endswith("C"):   # "CPU Package" is also the name of a power
                        return float(str(winreg.QueryValueEx(k, f"ValueRaw{i}")[0]).replace(",", "."))
    except (OSError, ValueError):
        pass
    return None


class Cpu:
    """The whole CPU since the last call: its mean speed, how busy it is, and how far Windows or the board limits its
    speed (100 = not at all)."""

    COUNTERS = {"base": "Processor Frequency", "speed": "% Processor Performance", "busy": "% Processor Time", "limit": "% Performance Limit"}

    def __init__(self) -> None:
        self.q, self.c = wt.HANDLE(), {}
        if _pdh.PdhOpenQueryW(None, None, ctypes.byref(self.q)) == 0:
            for k, name in self.COUNTERS.items():
                c = wt.HANDLE()
                if _pdh.PdhAddEnglishCounterW(self.q, f"\\Processor Information(_Total)\\{name}", None, ctypes.byref(c)) == 0:
                    self.c[k] = c
            _pdh.PdhCollectQueryData(self.q)
        self.hwinfo = any(n.lower().startswith("hwinfo") for n in process_names().values())   # its values stay behind when it closes

    def sample(self) -> dict[str, float | None]:
        """{"mhz", "busy", "limit", "temp"}; None for what the PC doesn't say."""
        got: dict[str, float | None] = {}
        if self.c and _pdh.PdhCollectQueryData(self.q) == 0:
            for k, c in self.c.items():
                v = PDH_FMT_COUNTERVALUE_DOUBLE()
                if _pdh.PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, None, ctypes.byref(v)) == 0 and v.CStatus in (0, 1):
                    got[k] = v.doubleValue
        mhz = got["base"] * got["speed"] / 100 if got.get("base") and got.get("speed") else None
        return {"mhz": mhz, "busy": got.get("busy"), "limit": got.get("limit"), "temp": cpu_temp() if self.hwinfo else None}

    def close(self) -> None:
        if self.q:
            _pdh.PdhCloseQuery(self.q)


def gb(b: int | None) -> float | None:
    return None if b is None else round(b / 2**30, 2)


if __name__ == "__main__":
    pid = int(sys.argv[sys.argv.index("--pid") + 1])
    g = GpuMem()
    print(json.dumps({"ram_gb": gb(ram_bytes(pid)), "vram_gb": gb(g.bytes_for(pid))}))
