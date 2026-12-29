"""Writes the licences of every Rust library built into vi-bench's programs (package.ps1 runs it).

  python rust_licenses.py OUT.txt launcher/Cargo.toml agent-plugin/Cargo.toml

Reads what Cargo.lock pins, from cargo's local copy of each library. A library without a licence file gets the standard
text of the licence it names (third_party/standard). Exit code 1 when one states no licence or its text is missing.
"""

import json
import re
import subprocess
import sys
from pathlib import Path

TARGET = "x86_64-pc-windows-msvc"
STANDARD = Path(__file__).resolve().parent / "third_party" / "standard"
FILES = re.compile(r"^(licen[cs]e|copying|notice|unlicense|copyright)", re.I)


def linked(manifest: str) -> list[dict]:
    """The libraries that end up in the program: normal dependencies, not the ones only used while building."""
    r = subprocess.run(["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", TARGET, "--manifest-path", manifest],
                       capture_output=True, text=True, encoding="utf-8")
    if r.returncode:
        raise SystemExit(r.stderr)
    meta = json.loads(r.stdout)
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, todo = set(), list(meta["workspace_members"])
    while todo:
        i = todo.pop()
        if i not in seen:
            seen.add(i)
            todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]
    return [p for p in meta["packages"] if p["id"] in seen and p["source"]]


def texts(p: dict) -> list[str]:
    folder = Path(p["manifest_path"]).parent
    files = [f for f in folder.iterdir() if f.is_file() and FILES.match(f.name)]
    files += [f for d in folder.iterdir() if d.is_dir() and FILES.match(d.name) for f in d.rglob("*") if f.is_file()]
    if p.get("license_file"):
        files.append(folder / p["license_file"])
    return [t for f in sorted(set(files)) if (t := f.read_text(encoding="utf-8", errors="replace").strip())]


def fonts(p: dict) -> list[str]:
    """The licences of the fonts a library carries (egui's own, built into the launcher)."""
    d = Path(p["manifest_path"]).parent / "fonts"
    return [t for f in sorted(d.glob("*.txt")) if (t := f.read_text(encoding="utf-8", errors="replace").strip())]


def standard(licence: str, have_fonts: bool) -> tuple[list[str], list[str]]:
    """The standard texts a licence expression needs, one of each "OR", and the parts without a text. The licences of
    fonts are in their own files."""
    names, lacking = [], []
    for part in re.split(r"\s+AND\s+", licence):
        options = re.split(r"\s+OR\s+|/", part.strip("() "))
        got = next((o for o in sorted(options, key=lambda o: o != "MIT") if (STANDARD / f"{o}.txt").is_file()), None)
        if got:
            names.append(got)
        elif not (have_fonts and re.search("font|OFL", part, re.I)):
            lacking.append(part)
    return names, lacking


def main(out: str, *manifests: str) -> int:
    libs = {(p["name"], p["version"]): p for m in manifests for p in linked(m)}
    bare = [f"{n} {v}" for (n, v), p in libs.items() if not p.get("license") and not p.get("license_file")]
    used: dict[str, list[str]] = {}
    lines = ["Rust libraries built into vi-bench.exe, vibench-shot.exe and the in-game agent, with their licences.",
             "A library that ships no licence file is under the standard text of the licence it names, further down.", ""]
    lacking = []
    for (name, version), p in sorted(libs.items()):
        who = ", ".join(re.sub(r"\s*<[^>]*>", "", a) for a in p.get("authors") or [])
        found, font = texts(p), fonts(p)
        more = []
        if not found and p.get("license"):
            names, without = standard(p["license"], bool(font))
            more = [(STANDARD / f"{n}.txt").read_text(encoding="utf-8").strip() for n in names]
            lacking += [f"{name} {version} ({x})" for x in without]
        for t in [*found, *more, *font]:
            used.setdefault("\n".join(x.rstrip() for x in t.splitlines()), []).append(f"{name} {version}")
        lines.append(f"{name} {version}  |  {p.get('license') or 'see its text'}  |  {p.get('repository') or 'crates.io'}"
                     + (f"  |  {who}" if who else "") + ("" if found else "  |  no licence file"))
    for t, who in used.items():
        lines += ["", "=" * 100, "For: " + ", ".join(who), "=" * 100, "", t]
    Path(out).write_text("\n".join(lines) + "\n", encoding="utf-8")
    print(f"{out}: {len(libs)} libraries, {len(used)} different texts")
    if bare:
        print("no licence stated: " + ", ".join(bare), file=sys.stderr)
    if lacking:
        print("no text for: " + ", ".join(lacking) + f" (add it to {STANDARD})", file=sys.stderr)
    return 1 if bare or lacking else 0


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:]))
