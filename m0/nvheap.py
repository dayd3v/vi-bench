"""The shader memory of NVIDIA's driver ("shader heap"), a driver setting per program.

DirectX 12 gives a program 512 MB of it. These builds need more: with too little they lose the graphics card
(0x887A0005) in the middle of a scene. Their own launchers raise it, but vi-bench starts the game without them.
So every run has the same 2 GB. Reading needs no rights, changing it needs an administrator: Windows asks once per
program, and the setting stays until it is taken back (`bench.py shader-memory --folder DIR --reset`).

Nothing else in the driver is touched. Without an NVIDIA card there is nothing to do."""
from __future__ import annotations

import ctypes
import json
import subprocess
import sys
import tempfile
from ctypes import wintypes as w
from pathlib import Path

SETTING = 0x001ABC0F
WANTED_MIB = 2048
DEFAULT_MIB = 512
PROFILE = "vi-bench (shader memory)"   # for programs the driver has no profile of
NOT_FOUND = (-160, -163, -166)         # setting, profile, program

_IDS = {"init": 0x0150E828, "open": 0x0694D52E, "close": 0xDAD9CFF8, "load": 0x375DBD6B, "save": 0xFCBC7E14,
        "find_app": 0xEEE566B2, "get": 0x73BF8338, "set": 0x577DD202, "delete": 0xE4A26362,
        "find_profile": 0x7E4A9A0B, "new_profile": 0xCC176068, "new_app": 0x4347A9DE}
_Text = ctypes.c_uint16 * 2048


class _Value(ctypes.Union):
    _pack_ = 4
    _fields_ = [("number", ctypes.c_uint32), ("raw", ctypes.c_uint8 * 4100)]


class _Setting(ctypes.Structure):
    _pack_ = 4
    _fields_ = [("version", ctypes.c_uint32), ("name", _Text), ("id", ctypes.c_uint32), ("type", ctypes.c_uint32),
                ("location", ctypes.c_uint32), ("is_predefined", ctypes.c_uint32), ("predefined_valid", ctypes.c_uint32),
                ("predefined", _Value), ("current", _Value)]


class _App(ctypes.Structure):
    _pack_ = 4
    _fields_ = [("version", ctypes.c_uint32), ("is_predefined", ctypes.c_uint32), ("name", _Text), ("friendly", _Text), ("launcher", _Text)]


class _Profile(ctypes.Structure):
    _pack_ = 4
    _fields_ = [("version", ctypes.c_uint32), ("name", _Text), ("gpus", ctypes.c_uint32), ("is_predefined", ctypes.c_uint32),
                ("apps", ctypes.c_uint32), ("settings", ctypes.c_uint32)]


class NvError(RuntimeError):
    def __init__(self, step: str, code: int):
        super().__init__(f"the NVIDIA driver refused ({step}, {code})")
        self.code = code


def _new(kind):
    s = kind()
    s.version = ctypes.sizeof(kind) | 1 << 16
    return s


def _text(t: str):
    out = _Text()
    raw = t.encode("utf-16-le")[:4094]
    ctypes.memmove(out, raw, len(raw))
    return out


