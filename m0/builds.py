"""vi-bench builds: what a runner folder is, how to start it, and getting it ready (Windows, stdlib only).

- detect(folder): family, runner exe, name, version, VISE and agent state, how it can be launched, the
  PortWatch Lab build it most likely is, and what is missing.
- How a build starts: as its family's module says (launch.py), so a known build needs no launch by hand. A build
  that was started the normal way with the agent in it has a record of that launch, which is used instead.
- prepare(folder): installs the vi-bench agent and scene script.
- Lab builds: PortWatch's public build list, cached for 12 hours.

Family knowledge lives in modules/ (modules.py). The family is read from the runner exe (the data-folder variable
it reads), never from docs.
"""

from __future__ import annotations

import calendar
import contextlib
import hashlib
import json
import os
import re
import shutil
import subprocess
import time
from pathlib import Path

import launch
import launchers
import modules

STATE = launch.STATE
LAB_BUILDS_URL = "https://portwatch-vi.xyz/api/lab/builds"
LAB_REPORT_URL = "https://portwatch-vi.xyz/lab/#report"

# What vi-bench knows about build families is data (modules/, read by modules.py); this file names none.
FAMILIES = modules.FAMILIES

# The scene script runs in vi-bench's own library, which the runner loads under this name. A build that has VISE
# (github.com/letilav0/VISE), a script extender for mods, already has a file of that name: there vi-bench is a plugin
# of VISE's, and VISE stays as it is.
LOADER = "xinput1_4.dll"
VISE_VERSION = "1.1.0"   # the one vi-bench was tested with

NOT_RUNNERS = re.compile(r"launcher|setup|unins|crash|redist|helper|updater|dxwebsetup|quicksfv", re.I)


# ---------------------------------------------------------------------------------------------
# small helpers

def _text(p: Path, limit: int = 200_000) -> str:
    try:
        with p.open(encoding="utf-8", errors="replace") as f:
            return f.read(limit)
    except OSError:
        return ""


def _git(folder: Path, *args: str) -> str | None:
    if not (folder / ".git").exists():
        return None
    try:
        r = subprocess.run(["git", "-C", str(folder), *args], capture_output=True, text=True, timeout=10)
        return r.stdout.strip() or None if r.returncode == 0 else None
    except (OSError, subprocess.SubprocessError):
        return None


# A build identity some runners keep in their exe: VODKA's release script embeds
# "VODKA-BUILD-ID:<12-char commit>[+suffix]-<UTC yyyymmddHHMMSS>;" ("dev" in a plain cargo build).
BUILD_ID_RE = re.compile(rb"([A-Z][A-Z0-9]{1,15})-BUILD-ID:([0-9A-Za-z+._-]{1,80});")


def exe_facts(p: Path) -> tuple[str | None, str | None]:
    """(short content hash, embedded build id) in one read of the exe. The hash tells two builds with the same
    version apart; the build id names the commit and the time it was built."""
    try:
        h, found, tail = hashlib.sha256(), None, b""
        with p.open("rb") as f:
            for chunk in iter(lambda: f.read(1 << 20), b""):
                h.update(chunk)
                if found is None:
                    m = BUILD_ID_RE.search(tail + chunk)
                    if m:
                        found = m.group(2).decode("ascii")
                    tail = chunk[-120:]
        return h.hexdigest()[:12], found
    except OSError:
        return None, None


def file_id(p: Path) -> str | None:
    return exe_facts(p)[0]


def build_identity(version: str | None, build_id: str | None, exe_id: str | None, exe_modified: str | None) -> dict:
    """The exact build, readable: the version, then the commit and when it was built (from the build id),
    else the exe's hash and date. {"commit", "built" (local "YYYY-MM-DD HH:MM"), "exact"}."""
    commit = built = None
    m = re.fullmatch(r"([0-9a-f]{7,40})(\+[0-9A-Za-z._-]+)?-(\d{14})", build_id or "")
    if m:
        commit = m.group(1)[:7] + (m.group(2) or "")
        try:
            utc = time.strptime(m.group(3), "%Y%m%d%H%M%S")
            built = time.strftime("%Y-%m-%d %H:%M", time.localtime(calendar.timegm(utc)))
        except ValueError:
            built = None
    parts = [version or ""]
    if commit:
        parts += [commit, f"built {built}" if built else ""]
    elif build_id:
        parts.append(f"build {build_id}")
    elif exe_id:
        parts += [f"exe {exe_id[:8]}", f"from {exe_modified}" if exe_modified else ""]
    return {"commit": commit, "built": built, "exact": " · ".join(x for x in parts if x)}


def norm(s: str) -> str:
    return re.sub(r"[^a-z0-9]", "", s.lower())


