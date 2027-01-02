"""vi-bench M0 analysis (Python 3.11, standard library only).

    python analyze_m0.py runs\\<run folder> [more run folders...] [--trim 0.5]

For each run: per phase (populated, empty_N, slow_N) the frame count, mean, median, p95 and p99 of
the frame time, the 1 % low, and the mean CPU busy and GPU busy times from PresentMon.
Across runs (and across the repeats within a run): the spread of each phase kind's mean, as the
standard deviation and the coefficient of variation. That spread is the noise floor M0 measures.
"""

from __future__ import annotations

import argparse
import csv
import json
import math
import re
import statistics as st
import sys
from collections import defaultdict
from pathlib import Path

FRAME_COLS = ("FrameTime", "MsBetweenPresents")
GPU_COLS = ("GPUBusy", "MsGPUBusy")
CPU_COLS = ("CPUBusy", "MsCPUBusy")
QPC_COLS = ("CPUStartQPC", "TimeInQPC")


def pick(header: list[str], names: tuple[str, ...]) -> str | None:
    for n in names:
        if n in header:
            return n
    return None


def num(v: str) -> float | None:
    try:
        x = float(v)
        return x if math.isfinite(x) else None
    except (TypeError, ValueError):
        return None


def pct(sorted_vals: list[float], p: float) -> float:
    """Nearest-rank percentile."""
    if not sorted_vals:
        return float("nan")
    k = max(1, math.ceil(p / 100 * len(sorted_vals)))
    return sorted_vals[k - 1]


def low(vals: list[float], frac: float) -> float:
    """1000 / mean of the slowest `frac` of frame times (the usual "1 % low" in fps)."""
    s = sorted(vals, reverse=True)
    n = max(1, int(len(s) * frac))
    return 1000.0 / st.fmean(s[:n])


def recording(run: Path) -> Path:
    """PresentMon's recording, or the one from inside the game (frames.csv, without GPU times) where there is none."""
    own = run / "frames.csv"
    return own if not (run / "presentmon.csv").exists() and own.exists() else run / "presentmon.csv"


def load_frames(run: Path):
    with recording(run).open(newline="", encoding="utf-8-sig", errors="replace") as f:
        r = csv.DictReader(f)
        h = r.fieldnames or []
        cq, cf, cg, cc = pick(h, QPC_COLS), pick(h, FRAME_COLS), pick(h, GPU_COLS), pick(h, CPU_COLS)
        if not cq or not cf:
            raise SystemExit(f"{run}: the recording lacks a QPC or frame-time column; columns: {h}")
        rows = list(r)
    # The game's swap chain: the one with the most presents.
    counts = defaultdict(int)
    for row in rows:
        counts[(row.get("ProcessID"), row.get("SwapChainAddress"))] += 1
    main = max(counts, key=counts.get)
    frames = []
    for row in rows:
        if (row.get("ProcessID"), row.get("SwapChainAddress")) != main:
            continue
        q, ft = num(row[cq]), num(row[cf])
        if q is None or ft is None or ft <= 0:
            continue
        frames.append((q, ft, num(row[cg]) if cg else None, num(row[cc]) if cc else None))
    frames.sort()
    return frames, {"qpc": cq, "frame": cf, "gpu": cg, "cpu": cc}


def load_phases(run: Path):
    starts, phases = {}, []
    with (run / "markers.csv").open(newline="", encoding="utf-8") as f:
        for m in csv.DictReader(f):
            if m["kind"] == "start":
                starts[m["phase"]] = int(m["qpc"])
            elif m["kind"] == "end" and m["phase"] in starts:
                phases.append((m["phase"], starts.pop(m["phase"]), int(m["qpc"])))
    return phases


def stats(frames) -> dict:
    ft = [f[1] for f in frames]
    gpu = [f[2] for f in frames if f[2] is not None]
    cpu = [f[3] for f in frames if f[3] is not None]
    s, med = sorted(ft), st.median(ft)
    return {
        "frames": len(ft),
        "ft_mean": st.fmean(ft), "ft_median": med, "ft_p95": pct(s, 95), "ft_p99": pct(s, 99),
        "fps_avg": 1000.0 / st.fmean(ft), "fps_low1": low(ft, 0.01),
        "gpu_mean": st.fmean(gpu) if gpu else float("nan"),
        "cpu_mean": st.fmean(cpu) if cpu else float("nan"),
        # hitches: frames taking more than 1.5x the median, per minute of play (stutters while driving).
        # 2.5x found none even in drives (2026-12-13); 1.5x: 0-1 in still scenes, 8-12 in a 30 s drive.
        "hitches": 60000.0 * sum(1 for x in ft if x > 1.5 * med) / sum(ft) if ft else float("nan"),
        "fps_low01": low(ft, 0.001),
    }


