#!/usr/bin/env python3
"""Bounded live-smoke harness for the ALD platform manifest.

For each platform: run installed `ald -d <tmp> --range 1-3 --child-range 1-3 <smoke_url>`,
record exit code, downloaded file count, elapsed time, first error lines.
Verdict per run: PASS (exit 0, files > 0), EMPTY (exit 0, no files),
FAIL (nonzero exit), TIMEOUT.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
MANIFEST = os.path.join(HERE, "platform_manifest.json")


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--limit", type=int, default=0, help="stop after N platforms (0 = all)")
    ap.add_argument("--offset", type=int, default=0)
    ap.add_argument("--only", help="comma-separated categories")
    ap.add_argument("--out", default="/tmp/opencode/ald-smoke/results.json")
    ap.add_argument("--workdir", default="/tmp/opencode/ald-smoke/files")
    ap.add_argument("--per-timeout", type=int, default=120)
    ap.add_argument("--child-range", default="1-3", help="bound queued children (empty = none)")
    ap.add_argument("--cookies-from-browser", default="")
    ap.add_argument("--keep-files", action="store_true", help="keep downloaded files (default: delete after verdict)")
    args = ap.parse_args()

    with open(MANIFEST) as f:
        platforms = json.load(f)["platforms"]

    items = list(platforms.items())
    if args.only:
        wanted = set(args.only.split(","))
        items = [(k, v) for k, v in items if k in wanted]
    items = items[args.offset : args.offset + args.limit] if args.limit else items[args.offset :]

    os.makedirs(args.workdir, exist_ok=True)
    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    results = []
    if os.path.exists(args.out):
        with open(args.out) as f:
            results = json.load(f)

    done = {r["category"] for r in results}
    for category, entry in items:
        if category in done:
            continue
        url = entry.get("smoke_url", "")
        dest = os.path.join(args.workdir, category)
        if not url:
            entry_result = {
                "category": category,
                "manifest_status": entry.get("status"),
                "smoke_url": url,
                "verdict": "NO_URL",
                "files": 0,
                "elapsed_s": 0,
                "error": "missing smoke_url in manifest",
            }
            results.append(entry_result)
            with open(args.out, "w") as f:
                json.dump(results, f, indent=1)
            print(f"{category}: NO_URL files=0 0s missing smoke_url", flush=True)
            continue
        cmd = ["ald", "-d", dest, "--range", "1-3"]
        if args.child_range:
            cmd += ["--child-range", args.child_range]
        if args.cookies_from_browser:
            cmd += ["--cookies-from-browser", args.cookies_from_browser]
        cmd.append(url)
        start = time.time()
        verdict, error = "FAIL", ""
        try:
            proc = subprocess.run(cmd, capture_output=True, text=True, timeout=args.per_timeout)
            out = (proc.stderr or "") + (proc.stdout or "")
            files = 0
            for root, _, names in os.walk(dest):
                files += len(names)
            if proc.returncode == 0 and files > 0:
                verdict = "PASS"
            elif proc.returncode == 0:
                verdict = "EMPTY"
            else:
                verdict = "FAIL"
                lines = [ln.strip() for ln in out.splitlines() if ln.strip()]
                error = " | ".join(lines[-3:])[:300]
        except subprocess.TimeoutExpired:
            verdict = "TIMEOUT"
        if not args.keep_files:
            shutil.rmtree(dest, ignore_errors=True)
        entry_result = {
            "category": category,
            "manifest_status": entry.get("status"),
            "smoke_url": url,
            "verdict": verdict,
            "files": files if verdict != "TIMEOUT" else 0,
            "elapsed_s": round(time.time() - start, 1),
            "error": error,
        }
        results.append(entry_result)
        with open(args.out, "w") as f:
            json.dump(results, f, indent=1)
        print(f"{category}: {verdict} files={entry_result['files']} {entry_result['elapsed_s']}s {error[:120]}", flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
