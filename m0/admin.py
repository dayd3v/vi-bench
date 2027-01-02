"""The two things vi-bench needs an administrator for, asked for in one Windows prompt:

- 2 GB of shader memory in NVIDIA's driver (nvheap.py),
- the right to record frame times: the account joins Windows' own group "Performance Log Users". That counts from the
  next sign-in on; until then, and for whoever says no, the frame times come from inside the game (capture_m0.py).

The process with administrator rights does just that and ends. Nothing stays running with them."""
from __future__ import annotations

import contextlib
import ctypes
import json
import subprocess
import sys
import tempfile
from ctypes import wintypes as w
from pathlib import Path

GROUP = "S-1-5-32-559"   # Performance Log Users, whose name depends on Windows' language
ALREADY_IN = 1378
EVERYBODY = {"S-1-1-0", "S-1-5-4", "S-1-5-11"}   # Everyone, whoever is signed in at the PC, Authenticated Users


class _Execute(ctypes.Structure):
    _fields_ = [("cbSize", w.DWORD), ("fMask", w.ULONG), ("hwnd", w.HWND), ("lpVerb", w.LPCWSTR), ("lpFile", w.LPCWSTR),
                ("lpParameters", w.LPCWSTR), ("lpDirectory", w.LPCWSTR), ("nShow", ctypes.c_int), ("hInstApp", w.HINSTANCE),
                ("lpIDList", ctypes.c_void_p), ("lpClass", w.LPCWSTR), ("hkeyClass", w.HKEY), ("dwHotKey", w.DWORD),
                ("hIcon", w.HANDLE), ("hProcess", w.HANDLE)]


def _dll(name: str):
    return ctypes.WinDLL(name, use_last_error=True)


def _checked(ok, what: str) -> None:
    if not ok:
        raise OSError(0, f"{what} failed (error {ctypes.get_last_error()})")


@contextlib.contextmanager
def _sid(text: str):
    sid = ctypes.c_void_p()
    _checked(_dll("advapi32").ConvertStringSidToSidW(text, ctypes.byref(sid)), "reading the account's id")
    try:
        yield sid
    finally:
        _dll("kernel32").LocalFree(sid)


def _sid_text(sid) -> str:
    out = w.LPWSTR()
    _checked(_dll("advapi32").ConvertSidToStringSidW(ctypes.c_void_p(sid), ctypes.byref(out)), "writing the account's id")
    try:
        return out.value
    finally:
        _dll("kernel32").LocalFree(out)


def account() -> str:
    """The id (SID) of the account vi-bench runs on. An administrator's password may belong to another one."""
    k, a = _dll("kernel32"), _dll("advapi32")
    k.GetCurrentProcess.restype = w.HANDLE
    token, size = w.HANDLE(), w.DWORD()
    _checked(a.OpenProcessToken(w.HANDLE(k.GetCurrentProcess()), 0x8, ctypes.byref(token)), "asking for the account")   # TOKEN_QUERY
    try:
        a.GetTokenInformation(token, 1, None, 0, ctypes.byref(size))   # TokenUser
        buf = ctypes.create_string_buffer(size.value)
        _checked(a.GetTokenInformation(token, 1, buf, size, ctypes.byref(size)), "asking for the account")
        return _sid_text(ctypes.cast(buf, ctypes.POINTER(ctypes.c_void_p))[0])
    finally:
        k.CloseHandle(token)


def _group_name() -> str:
    name, domain = ctypes.create_unicode_buffer(256), ctypes.create_unicode_buffer(256)
    n, d, kind = w.DWORD(256), w.DWORD(256), w.DWORD()
    with _sid(GROUP) as sid:
        _checked(_dll("advapi32").LookupAccountSidW(None, sid, name, ctypes.byref(n), domain, ctypes.byref(d), ctypes.byref(kind)),
                 "finding the group Performance Log Users")
    return name.value


def is_member(who: str) -> bool:
    """Whether the account is in the group, by itself or with everybody, signed in again since or not."""
    net = _dll("netapi32")
    buf, got, total = ctypes.c_void_p(), w.DWORD(), w.DWORD()
    code = net.NetLocalGroupGetMembers(None, _group_name(), 0, ctypes.byref(buf), w.DWORD(-1), ctypes.byref(got), ctypes.byref(total), None)
    if code:
        raise OSError(0, f"reading the group failed (error {code})")
    try:
        return bool({who, *EVERYBODY} & {_sid_text(s) for s in ctypes.cast(buf, ctypes.POINTER(ctypes.c_void_p))[:got.value]})
    finally:
        net.NetApiBufferFree(buf)


def join(who: str) -> None:
    """Puts the account into the group. Needs an administrator."""
    with _sid(who) as sid:
        code = _dll("netapi32").NetLocalGroupAddMembers(None, _group_name(), 0, ctypes.byref(sid), 1)
    if code not in (0, ALREADY_IN):
        raise OSError(0, f"Windows refused to add the account to the group (error {code})")


def ask(exes=(), mib: int | None = None, who: str | None = None) -> dict[str, str | None]:
    """One prompt for both: the shader memory of `exes` (None: takes it back), and the group for the account `who`.
    Returns what went wrong with "shader_memory" and "recording", None where nothing did."""
    def both(why: str) -> dict[str, str | None]:
        return {"shader_memory": why if exes else None, "recording": why if who else None}

    with tempfile.TemporaryDirectory(prefix="vi-bench-") as tmp:
        report = Path(tmp) / "report.json"
        args = subprocess.list2cmdline(["-I", str(Path(__file__).resolve()), str(report), str(mib or 0), who or "-", *exes])
        x = _Execute(cbSize=ctypes.sizeof(_Execute), fMask=0x40 | 0x400, lpVerb="runas", lpFile=sys.executable, lpParameters=args, nShow=0)
        if not _dll("shell32").ShellExecuteExW(ctypes.byref(x)):
            code = ctypes.get_last_error()
            return both("the administrator prompt was declined" if code == 1223 else f"Windows didn't start it with administrator rights (error {code})")
        k = _dll("kernel32")
        k.WaitForSingleObject.argtypes, k.CloseHandle.argtypes = [w.HANDLE, w.DWORD], [w.HANDLE]
        k.WaitForSingleObject(x.hProcess, 30_000)
        k.CloseHandle(x.hProcess)
        try:
            return both("") | json.loads(report.read_text(encoding="utf-8"))
        except (OSError, json.JSONDecodeError):
            return both("the change was not confirmed")


def work(mib: int | None, who: str | None, exes: list[str]) -> dict[str, str | None]:
    """What the process with the rights does. One part's failure doesn't cost the other."""
    out: dict[str, str | None] = {"shader_memory": None, "recording": None}
    if exes:
        try:
            nvheap.change(exes, mib)
        except (OSError, nvheap.NvError) as e:
            out["shader_memory"] = str(e)
    if who:
        try:
            join(who)
        except OSError as e:
            out["recording"] = e.strerror or str(e)
    return out


sys.path.insert(0, str(Path(__file__).resolve().parent))   # started with -I, which leaves the script's folder out
import nvheap  # noqa: E402

if __name__ == "__main__":   # started by ask
    done = work(int(sys.argv[2]) or None, None if sys.argv[3] == "-" else sys.argv[3], sys.argv[4:])
    Path(sys.argv[1]).write_text(json.dumps(done), encoding="utf-8")