def kind_of(phase: str) -> str:
    return re.sub(r"_\d+$", "", phase)


def spread(vals: list[float]) -> str:
    vals = [v for v in vals if math.isfinite(v)]
    if len(vals) < 2:
        return "n/a (one value)"
    m, sd = st.fmean(vals), st.stdev(vals)
    return f"mean {m:7.3f}  sd {sd:6.3f}  cv {100 * sd / m:5.2f} %  range {min(vals):.3f}..{max(vals):.3f}  (n={len(vals)})"


def spread_dict(vals: list[float]) -> dict:
    vals = [v for v in vals if math.isfinite(v)]
    if len(vals) < 2:
        return {"n": len(vals), "mean": vals[0] if vals else None}
    m, sd = st.fmean(vals), st.stdev(vals)
    return {"n": len(vals), "mean": m, "sd": sd, "cv_pct": 100 * sd / m, "min": min(vals), "max": max(vals)}


def clean(x):
    """NaN is not valid JSON: write null."""
    if isinstance(x, float) and not math.isfinite(x):
        return None
    if isinstance(x, dict):
        return {k: clean(v) for k, v in x.items()}
    if isinstance(x, list):
        return [clean(v) for v in x]
    return x


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("runs", nargs="+", type=Path)
    ap.add_argument("--trim", type=float, default=0.5, help="seconds dropped at each end of a phase")
    ap.add_argument("--json", action="store_true",
                    help="print one JSON document (schema vi-bench.m0.analysis/1) instead of tables")
    a = ap.parse_args()
    out = sys.stderr if a.json else sys.stdout
    doc = {"schema": "vi-bench.m0.analysis/1", "trim_s": a.trim, "runs": [], "noise_floor": {}}
    # PowerShell passes wildcards through unexpanded.
    runs = []
    for r in a.runs:
        runs += sorted(p for p in Path().glob(str(r)) if p.is_dir()) if any(c in str(r) for c in "*?[") else [r]
    a.runs = runs

    by_kind: dict[str, dict[str, list[float]]] = defaultdict(lambda: defaultdict(list))
    for run in a.runs:
        meta = json.loads((run / "meta.json").read_text(encoding="utf-8"))
        freq = meta["qpc_freq"]
        frames, cols = load_frames(run)
        trim = int(a.trim * freq)
        print(file=out); print(f"== {run.name}  ({meta['label']})  columns: {cols}", file=out)
        checks = run / "checks.json"
        if checks.exists():
            bad = [k for k, v in json.loads(checks.read_text(encoding="utf-8")).items() if not v.get("ok")]
            print(f"   script checks failed: {', '.join(bad) if bad else 'none'}", file=out)
        run_doc = {"run": run.name, "label": meta["label"], "columns": cols, "failed_checks": bad if checks.exists() else None, "phases": []}
        doc["runs"].append(run_doc)
        print(f"   {'phase':<12}{'frames':>7}{'ft mean':>9}{'median':>8}{'p95':>8}{'p99':>8}{'avg fps':>9}{'1% low':>8}{'GPU busy':>10}{'CPU busy':>10}", file=out)
        for name, t0, t1 in load_phases(run):
            sel = [f for f in frames if t0 + trim <= f[0] <= t1 - trim]
            if len(sel) < 10:
                print(f"   {name:<12} too few frames ({len(sel)})", file=out)
                run_doc["phases"].append({"phase": name, "frames": len(sel), "error": "too few frames"})
                continue
            s = stats(sel)
            print(f"   {name:<12}{s['frames']:>7}{s['ft_mean']:>9.2f}{s['ft_median']:>8.2f}{s['ft_p95']:>8.2f}{s['ft_p99']:>8.2f}"
                  f"{s['fps_avg']:>9.2f}{s['fps_low1']:>8.2f}{s['gpu_mean']:>10.2f}{s['cpu_mean']:>10.2f}", file=out)
            run_doc["phases"].append({"phase": name, **s})
            k = kind_of(name)
            for key in ("ft_mean", "gpu_mean", "cpu_mean", "fps_low1"):
                by_kind[k][key].append(s[key])

    print("\n== spread of the phase means (all runs and repeats): the noise floor", file=out)
    for k, d in by_kind.items():
        print(f"  {k}", file=out)
        doc["noise_floor"][k] = {key: spread_dict(d[key]) for key in ("ft_mean", "gpu_mean", "cpu_mean", "fps_low1")}
        for key, label in (("ft_mean", "frame time ms"), ("gpu_mean", "GPU busy ms"),
                           ("cpu_mean", "CPU busy ms"), ("fps_low1", "1% low fps")):
            print(f"    {label:<14} {spread(d[key])}", file=out)
    if a.json:
        print(json.dumps(clean(doc), indent=1))


if __name__ == "__main__":
    main()