# ---------------------------------------------------------------------------------------------
# what a folder is

_MENTIONS: dict[tuple, bool] = {}


def _exe_mentions(p: Path, needle: bytes, whole: bool = False) -> bool:
    """Whether the exe holds the text `needle` (cached per file size and time). `whole`: at least once not as the
    end of a longer name. Compilers pack texts without a gap, so what comes before one place proves nothing."""
    try:
        st = p.stat()
    except OSError:
        return False
    key = (str(p), st.st_size, st.st_mtime_ns, needle, whole)
    rx = re.compile((rb"(?<![A-Za-z0-9_])" if whole else b"") + re.escape(needle))
    if key not in _MENTIONS:
        found, tail = False, b""
        try:
            with p.open("rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    buf = tail + chunk
                    # a match at the very start of the tail was already judged, with the byte before it, last time
                    if rx.search(buf, 1 if tail else 0):
                        found = True
                        break
                    tail = buf[-len(needle):]
        except OSError:
            pass
        _MENTIONS[key] = found
    return _MENTIONS[key]


def _runtime_of(exe: Path) -> Path:
    return exe.with_name(f"{exe.stem}_runtime.dll")


def _reads(exe: Path, needle: bytes, whole: bool = False) -> bool:
    """Whether the runner reads that name: the exe, or the runtime DLL it is only a shell for (`<name>_runtime.dll`
    beside `<name>.exe`: a converted game whose runtime is a library of its own)."""
    return any(_exe_mentions(p, needle, whole) for p in (exe, _runtime_of(exe)))


_NAMED: dict[tuple, frozenset] = {}


def _families_named(p: Path) -> frozenset:
    """The families whose data-folder variable stands in this file, read once (cached per file size and time): one
    pass however many families there are. What the names end in is found first, then what stands before it."""
    try:
        st = p.stat()
    except OSError:
        return frozenset()
    names = {fam: spec.data_dir_env.encode("ascii") for fam, spec in FAMILIES.items()}
    key = (str(p), st.st_size, st.st_mtime_ns, tuple(names.items()))
    if key not in _NAMED:
        end = os.path.commonprefix([n[::-1] for n in names.values()])[::-1]
        longest, found, tail = max(map(len, names.values())) + 1, set(), b""
        try:
            with p.open("rb") as f:
                for chunk in iter(lambda: f.read(1 << 20), b""):
                    buf = tail + chunk
                    at = buf.find(end)
                    while at >= 0:
                        if tail and at + len(end) < longest:   # judged last time, with what stood before it
                            at = buf.find(end, at + 1)
                            continue
                        before = buf[max(0, at + len(end) - longest):at + len(end)]
                        for fam, n in names.items():   # not as the end of a longer name, see _exe_mentions
                            if before.endswith(n) and not re.fullmatch(rb"[A-Za-z0-9_]", before[:-len(n)][-1:]):
                                found.add(fam)
                        at = buf.find(end, at + 1)
                    tail = buf[-(longest + len(end)):]
        except OSError:
            pass
        _NAMED[key] = frozenset(found)
    return _NAMED[key]


def family_of_exe(exe: Path) -> str | None:
    """The family is read from the exe that is started, never from the folder's docs, its layout or another exe in
    it: a family's entry is only safe when this exe reads that family's data-folder variable, because that variable
    is what keeps a run off the user's saves. (Builds often carry another family's folders and docs.)"""
    named = _families_named(exe) | _families_named(_runtime_of(exe))
    found = [fam for fam in FAMILIES if fam in named]
    if found:   # two engines of one project can read the same variable: then the family that names this exe is meant
        name = exe.name.lower()
        mine = [fam for fam in found if (FAMILIES[fam].exe or name).lower() == name]
        return next((fam for fam in mine if FAMILIES[fam].exe), (mine or found)[0])
    # A runner the modules know by name, with the variable packed right behind another text
    known = {b["family"] for b in modules.BUILDS.values() if (b.get("exe") or "").lower() == exe.name.lower()}
    return next((fam for fam, spec in FAMILIES.items() if fam in known and _reads(exe, spec.data_dir_env.encode("ascii"))), None)


def family_of(folder: Path) -> str | None:
    exe = runner_exe(folder, title_of(folder))
    return family_of_exe(exe) if exe else None


def pe_imports(p: Path) -> list[str]:
    """The DLL names in an exe's import directory (PE32+), lower case; [] if it can't be read."""
    import struct
    try:
        with p.open("rb") as f:
            d = f.read(4 << 20)   # headers and the import directory sit near the start; read more if not
            pe = struct.unpack_from("<I", d, 0x3C)[0]
            if d[pe:pe + 4] != b"PE\0\0":
                return []
            nsec, optsz = struct.unpack_from("<H", d, pe + 6)[0], struct.unpack_from("<H", d, pe + 20)[0]
            opt = pe + 24
            if struct.unpack_from("<H", d, opt)[0] != 0x20B:
                return []
            rva = struct.unpack_from("<I", d, opt + 120)[0]
            secs = [struct.unpack_from("<IIII", d, opt + optsz + i * 40 + 8) for i in range(nsec)]

            def read(r: int, n: int) -> bytes:
                for vs, va, rs, ro in secs:
                    if va <= r < va + max(vs, rs):
                        f.seek(r - va + ro)
                        return f.read(n)
                return b""
            out, i = [], 0
            while i < 4096:
                e = read(rva + i * 20, 20)
                if len(e) < 20 or struct.unpack_from("<I", e, 12)[0] == 0:
                    break
                name = read(struct.unpack_from("<I", e, 12)[0], 256).split(b"\0", 1)[0]
                out.append(name.decode("latin1").lower())
                i += 1
            return out
    except (OSError, struct.error):
        return []


SOURCE_FILE = ("vi-bench", "source.json")   # an optional note in a build's folder: which Lab build and release it is


def source_of(folder: Path) -> dict | None:
    """That note, from the build's runner folder or one above it."""
    for d in [folder, *list(folder.parents)[:3]]:
        p = d.joinpath(*SOURCE_FILE)
        if p.is_file():
            try:
                return json.loads(p.read_text(encoding="utf-8"))
            except (OSError, json.JSONDecodeError):
                return None
    return None


# Folders of a package that never hold its runner; some have thousands of files
NOT_RUNNER_DIRS = {"vi-bench", "plugins", "scripts", "dlss", "fsr", "xess", "streamline", "licenses", "data", "cache", "logs",
                   "shader-replace", "d3d12", "mods", "docs", "assets", "src", "crates", "node_modules", ".git",
                   "deps", "incremental", ".fingerprint"}


def inner_folders(folder: Path, depth: int = 4) -> list[Path]:
    """`folder` and the folders in it that could hold a runner, the outer ones first."""
    out, level = [folder], [folder]
    for _ in range(depth):
        inside = []
        for d in level:
            try:
                inside += sorted(Path(e.path) for e in os.scandir(d) if e.is_dir() and e.name.lower() not in NOT_RUNNER_DIRS
                                 and not (e.name.lower() == "build" and d.name.lower() in ("release", "debug")))
            except OSError:
                continue
        out += inside
        level = inside
    return out


def find_runner(folder: Path, depth: int = 4) -> Path | None:
    """The folder with the runner inside a package. A package's own launcher names the family's variables too, so of
    the folders vi-bench knows, one whose exe can load VISE (imports xinput1_4.dll) comes first, then one that holds the
    text only the runner itself has (the family's `runner_text`). Without a known one: any folder with an exe that imports it."""
    cands = [d for d in inner_folders(folder, depth) if any(d.glob("*.exe"))]
    known = [d for d in cands if family_of(d)]
    known.sort(key=lambda d: not (d / "vi-bench").is_dir())   # of two copies, the one vi-bench was used with

    def loads_vise(d: Path) -> bool:
        return any("xinput1_4.dll" in pe_imports(p) for p in d.glob("*.exe"))
    def is_runner(d: Path) -> bool:
        exe = runner_exe(d)
        spec = FAMILIES.get(family_of_exe(exe) or "") if exe else None
        return bool(spec and spec.runner_text and _reads(exe, spec.runner_text.encode("utf-8")))
    return (next(filter(loads_vise, known), None) or next(filter(is_runner, known), None) or next(iter(known), None)
            or next(filter(loads_vise, cands), None))


def runner_exe(folder: Path, name_hint: str = "") -> Path | None:
    named = modules.build_info((source_of(folder) or {}).get("lab_id")).get("exe")
    if named and (folder / named).is_file():
        return folder / named
    exes = [p for p in folder.glob("*.exe") if not NOT_RUNNERS.search(p.name)]
    if not exes:
        return None
    # The runtime, not a launcher beside it (ReVIve: revive.exe sets VICTORYX_DATA_DIR and starts
    # revive-runtime.exe). The runtime imports xinput1_4.dll, which is also the only way VISE gets in.
    runtimes = [p for p in exes if "xinput1_4.dll" in pe_imports(p)]
    exes = runtimes or exes
    # The family's own runner, when the folder has several exes: the release ships larp.exe (x86-64-v3) and
    # larp-znver5.exe (Zen 5), and the larger file is not the one for every CPU.
    for p in exes:
        spec = FAMILIES.get(family_of_exe(p) or "")
        if spec and spec.exe and p.name.lower() == spec.exe.lower():
            return p
    # A name the modules give to a runner of this family (a build that ships a second one for some CPUs, or for testing)
    names = {(b["family"], b["exe"].lower()) for b in modules.BUILDS.values() if b.get("exe") and b.get("family")}
    for p in exes:
        if len(exes) > 1 and (family_of_exe(p), p.name.lower()) in names:
            return p
    for p in exes:
        if name_hint and norm(p.stem) == norm(name_hint):
            return p
    return max(exes, key=lambda p: p.stat().st_size)


GENERIC_DIRS = {"bin", "release", "debug", "diag", "x64", "win64", "build", "dist", "target", "runtime", "native", "extract"}


def own_folder(runner: str | Path) -> str:
    """The folder that names a build, skipping generic ones: Larp\\bin is "Larp", kelvaroq\\bin\\native "kelvaroq"."""
    p = Path(runner)
    while p.name.lower() in GENERIC_DIRS and p.parent != p:
        p = p.parent
    return p.name or Path(runner).name


def name_and_version(folder_name: str) -> tuple[str, str | None]:
    """What a folder called like the download says: "x-v1.2.3" is ("x", "1.2.3"); any other name is itself."""
    m = re.fullmatch(r"(.*?[A-Za-z].*?)[-_ ]v?(\d+(?:\.\d+)+(?:-(?!win64)[0-9A-Za-z.]+)?)(?:[-_]win64)?", folder_name, re.I)
    return (m.group(1), m.group(2)) if m else (folder_name, None)


def title_of(folder: Path) -> str:
    for line in _text(folder / "README.md", 20_000).splitlines():
        m = re.match(r"#\s+(.+)", line.strip())
        if m:
            t = re.sub(r"[*_`\[\]]|\(.*?\)|<.*?>", "", m.group(1)).strip()
            if t:
                return t
    return own_folder(folder)


def version_of(folder: Path) -> str | None:
    for line in _text(folder / "CHANGELOG.md", 20_000).splitlines():
        m = re.match(r"##\s*\[?v?(\d+(?:\.\d+)+[^\s\]]*)", line.strip())
        if m:
            return m.group(1)
    return None


def vise_loader(folder: Path) -> str:
    """The name this build loads the agent, or VISE, by."""
    spec = FAMILIES.get(family_of(folder) or "")
    return spec.vise_loader if spec and spec.vise_loader else LOADER


def own_host(folder: Path) -> Path | None:
    """vi-bench's own way into the game, when the build has that instead of VISE: the agent under the loader's name."""
    p = folder / vise_loader(folder)
    try:
        # VISE's loader is far smaller, and only the agent writes this log
        return p if p.stat().st_size > 500_000 and b"vi-bench.log" in p.read_bytes() else None
    except OSError:
        return None


def agent_file(folder: Path) -> Path:
    """Where the agent belongs in a build, whether it is there or not."""
    return folder / "plugins" / "vibench.asi" if vise_state(folder)["installed"] else folder / vise_loader(folder)


def has_agent(folder: Path) -> bool:
    return bool(own_host(folder)) or (vise_state(folder)["installed"] and agent_file(folder).is_file())


def taken(folder: Path) -> str | None:
    """Why the agent can't go into a build: another mod has its file name."""
    p = agent_file(folder)
    if p.suffix == ".dll" and p.is_file() and not own_host(folder):
        return f"{p} belongs to another mod; vi-bench won't replace it."
    return None


def host_log(folder: Path) -> Path:
    """Where the scene script's lines are."""
    return folder / ("vi-bench.log" if own_host(folder) else "vise.log")


def vise_state(folder: Path) -> dict:
    """The build's own VISE, if it has one."""
    if not (folder / "vise_core.dll").is_file() or not (folder / vise_loader(folder)).is_file() or own_host(folder):
        return {"installed": False}
    ver = None
    try:
        ver = json.loads(_text(folder / "vise-bundle.json")).get("version")
    except (json.JSONDecodeError, AttributeError):
        pass
    return {"installed": True, "version": ver, "luau": (folder / "plugins" / "vise-luau.asi").is_file()}


# ---------------------------------------------------------------------------------------------
# launch records

# What a launch record keeps: Windows' own variables, those of graphics and input layers, and the runner's. Anything
# else in the environment the game was once started from (tokens, API keys, an editor's handles) is never stored and
# never passed on. The agent plugin applies the same rule when it records (agent-plugin/src/lib.rs, keep_env).
SYSTEM_ENV = re.compile(r"^(ALLUSERSPROFILE|APPDATA|COMPUTERNAME|COMSPEC|COMMONPROGRAM(FILES|FILES\(X86\)|W6432)|DRIVERDATA|"
                        r"HOMEDRIVE|HOMEPATH|LOCALAPPDATA|LOGONSERVER|NUMBER_OF_PROCESSORS|OS|PATH|PATHEXT|"
                        r"PROCESSOR_(ARCHITECTURE|ARCHITEW6432|IDENTIFIER|LEVEL|REVISION)|PROGRAM(DATA|FILES|FILES\(X86\)|W6432)|"
                        r"PSMODULEPATH|PUBLIC|SESSIONNAME|SYSTEMDRIVE|SYSTEMROOT|TEMP|TMP|USERDOMAIN|"
                        r"USERDOMAIN_ROAMINGPROFILE|USERNAME|USERPROFILE|WINDIR|(VK|VKD3D|DXVK|SDL)_\w+)$", re.I)


def clean_env(env: dict) -> dict:
    # a runner's variables share a prefix with its folders': known families', and any other's (<P>_DATA_DIR, <P>_GAME_DIR)
    prefixes = {f.prefix.upper() for f in FAMILIES.values()}
    prefixes |= {m.group(1) for k in env if (m := re.match(r"([A-Z][A-Z0-9_]*)_(DATA|GAME)_DIR$", k.upper()))}
    own = tuple(p + "_" for p in prefixes)
    return {k: v for k, v in env.items() if SYSTEM_ENV.match(k) or k.upper().startswith(own)}


def own_record_path(folder: Path) -> Path | None:
    """The folder's own launch record. One that starts an exe elsewhere or one that is gone (a copied or renamed
    build folder, a renamed exe) isn't its own. Of several, the one of the exe the folder is recognised by."""
    folder, mine = Path(folder).resolve(), []
    for p in sorted((folder / "vi-bench").glob("launch-*.json")):
        try:
            exe = Path(json.loads(p.read_text(encoding="utf-8"))["exe"])
        except (OSError, ValueError, KeyError, TypeError):
            continue
        if exe.is_file() and exe.resolve().is_relative_to(folder):
            mine.append((p, exe.name.lower()))
    if len(mine) > 1:
        best = runner_exe(folder, title_of(folder))
        mine.sort(key=lambda m: not best or m[1] != best.name.lower())
    return mine[0][0] if mine else None


def load_launch(folder: Path) -> dict | None:
    """How to start this folder's runner: its own record while the game it starts is still there, else what its
    family's module says (launch.py). None: no known family, or the game's folder wasn't found."""
    folder = Path(folder).resolve()
    own = own_record_path(folder)
    if own:
        rec = json.loads(own.read_text(encoding="utf-8"))
        fam = FAMILIES.get(family_of_exe(Path(rec["exe"])) or "")
        env = clean_env(rec.get("env", {}))
        if env != rec.get("env"):   # recorded before vi-bench cleaned records: cleaned once, in place
            rec["env"] = env
            launch.write_json(own, rec)
        game = env.get(fam.game_dir_env) if fam else None
        if not fam or not game or launch.game_in(Path(game)):
            if fam:
                launch.learn(fam, rec)
            return rec
    exe = runner_exe(folder, title_of(folder))
    fam = FAMILIES.get(family_of_exe(exe) or "") if exe else None
    if not fam:
        return None
    windows = {k: v for k, v in os.environ.items() if SYSTEM_ENV.match(k)}
    return launch.known(folder, fam, exe, windows, lambda k: _reads(exe, k.encode("ascii")))


# ---------------------------------------------------------------------------------------------
# PortWatch Lab builds

def download(url: str, seconds: int) -> bytes:
    """What `url` serves, by the curl that comes with Windows: a release's Python then needs no network and TLS parts."""
    curl = Path(os.environ.get("SYSTEMROOT", r"C:\Windows")) / "System32" / "curl.exe"
    try:
        r = subprocess.run([curl, "-fsSL", "--proto", "=https", "--connect-timeout", "10", "--max-time", str(seconds),
                            "-A", "vi-bench", url], capture_output=True, stdin=subprocess.DEVNULL, creationflags=subprocess.CREATE_NO_WINDOW)
    except OSError as e:
        raise OSError(f"{curl} can't be started: {e}") from e
    if r.returncode:
        raise OSError(r.stderr.decode(errors="replace").strip() or f"curl error {r.returncode}")
    return r.stdout


def lab_builds(max_age_s: float = 12 * 3600, offline: bool = False) -> list[dict]:
    cache = STATE / "lab-builds.json"
    failed = STATE / "lab-builds.failed"   # not asked again for five minutes: offline, every build's check would wait for it
    with contextlib.suppress(OSError):
        offline = offline or -2 <= time.time() - failed.stat().st_mtime < 300   # a file just written can be a moment ahead of the clock
    try:
        if cache.is_file() and (offline or time.time() - cache.stat().st_mtime < max_age_s):
            return json.loads(cache.read_text(encoding="utf-8")).get("builds", [])
    except (OSError, json.JSONDecodeError):
        pass
    if not offline:
        try:
            data = json.loads(download(LAB_BUILDS_URL, 10))
            launch.write_json(cache, {"builds": [{k: b.get(k) for k in ("id", "name", "repo", "status")} for b in data.get("builds", [])]})
            return data.get("builds", [])
        except (OSError, ValueError, AttributeError):   # the last: an answer that isn't the list
            with contextlib.suppress(OSError):
                failed.parent.mkdir(parents=True, exist_ok=True)
                failed.touch()
    try:
        return json.loads(cache.read_text(encoding="utf-8")).get("builds", [])
    except (OSError, json.JSONDecodeError):
        return []


def lab_match(builds: list[dict], repo: str | None, names: list[str]) -> dict | None:
    """The Lab build this most likely is: by git repository first, then by name. Open builds win."""
    order = {"testing": 0, "nominated": 1}
    builds = sorted(builds, key=lambda b: order.get(b.get("status"), 2))
    if repo:
        m = re.search(r"([^/:]+/[^/]+?)(?:\.git)?/?$", repo)
        if m:
            slug = m.group(1).lower()
            for b in builds:
                if (b.get("repo") or "").lower() == slug:
                    return {**b, "match": "repo"}
    for n in filter(None, (norm(x) for x in names)):
        for b in builds:
            if n in (norm(b.get("id") or ""), norm(b.get("name") or "")):
                return {**b, "match": "name"}
    return None


# ---------------------------------------------------------------------------------------------
# detect and prepare

def detect(folder: str | Path, lab: bool = True, hash_exe: bool = True) -> dict:
    folder = Path(folder).resolve()
    out: dict = {"folder": str(folder), "exists": folder.is_dir()}
    if not folder.is_dir():
        return {**out, "ready": False, "problems": ["The folder does not exist."]}
    title = title_of(folder)
    rec = load_launch(folder)
    exe = Path(rec["exe"]) if rec else runner_exe(folder, title)   # what a run starts
    fam = family_of_exe(exe) if exe else None
    repo = _git(folder, "remote", "get-url", "origin")
    exe_id, build_id = exe_facts(exe) if exe and hash_exe else (None, None)
    src = source_of(folder)
    other = launchers.note_of(folder, launch.launcher_homes()) or {}
    called, in_name = name_and_version(own_folder(folder))
    version = version_of(folder) or (src or {}).get("tag") or other.get("version") or in_name
    if src and src.get("name") and title in (own_folder(folder), folder.parent.name):
        title = src["name"]   # builds\<id>\<tag> has no README title: the Lab's name
    modified = time.strftime("%Y-%m-%d %H:%M", time.localtime(exe.stat().st_mtime)) if exe else None
    out.update({
        "family": fam, "family_title": FAMILIES[fam].title if fam else None, "name": title,
        "label": own_folder(folder),
        "version": version, "exe": str(exe) if exe else None,
        "exe_id": exe_id, "build_id": build_id, "exe_modified": modified,
        **build_identity(version, build_id, exe_id, modified),
        "git": {"remote": repo, "commit": _git(folder, "rev-parse", "--short", "HEAD")} if repo else None,
        "launcher": other.get("launcher"),   # the program that installed it, when that is a known one
        "vise": vise_state(folder),
        "source": {k: src.get(k) for k in ("lab_id", "repo", "tag", "release_url", "asset", "sha256_checked")} if src else None,
    })
    from bench import PLUGIN_BUILD, SCRIPT_SRC, strip_token  # noqa: PLC0415 (bench imports this module)
    plugin = agent_file(folder)
    script = folder / "scripts" / SCRIPT_SRC.name
    out["agent"] = {
        "installed": has_agent(folder),
        "current": has_agent(folder) and PLUGIN_BUILD.is_file() and plugin.read_bytes() == PLUGIN_BUILD.read_bytes(),
        "script": script.is_file() and strip_token(_text(script, 10_000_000)) == strip_token(_text(SCRIPT_SRC, 10_000_000)),
    }
    rec = rec if fam else None
    out["launch"] = {"how": "missing" if not rec else "known" if rec.get("known") else "recorded"}
    game_dir = None
    if rec and fam:
        game_dir = rec["env"].get(FAMILIES[fam].game_dir_env)
    out["game_dir"] = game_dir
    out["rt"] = None
    if rec and fam:
        out["rt"] = FAMILIES[fam].rt_of(rec["env"])
    if src and src.get("lab_id"):
        known = next((b for b in lab_builds(offline=not lab) if b.get("id") == src["lab_id"]), {})
        out["lab"] = {"id": src["lab_id"], "name": known.get("name") or src.get("name"), "repo": src.get("repo"),
                      "status": known.get("status"), "match": "download"}
    else:
        names = [title, own_folder(folder), called, folder.name, re.sub(r"[-_]?win64$", "", folder.name, flags=re.I)]
        if exe and exe.stem.lower() not in FAMILIES:
            names.append(exe.stem)   # a family's own exe name says nothing: any fork can have it
        # without PortWatch's list (a fresh PC, no network) a build with a module of its own is still known
        known = {b.get("id"): b for b in lab_builds(offline=not lab)}
        m = (({**(known.get(other["lab"]) or {"id": other["lab"], "name": other["lab"]}), "match": "launcher"} if other.get("lab") else None)
             or lab_match(list(known.values()), repo or (src or {}).get("repo") or other.get("repo"), names)
             or lab_match([{"id": i, "name": i} for i in modules.BUILDS], None, names))
        out["lab"] = {k: m.get(k) for k in ("id", "name", "repo", "status", "match")} if m else None
        if m and in_name and title == own_folder(folder):   # "x-1.2.3" without a README: PortWatch's name, and the version apart
            out["name"] = m.get("name") or called
    out["module"] = modules.build_info((out.get("lab") or {}).get("id")) or None

    problems, fixable, needs = [], [], []   # needs: what the user has to show vi-bench once
    if not exe:
        problems.append("No runner exe in this folder.")
    if not fam:
        problems.append("No module for this kind of build yet. vi-bench knows: "
                        + "; ".join(f.title for f in FAMILIES.values()) + ".")
    if (out["module"] or {}).get("status") == "unsupported":
        problems.append(f"vi-bench can't run this build. {out['module'].get('note') or ''}".strip())
    if out["vise"]["installed"] and not out["vise"]["luau"]:
        problems.append(f"This build has VISE {out['vise']['version'] or '(version unknown)'} without its Luau plugin (plugins\\vise-luau.asi), which vi-bench needs there. "
                        "Install that plugin, or take VISE out of the build: vi-bench works without it.")
    if why := taken(folder):
        problems.append(why)
    out["notes"] = []
    if (out["module"] or {}).get("status") == "untested":
        out["notes"].append("vi-bench knows this build but nobody has tried it yet.")
    if out["vise"].get("version") not in (None, VISE_VERSION):
        out["notes"].append(f"This build has its own VISE {out['vise']['version']}, which vi-bench leaves alone. It was made and tested with {VISE_VERSION}: "
                            "if the scenes don't start, that may be why.")
    if exe and (why := no_d3d12(exe)):
        out["notes"].append(why)
    if exe and not has_dlss(folder):
        out["notes"].append(NO_DLSS + ".")
    if not out["agent"]["installed"]:
        fixable.append("The vi-bench agent and scene script aren't installed yet.")
    elif not out["agent"]["current"] or not out["agent"]["script"]:
        # every run installs them before starting the game (bench.install), so this doesn't hold a run up
        out["notes"].append("A newer vi-bench agent or scene script is installed at the next run.")
    if fam and exe and not rec:
        needs.append("game_folder")
        problems.append("vi-bench can't find the game. Choose its folder once (the one with "
                        f"{FAMILIES[fam].launch['game_exe']}); it counts for every build.")
    out["needs"] = needs
    out["problems"], out["fixable"] = problems, fixable
    out["ready"] = not problems and not fixable
    return out


NO_DLSS = ("DLSS isn't in this build's folder (nvngx_dlss.dll). On an NVIDIA card it would play without it, and its numbers wouldn't "
           "compare: start it once with its own launcher, which most download it with, or copy the file into the folder dlss beside the exe")


def has_dlss(folder: Path) -> bool:
    """Many releases come without NVIDIA's files, and the runner then only says so in its log (2026-12-28)."""
    for at, dirs, files in os.walk(folder):
        if any(f.lower() == "nvngx_dlss.dll" for f in files):
            return True
        deep = len(Path(at).relative_to(folder).parts) >= 5
        dirs[:] = [] if deep else [d for d in dirs if d not in (".git", "target", "scripts", "shader-replace", "node_modules")]
    return False


def no_d3d12(exe: Path) -> str | None:
    """A runner that names a Direct3D runtime of its own can't use the graphics card when Windows' is older and its own
    isn't there: some releases leave it to their launcher to fetch it (2026-12-28)."""
    try:
        named = b"D3D12SDKPath" in (data := exe.read_bytes()) and b".\\D3D12\\\0" in data
    except OSError:
        return None
    if not named or (exe.parent / "D3D12" / "D3D12Core.dll").is_file():
        return None
    return ("Direct3D's own files aren't in this build's folder (D3D12\\D3D12Core.dll), and it may close right after its start: "
            "start it once with its own launcher, which most download them with.")


def played_data(folder: Path, rec: dict) -> Path | None:
    """The user's data folder for a build, whose game settings count with --own-settings: the one the build's own
    record uses, else the last played on this PC."""
    from bench import TITLE_ID  # noqa: PLC0415
    fam = FAMILIES.get(family_of_exe(Path(rec["exe"])) or "")
    own = rec["env"].get(fam.data_dir_env) if fam and not rec.get("known") else None
    if own and (Path(own) / TITLE_ID / "saves").is_dir():
        return Path(own)
    return next(iter(launch.saves_folders(TITLE_ID, folder)), None)


def prepare(folder: str | Path) -> dict:
    """The vi-bench agent and scene script, and in a build with VISE the panel's fonts."""
    from bench import install  # noqa: PLC0415
    folder = Path(folder).resolve()
    if why := taken(folder):
        raise RuntimeError(why)
    done = install(folder)
    return {"installed": done, "build": detect(folder, lab=False, hash_exe=False)}


def vise_note(folder: Path) -> Path:
    """An earlier vi-bench put VISE into builds, and noted which files those were."""
    return folder / "vi-bench" / "vise.json"


def unprepare(folder: str | Path) -> dict:
    """Takes out what prepare put into a build. VISE only if it is known to be from vi-bench, unchanged and not used by
    another mod: `vise` says removed, in_use, changed, or not_ours (the build's own, or from before this was noted)."""
    from bench import remember_spots  # noqa: PLC0415
    folder = Path(folder).resolve()
    plugins, scripts = folder / "plugins", folder / "scripts"
    try:
        noted = json.loads(vise_note(folder).read_text(encoding="utf-8"))["files"]
    except (OSError, ValueError, KeyError):
        noted = {}
    noted = {f: i for f, i in noted.items() if (folder / f).resolve().is_relative_to(folder)}
    removed = []

    def drop(p: Path) -> None:
        if p.is_dir():
            shutil.rmtree(p)
        elif p.is_file():
            p.unlink()
        else:
            return
        removed.append(str(p))

    remember_spots(folder)   # a spot saved only here isn't lost
    if host := own_host(folder):
        drop(host)
        drop(folder / "vi-bench.log")
    for p in (plugins / "vibench.asi", scripts / "vibench_m0.luau", scripts / "vibench", scripts / ".data" / "vibench_m0.json"):
        drop(p)
    others = [p for p in plugins.glob("*") if p.name.lower() != "vise-luau.asi"] + [p for p in scripts.rglob("*") if p.is_file()]
    if not (folder / "vise_core.dll").is_file():
        vise = None
    elif not noted:
        vise = "not_ours"
    elif others:
        vise = "in_use"
    elif any(file_id(folder / f) != i for f, i in noted.items() if (folder / f).is_file() and f.lower().endswith((".dll", ".asi"))):
        vise = "changed"   # updated since: whoever did that wants it
    else:
        vise = "removed" if "vise_core.dll" in noted else "not_ours"   # else the build's own, which only got the Luau plugin
        for f, i in noted.items():
            if (folder / f).is_file() and file_id(folder / f) == i:
                drop(folder / f)
    drop(folder / "vi-bench")   # last: after an error the note is still there for the next try
    empty = {p for f in noted for p in (folder / f).parents if folder in p.parents} | {scripts / ".data", scripts, plugins}
    for d in sorted(empty, key=lambda p: -len(p.parts)):
        with contextlib.suppress(OSError):
            d.rmdir()   # only if empty
    return {"removed": removed, "vise": vise, "build": detect(folder, lab=False, hash_exe=False)}


def scan(root: str | Path) -> list[str]:
    """The builds in `root`: `root` itself, else one per folder directly inside it, wherever in it the runner is."""
    root = Path(root)
    if not root.is_dir():
        return []
    if launch.learn_launcher(root):   # another launcher's own folder: the builds it knows
        return launcher_builds()
    if family_of(root):
        return [str((find_runner(root) or root).resolve())]
    found = []
    for d in inner_folders(root, 1)[1:]:
        r = find_runner(d)
        if r and family_of(r):
            found.append(str(r.resolve()))
    return found


def launcher_builds() -> list[str]:
    """The builds other launchers on this PC have installed: their runner folders."""
    out = {}
    for p in launchers.build_places(launch.launcher_homes()):
        r = find_runner(p["folder"], p["depth"])
        if r and family_of(r):
            out.setdefault(str(r.resolve()).lower(), str(r.resolve()))
    return list(out.values())