class Driver:
    """The driver's settings, open while the `with` lasts. Raises OSError where there is no NVIDIA driver."""

    def __init__(self):
        # by its full path: the plain name would also find a file beside the program
        self._query = ctypes.CDLL(str(Path(_system_folder()) / "nvapi64.dll")).nvapi_QueryInterface
        self._query.restype, self._query.argtypes = ctypes.c_void_p, [ctypes.c_uint32]
        self._s = ctypes.c_void_p()

    def _do(self, step: str, *args, fine=()) -> int:
        p = self._query(_IDS[step])
        if not p:
            raise NvError(step, -3)
        code = ctypes.CFUNCTYPE(ctypes.c_int)(p)(*args)
        if code and code not in fine:
            raise NvError(step, code)
        return code

    def __enter__(self):
        self._do("init")
        self._do("open", ctypes.byref(self._s))
        self._do("load", self._s)
        return self

    def __exit__(self, *_):
        self._do("close", self._s, fine=(-1,))

    def _profile_of(self, exe: str):
        profile = ctypes.c_void_p()
        app = _new(_App)
        found = self._do("find_app", self._s, _text(exe), ctypes.byref(profile), ctypes.byref(app), fine=NOT_FOUND) == 0
        return profile if found else None

    def read(self, exe: str) -> int:
        """The shader memory a program gets, in MiB."""
        profile = self._profile_of(exe)
        s = _new(_Setting)
        if profile is None or self._do("get", self._s, profile, ctypes.c_uint32(SETTING), ctypes.byref(s), fine=NOT_FOUND):
            return DEFAULT_MIB
        return s.current.number >> 20 or DEFAULT_MIB

    def write(self, exe: str, mib: int) -> None:
        profile = self._profile_of(exe)
        if profile is None:
            profile = ctypes.c_void_p()
            if self._do("find_profile", self._s, _text(PROFILE), ctypes.byref(profile), fine=NOT_FOUND):
                info = _new(_Profile)
                info.name = _text(PROFILE)
                self._do("new_profile", self._s, ctypes.byref(info), ctypes.byref(profile))
            app = _new(_App)
            app.name = _text(exe)
            self._do("new_app", self._s, profile, ctypes.byref(app))
        s = _new(_Setting)
        s.id, s.current.number = SETTING, mib << 20
        self._do("set", self._s, profile, ctypes.byref(s))

    def reset(self, exe: str) -> None:
        if (profile := self._profile_of(exe)) is not None:
            self._do("delete", self._s, profile, ctypes.c_uint32(SETTING), fine=NOT_FOUND)

    def save(self) -> None:
        self._do("save", self._s)


def _system_folder() -> str:
    buf = ctypes.create_unicode_buffer(260)
    ctypes.windll.kernel32.GetSystemDirectoryW(buf, 260)
    return buf.value


def read(exes) -> dict[str, int] | None:
    """MiB per program, None without an NVIDIA driver (or one that doesn't answer)."""
    try:
        with Driver() as d:
            return {e: d.read(e) for e in exes}
    except (OSError, NvError, AttributeError):
        return None


def change(exes, mib: int | None) -> None:
    """Sets (None: takes back) the shader memory. Needs an administrator."""
    with Driver() as d:
        for e in exes:
            d.write(e, mib) if mib else d.reset(e)
        d.save()


class _Execute(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("fMask", w.ULONG), ("hwnd", w.HWND), ("lpVerb", w.LPCWSTR), ("lpFile", w.LPCWSTR),
                ("lpParameters", w.LPCWSTR), ("lpDirectory", w.LPCWSTR), ("nShow", ctypes.c_int), ("hInstApp", w.HINSTANCE),
                ("lpIDList", ctypes.c_void_p), ("lpClass", w.LPCWSTR), ("hkeyClass", w.HKEY), ("dwHotKey", w.DWORD),
                ("hIcon", w.HANDLE), ("hProcess", w.HANDLE)]


def ask_and_change(exes, mib: int | None) -> str | None:
    """`change` in a process of its own with administrator rights: Windows asks the user. Returns what went wrong."""
    with tempfile.TemporaryDirectory(prefix="vi-bench-") as tmp:
        report = Path(tmp) / "report.json"
        args = subprocess.list2cmdline(["-I", str(Path(__file__).resolve()), str(report), str(mib or 0), *exes])
        x = _Execute(cbSize=ctypes.sizeof(_Execute), fMask=0x40 | 0x400, lpVerb="runas", lpFile=sys.executable, lpParameters=args, nShow=0)
        shell = ctypes.WinDLL("shell32", use_last_error=True)
        if not shell.ShellExecuteExW(ctypes.byref(x)):
            code = ctypes.get_last_error()
            return "the administrator prompt was declined" if code == 1223 else f"Windows didn't start it with administrator rights (error {code})"
        k = ctypes.windll.kernel32
        k.WaitForSingleObject.argtypes, k.CloseHandle.argtypes = [w.HANDLE, w.DWORD], [w.HANDLE]
        k.WaitForSingleObject(x.hProcess, 30_000)
        k.CloseHandle(x.hProcess)
        try:
            return json.loads(report.read_text(encoding="utf-8")).get("error")
        except (OSError, json.JSONDecodeError):
            return "the change was not confirmed"


if __name__ == "__main__":   # started by ask_and_change
    error = None
    try:
        change(sys.argv[3:], int(sys.argv[2]) or None)
    except (OSError, NvError) as e:
        error = str(e)
    Path(sys.argv[1]).write_text(json.dumps({"error": error}), encoding="utf-8")
