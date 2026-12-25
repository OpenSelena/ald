#!/usr/bin/env python3
"""Score a benchmark run: benchmarks/run.py output -> summary + markdown.

Index
-----
  score = 100 * (0.50 * success + 0.30 * fidelity + 0.20 * speed)

  success  fraction of (task, rep) attempts that produced >= 1 file with rc 0.
           Wilson 95% interval is reported alongside.
  fidelity fraction of file contents a tool retrieved out of everything either
           tool retrieved for that task (SHA-256 content match, averaged over
           tasks where at least one tool succeeded).
  speed    gdl_median / (ald_median + gdl_median) style share of the speed
           budget, computed from the median wall time of successful runs.

Everything is computed from raw JSONL; no hand edits.
"""
import argparse
import collections
import glob
import json
import math
import os
import random
import statistics as st


def wilson(k, n, z=1.96):
    if not n:
        return (0.0, 0.0)
    p = k / n
    d = 1 + z * z / n
    c = p + z * z / (2 * n)
    m = z * math.sqrt(p * (1 - p) / n + z * z / (4 * n * n))
    return ((c - m) / d, (c + m) / d)


def boot_ci(values, iters=2000, alpha=0.05):
    if len(values) < 3:
        return (values[0], values[-1]) if values else (0.0, 0.0)
    rnd = random.Random(1234)
    meds = []
    for _ in range(iters):
        sample = [values[rnd.randrange(len(values))] for _ in values]
        meds.append(st.median(sample))
    meds.sort()
    return (meds[int(alpha / 2 * iters)], meds[int((1 - alpha / 2) * iters)])


def ok(row, tool):
    return row.get(f"{tool}_rc") == 0 and row.get(f"{tool}_files", 0) > 0


def fidelity(rows, tool):
    scores = []
    for row in rows:
        hashes = {t: collections.Counter(row.get(f"{t}_hashes") or []) for t in ("ald", "gdl")}
        union = hashes["ald"] | hashes["gdl"]
        total = sum(union.values())
        if not total:
            continue
        mine = hashes[tool]
        got = sum(min(c, mine[h]) for h, c in union.items())
        scores.append(got / total)
    return scores


