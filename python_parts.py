"""Copies the parts of the embeddable Python that vi-bench's engine uses, and nothing else (package.ps1 runs it).

  python python_parts.py FULL OUT m0      FULL: the unpacked embeddable Python, with its python311.zip unpacked into FULL\\lib

What the engine imports is found by following every import, starting at its own files. The text encodings are all kept,
Windows picks one by the PC's language.
"""

import shutil
import subprocess
import sys
import zipfile
from modulefinder import ModuleFinder
from pathlib import Path

# imported by name from inside Python, where following the imports doesn't see it
HIDDEN = ["_strptime", "encodings"]
# only imported for things the engine never does: other archive formats, network, tests, help texts
UNUSED = ["_bz2", "_hashlib", "_lzma", "_socket", "_ssl", "_posixsubprocess", "asyncio", "bz2", "doctest", "email", "http", "lzma",
          "multiprocessing", "pydoc", "socket", "ssl", "test", "tkinter", "unicodedata", "unittest", "urllib.request", "xml"]
BASE = ["python.exe", "python311.dll", "vcruntime140.dll", "vcruntime140_1.dll", "LICENSE.txt"]


def main(full: Path, out: Path, engine: Path) -> None:
    lib = full / "lib"
    finder = ModuleFinder(path=[str(engine), str(lib), str(full)], excludes=UNUSED)
    for p in engine.glob("*.py"):
        if not p.name.startswith("test_"):
            finder.run_script(str(p))
    for name in HIDDEN:
        finder.import_hook(name)
    found = {Path(m.__file__) for m in finder.modules.values() if m.__file__}
    out.mkdir(parents=True, exist_ok=True)
    pure = sorted({p for p in found if p.is_relative_to(lib)} | set((lib / "encodings").glob("*.pyc")))
    with zipfile.ZipFile(out / "python311.zip", "w", zipfile.ZIP_DEFLATED, compresslevel=9) as z:
        for p in pure:
            z.writestr(zipfile.ZipInfo(p.relative_to(lib).as_posix()), p.read_bytes(), zipfile.ZIP_DEFLATED)
    native = [p.name for p in found if p.suffix == ".pyd"]
    if "_ctypes.pyd" in native:
        native.append("libffi-8.dll")
    for name in BASE + native:
        shutil.copy2(full / name, out / name)
    # the engine's own folder on the path: this Python ignores the script's folder otherwise
    (out / "python311._pth").write_text("python311.zip\n.\n..\n")
    names = ", ".join(sorted(p.stem for p in engine.glob("*.py") if not p.name.startswith("test_")))
    code = f"import sys; sys.path.insert(0, sys.argv[1]); import {names}, {', '.join(HIDDEN)}"
    if subprocess.run([str(out / "python.exe"), "-B", "-c", code, str(engine)], stdout=subprocess.DEVNULL).returncode:
        raise SystemExit("the engine doesn't start with these parts")
    print(f"Python: {len(pure)} modules, {', '.join(sorted(native))}")


if __name__ == "__main__":
    main(*(Path(a).resolve() for a in sys.argv[1:4]))
