"""Mutes one program in the Windows volume mixer, and puts it back.

The game still makes its sound, so it does the same work as with sound on. Windows remembers a program's mute after
it has closed: what vi-bench muted is therefore set back when the run ends, and kept in a file until then, so a run
that was cut off is put right by the next one."""

from __future__ import annotations

import contextlib
import ctypes
import json
import threading
import uuid
from pathlib import Path

CLSCTX_ALL = 23
RENDER, ACTIVE = 0, 1
CLSID_ENUMERATOR = "BCDE0395-E52F-467C-8E3D-C4579291692E"
IID_ENUMERATOR = "A95664D2-9614-4F35-A746-DE8DB63617E6"
IID_MANAGER2 = "77AA99A0-1BD6-484F-8BC7-2C654C9A9B6F"
IID_CONTROL2 = "BFB7FF88-7239-4FC9-8FA2-07C950BE9C6D"
IID_VOLUME = "87CE5498-68D6-44E5-9215-6DA47EF883D8"


def guid(s: str):
    return (ctypes.c_ubyte * 16).from_buffer_copy(uuid.UUID(s).bytes_le)


def call(obj: ctypes.c_void_p, slot: int, *args) -> None:
    """Calls a COM method by its place in the interface. Every argument must be a ctypes value."""
    table = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    ctypes.WINFUNCTYPE(ctypes.HRESULT, ctypes.c_void_p, *(type(x) for x in args))(table[slot])(obj, *args)


def release(obj: ctypes.c_void_p) -> None:
    table = ctypes.cast(obj, ctypes.POINTER(ctypes.POINTER(ctypes.c_void_p))).contents
    ctypes.WINFUNCTYPE(ctypes.c_ulong, ctypes.c_void_p)(table[2])(obj)


@contextlib.contextmanager
def got(obj: ctypes.c_void_p, slot: int, *args):
    """The interface a method hands out as its last argument, released afterwards."""
    out = ctypes.c_void_p()
    call(obj, slot, *args, ctypes.pointer(out))
    try:
        yield out
    finally:
        if out:
            release(out)


def count(obj: ctypes.c_void_p) -> int:
    n = ctypes.c_int()
    call(obj, 3, ctypes.pointer(n))
    return n.value


@contextlib.contextmanager
def com():
    ole = ctypes.OleDLL("ole32")
    ole.CoInitializeEx(None, 0)
    try:
        yield ole
    finally:
        ctypes.WinDLL("ole32").CoUninitialize()


def each_volume(ole, pid: int):
    """The volume control of every sound session the process has, on every output that is switched on."""
    enum = ctypes.c_void_p()
    ole.CoCreateInstance(guid(CLSID_ENUMERATOR), None, CLSCTX_ALL, guid(IID_ENUMERATOR), ctypes.byref(enum))
    try:
        with got(enum, 3, ctypes.c_int(RENDER), ctypes.c_uint(ACTIVE)) as outputs:
            for i in range(count(outputs)):
                try:
                    with got(outputs, 4, ctypes.c_uint(i)) as dev, \
                            got(dev, 3, ctypes.pointer(guid(IID_MANAGER2)), ctypes.c_uint(CLSCTX_ALL), ctypes.c_void_p()) as man, \
                            got(man, 5) as sessions:
                        for j in range(count(sessions)):
                            with got(sessions, 4, ctypes.c_int(j)) as ctl, \
                                    got(ctl, 0, ctypes.pointer(guid(IID_CONTROL2))) as ctl2:
                                p = ctypes.c_uint()
                                call(ctl2, 14, ctypes.pointer(p))
                                if p.value == pid:
                                    with got(ctl, 0, ctypes.pointer(guid(IID_VOLUME))) as vol:
                                        yield vol
                except OSError:
                    continue   # an output that was just unplugged
    finally:
        release(enum)


def is_muted(vol: ctypes.c_void_p) -> bool:
    m = ctypes.c_int()
    call(vol, 6, ctypes.pointer(m))
    return bool(m.value)


def set_mute(vol: ctypes.c_void_p, on: bool) -> None:
    call(vol, 5, ctypes.c_int(on), ctypes.c_void_p())


class Mute:
    """Keeps a running game muted until stop(). With on=False it only sets back what an earlier run left muted.

    note is the file that holds the programs vi-bench muted. A game the user had muted isn't in it and stays muted."""

    def __init__(self, pid: int, exe: str, on: bool, note: Path):
        self.pid, self.exe, self.on, self.note = pid, str(exe).lower(), on, note
        self.error: str | None = None
        self._end = threading.Event()
        self._th = None
        if on or self.exe in self._noted():
            self._th = threading.Thread(target=self._run, daemon=True)
            self._th.start()

    def _noted(self) -> list[str]:
        try:
            d = json.loads(self.note.read_text(encoding="utf-8"))
            return d if isinstance(d, list) else []
        except (OSError, ValueError):
            return []

    def _write(self, ours: bool) -> None:
        names = [n for n in self._noted() if n != self.exe] + [self.exe] * ours
        self.note.parent.mkdir(parents=True, exist_ok=True)
        self.note.write_text(json.dumps(names), encoding="utf-8")

    def _set(self, ole, on: bool) -> int:
        """Mutes or sets back every session of the game; how many it has."""
        n = 0
        for vol in each_volume(ole, self.pid):
            n += 1
            if on and not is_muted(vol):
                if self.exe not in self._noted():
                    self._write(True)   # first, so a cut-off run can't leave a mute nobody knows of
                set_mute(vol, True)
            elif not on:
                set_mute(vol, False)
        return n

    def _run(self) -> None:
        try:
            with com() as ole:
                found = 0
                while self.on and not self._end.is_set():
                    found = self._set(ole, True)
                    self._end.wait(2 if found else 0.2)   # later too: the game can open another session
                while not self.on and not found and not self._end.is_set():
                    found = self._set(ole, False)
                    self._end.wait(0.5)
                if self.exe in self._noted() and self._set(ole, False):
                    self._write(False)
        except OSError as e:
            self.error = str(e)

    def stop(self) -> bool:
        """Call while the game still runs: afterwards Windows keeps the mute. False: the game is still muted."""
        if self._th is None:
            return True
        self._end.set()
        self._th.join(5)
        return not self._th.is_alive() and self.exe not in self._noted()