def classify(row, tool):
    if ok(row, tool):
        return "ok"
    rc = row.get(f"{tool}_rc")
    if rc == "TIMEOUT":
        return "timeout"
    if row.get(f"{tool}_files", 0) == 0 and rc == 0:
        return "empty"
    err = (row.get(f"{tool}_err") or "").lower()
    for needle, label in (("403", "http_403"), ("404", "http_404"), ("429", "http_429"),
                          ("5xx", "http_5xx"), ("dns", "dns"), ("connect", "connect"),
                          ("timed out", "timeout"), ("could not resolve", "dns")):
        if needle in err:
            return label
    return f"rc_{rc}"


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--raw", required=True, help="glob for shard JSONL files")
    ap.add_argument("--out", required=True, help="directory for summary.json + REPORT.md")
    ap.add_argument("--ald-version", default="0.3.0")
    ap.add_argument("--gdl-version", default="1.32.23")
    ap.add_argument("--date", default="2026-12-23")
    ap.add_argument("--range", dest="rng", default="1-3")
    ap.add_argument("--child-range", dest="child_rng", default="1-3")
    ap.add_argument("--timeout", type=int, default=120)
    args = ap.parse_args()

    by_key = {}
    for path in sorted(glob.glob(args.raw)):
        for line in open(path):
            try:
                r = json.loads(line)
                by_key.setdefault((r["category"], r["rep"]), r)
            except Exception:
                pass
    rows = list(by_key.values())
    rows.sort(key=lambda r: (r["category"], r["rep"]))
    cats = sorted({r["category"] for r in rows})
    reps = max(r["rep"] for r in rows) + 1

    attempts = {"ald": 0, "gdl": 0}
    successes = {"ald": 0, "gdl": 0}
    for r in rows:
        for t in ("ald", "gdl"):
            attempts[t] += 1
            successes[t] += 1 if ok(r, t) else 0

    lat = {t: [r[f"{t}_secs"] for r in rows if ok(r, t)] for t in ("ald", "gdl")}
    fid = {t: fidelity(rows, t) for t in ("ald", "gdl")}
    cpu = {t: [r[f"{t}_cpu"] for r in rows if ok(r, t)] for t in ("ald", "gdl")}
    rss = {t: [r[f"{t}_rss_kb"] for r in rows if ok(r, t) and r.get(f"{t}_rss_kb")] for t in ("ald", "gdl")}

    med = {t: st.median(lat[t]) if lat[t] else 0.0 for t in ("ald", "gdl")}
    speed = {"ald": med["gdl"] / (med["ald"] + med["gdl"]) if med["ald"] + med["gdl"] else 0.5,
             "gdl": med["ald"] / (med["ald"] + med["gdl"]) if med["ald"] + med["gdl"] else 0.5}

    summary = {}
    for t in ("ald", "gdl"):
        S = successes[t] / attempts[t] if attempts[t] else 0.0
        F = st.mean(fid[t]) if fid[t] else 0.0
        summary[t] = {
            "attempts": attempts[t],
            "successes": successes[t],
            "success_rate": round(S, 4),
            "success_ci95": [round(x, 4) for x in wilson(successes[t], attempts[t])],
            "fidelity": round(F, 4),
            "median_s": round(med[t], 2),
            "median_ci95": [round(x, 2) for x in boot_ci(sorted(lat[t]))],
            "mean_s": round(st.mean(lat[t]), 2) if lat[t] else None,
            "p90_s": round(sorted(lat[t])[int(len(lat[t]) * 0.9)], 2) if lat[t] else None,
            "cpu_s_median": round(st.median(cpu[t]), 2) if cpu[t] else None,
            "rss_mb_median": round(st.median(rss[t]) / 1024, 1) if rss[t] else None,
            "files_total": sum(r[f"{t}_files"] for r in rows),
            "mb_total": round(sum(r[f"{t}_bytes"] for r in rows) / 1e6, 1),
            "speed_share": round(speed[t], 4),
            "score": round(100 * (0.5 * S + 0.3 * F + 0.2 * speed[t]), 1),
        }

    # per-category outcome and stability
    per_cat = {}
    for c in cats:
        rs = [r for r in rows if r["category"] == c]
        a = sum(1 for r in rs if ok(r, "ald"))
        g = sum(1 for r in rs if ok(r, "gdl"))
        per_cat[c] = {"reps": len(rs), "ald_ok": a, "gdl_ok": g,
                      "status": rs[0].get("manifest_status"),
                      "ald_secs": [r["ald_secs"] for r in rs if ok(r, "ald")],
                      "gdl_secs": [r["gdl_secs"] for r in rs if ok(r, "gdl")]}

    taxonomy = {"ald": collections.Counter(classify(r, "ald") for r in rows),
                "gdl": collections.Counter(classify(r, "gdl") for r in rows)}

    # stability: does each tool succeed consistently across reps?
    stability = {}
    for t in ("ald", "gdl"):
        all_or_nothing = 0
        flaky = 0
        for c in cats:
            rs = [r for r in rows if r["category"] == c]
            k = sum(1 for r in rs if ok(r, t))
            if k == 0 or k == len(rs):
                all_or_nothing += 1
            else:
                flaky += 1
        stability[t] = {"consistent": all_or_nothing, "flaky": flaky}

    gdl_wins = [c for c, v in per_cat.items() if v["gdl_ok"] and not v["ald_ok"]]
    ald_wins = [c for c, v in per_cat.items() if v["ald_ok"] and not v["gdl_ok"]]
    shared = [c for c, v in per_cat.items() if v["ald_ok"] and v["gdl_ok"]]
    faster_ald = [c for c in shared if st.median(per_cat[c]["ald_secs"]) < st.median(per_cat[c]["gdl_secs"])]

    range_flags = f"--range {args.rng}" + (f" --child-range {args.child_rng}" if args.child_rng else "")
    result = {
        "date": args.date,
        "ald_version": args.ald_version,
        "gallery_dl_version": args.gdl_version,
        "tasks": len(cats),
        "reps": reps,
        "runs": len(rows) * 2,
        "range": args.rng,
        "child_range": args.child_rng or None,
        "timeout_s": args.timeout,
        "weights": {"success": 0.5, "fidelity": 0.3, "speed": 0.2},
        "tools": summary,
        "taxonomy": {k: dict(v) for k, v in taxonomy.items()},
        "stability": stability,
        "wins": {"ald_only": ald_wins, "gdl_only": gdl_wins, "both": len(shared)},
        "speed_head_to_head": {"ald_faster": len(faster_ald), "gdl_faster": len(shared) - len(faster_ald)},
        "per_category": {c: {"reps": v["reps"], "status": v["status"], "ald_ok": v["ald_ok"],
                             "gdl_ok": v["gdl_ok"]} for c, v in per_cat.items()},
    }
    os.makedirs(args.out, exist_ok=True)
    json.dump(result, open(os.path.join(args.out, "summary.json"), "w"), indent=1)

    a, g = summary["ald"], summary["gdl"]
    lines = [
        f"# ALD vs gallery-dl benchmark — {args.date}",
        "",
        f"* ALD `{args.ald_version}` vs gallery-dl `{args.gdl_version}`",
        f"* {len(cats)} tasks (every manifest category with a live URL) x {reps} repetitions x 2 tools "
        f"= {len(rows) * 2} runs, interleaved A/B and B/A",
        f"* Same residential IP, same `{range_flags}`, {args.timeout}s cap, {args.date}, GitHub-built ALD binary",
        "",
        "## Index",
        "",
        f"`score = 100 * (0.50*success + 0.30*fidelity + 0.20*speed)`",
        "",
        "| metric | ALD | gallery-dl |",
        "| --- | --- | --- |",
        f"| **composite score** | **{a['score']}** | **{g['score']}** |",
        f"| success rate | {a['success_rate']*100:.1f}% "
        f"({a['success_ci95'][0]*100:.1f}-{a['success_ci95'][1]*100:.1f}%) | "
        f"{g['success_rate']*100:.1f}% ({g['success_ci95'][0]*100:.1f}-{g['success_ci95'][1]*100:.1f}%) |",
        f"| fidelity (content SHA-256) | {a['fidelity']*100:.1f}% | {g['fidelity']*100:.1f}% |",
        f"| median time | {a['median_s']}s ({a['median_ci95'][0]}-{a['median_ci95'][1]}) | "
        f"{g['median_s']}s ({g['median_ci95'][0]}-{g['median_ci95'][1]}) |",
        f"| p90 time | {a['p90_s']}s | {g['p90_s']}s |",
        f"| CPU per run (median) | {a['cpu_s_median']}s | {g['cpu_s_median']}s |",
        f"| peak RSS (median) | {a['rss_mb_median']} MB | {g['rss_mb_median']} MB |",
        f"| files | {a['files_total']} | {g['files_total']} |",
        f"| MB | {a['mb_total']} | {g['mb_total']} |",
        "",
        "## Outcome",
        "",
        f"* both tools succeeded: {len(shared)} tasks",
        f"* ALD only: {len(ald_wins)}" + (f" ({', '.join(ald_wins)})" if ald_wins else ""),
        f"* gallery-dl only: {len(gdl_wins)}" + (f" ({', '.join(gdl_wins)})" if gdl_wins else ""),
        f"* faster on shared tasks: ALD {len(faster_ald)}, gallery-dl {len(shared) - len(faster_ald)}",
        "",
        "## Stability across repetitions",
        "",
        "| tool | consistent (all reps agree) | flaky |",
        "| --- | --- | --- |",
        f"| ALD | {stability['ald']['consistent']} | {stability['ald']['flaky']} |",
        f"| gallery-dl | {stability['gdl']['consistent']} | {stability['gdl']['flaky']} |",
        "",
        "## Failure taxonomy (all attempts)",
        "",
        "| class | ALD | gallery-dl |",
        "| --- | --- | --- |",
    ]
    for cls in sorted(set(taxonomy["ald"]) | set(taxonomy["gdl"])):
        lines.append(f"| {cls} | {taxonomy['ald'].get(cls, 0)} | {taxonomy['gdl'].get(cls, 0)} |")
    lines += ["", "## Method", "",
              "* Task set: `tests/live/platform_manifest.json`, every category with a `smoke_url`.",
              "* Each task runs once per tool per repetition, order alternated per repetition.",
              "* Success = exit code 0 and at least one file downloaded.",
              "* Fidelity = share of the union of file contents (SHA-256) that a tool retrieved.",
              "* Speed share = the other tool's median / (both medians), from successful runs only.",
              f"* Timeouts ({args.timeout} s) count as failures; CPU and peak RSS come from `/usr/bin/time`.",
              "* Raw rows: `raw/shard*.jsonl` next to this report.",
              ""]
    open(os.path.join(args.out, "REPORT.md"), "w").write("\n".join(lines))

    print(json.dumps({"ald": summary["ald"], "gdl": summary["gdl"],
                      "wins": result["wins"], "speed": result["speed_head_to_head"],
                      "stability": stability}, indent=1))


if __name__ == "__main__":
    main()
