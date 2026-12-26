#!/usr/bin/env python3
"""ALD benchmark harness (ald vs gallery-dl).

Methodology
-----------
* Task set: every category in tests/live/platform_manifest.json that has a
  smoke_url (252 tasks), stratified by manifest status.
* Repetitions: --reps N per task per tool, interleaved A/B then B/A so that
  CDN drift, rate limiting and time-of-day effects hit both tools equally.
* Per run: wall time, user+system CPU, peak RSS, exit code, file count, byte
  count and a SHA-256 multiset of downloaded file contents (fidelity).
* Timeouts are recorded as rc="TIMEOUT" and count as failures.
* Shards: tasks are split by index modulo --nshards so several processes can
  run in parallel; each shard appends JSONL and resumes from what it wrote.

Output rows are merged by score.py into benchmarks/results/<date>/summary.json.
"""
import argparse
import hashlib
import json
import os
import shutil
import signal
import subprocess
import sys
import time

MANIFEST = os.path.join(os.path.dirname(os.path.abspath(__file__)),
                        "..", "tests", "live", "platform_manifest.json")


def collect(path):
    """Return (files, bytes, sorted sha256 list) for a download directory."""
    files = nbytes = 0
    hashes = []
    for root, _, names in os.walk(path):
        for name in names:
            fp = os.path.join(root, name)
            try:
                size = os.path.getsize(fp)
                h = hashlib.sha256()
                with open(fp, "rb") as fh:
                    for chunk in iter(lambda: fh.read(1 << 20), b""):
                        h.update(chunk)
            except OSError:
                continue
            files += 1
            nbytes += size
            hashes.append(h.hexdigest())
    return files, nbytes, sorted(hashes)


def run(cmd, timefile, timeout):
    """Run cmd under /usr/bin/time accounting.

    The child runs in its own session so a timeout kills the whole process
    group. Killing only the /usr/bin/time wrapper would orphan gallery-dl /
    ald, which then keeps downloading (and writing into a directory we are
    about to delete) while later tasks compete with it for bandwidth.
    """
    t0 = time.time()
    proc = subprocess.Popen(["/usr/bin/time", "-f", "%U %S %M", "-o", timefile] + cmd,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                            start_new_session=True)
    try:
        out_b, _ = proc.communicate(timeout=timeout)
        rc, out = proc.returncode, out_b.decode("utf-8", "replace")
    except subprocess.TimeoutExpired:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except (ProcessLookupError, PermissionError):
            pass
        out_b, _ = proc.communicate()
        rc, out = "TIMEOUT", out_b.decode("utf-8", "replace")
    wall = time.time() - t0
    cpu_u = cpu_s = rss = None
    try:
        parts = open(timefile).read().split()
        cpu_u, cpu_s, rss = float(parts[0]), float(parts[1]), int(parts[2])
    except Exception:
        pass
    return rc, wall, cpu_u, cpu_s, rss, out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--categories", default="",
                    help="comma-separated subset of manifest categories")
    ap.add_argument("--shard", type=int, default=0)
    ap.add_argument("--nshards", type=int, default=1)
    ap.add_argument("--reps", type=int, default=2)
    ap.add_argument("--timeout", type=int, default=120)
    ap.add_argument("--range", dest="rng", default="1-3")
    ap.add_argument("--child-range", dest="child_rng", default="1-3")
    ap.add_argument("--ald", default=os.path.expanduser("~/.local/bin/ald"))
    ap.add_argument("--gdl", default="gallery-dl")
    ap.add_argument("--gdl-cwd", default="")
    ap.add_argument("--out", required=True)
    ap.add_argument("--work", default="/tmp/opencode/benchwork")
    args = ap.parse_args()

    platforms = json.load(open(MANIFEST))["platforms"]
    tasks = [(k, v) for k, v in platforms.items() if v.get("smoke_url")]
    wanted = {c.strip() for c in args.categories.split(",") if c.strip()}
    if wanted:
        tasks = [(k, v) for k, v in tasks if k in wanted]
    mine = [t for i, t in enumerate(tasks) if i % args.nshards == args.shard]

    os.makedirs(os.path.dirname(args.out), exist_ok=True)
    os.makedirs(args.work, exist_ok=True)
    done = set()
    if os.path.exists(args.out):
        for line in open(args.out):
            try:
                r = json.loads(line)
                done.add((r["category"], r["rep"]))
            except Exception:
                pass

    for rep in range(args.reps):
        order = [("ald", args.ald), ("gdl", args.gdl)]
        if rep % 2:
            order.reverse()
        for category, entry in mine:
            if (category, rep) in done:
                continue
            url = entry["smoke_url"]
            row = {"category": category, "rep": rep, "url": url,
                   "manifest_status": entry.get("status")}
            for tool, binary in order:
                work = os.path.join(args.work, f"{category}-{tool}-{rep}")
                shutil.rmtree(work, ignore_errors=True)
                os.makedirs(work, exist_ok=True)
                timefile = work + ".time"
                cmd = [binary]
                if tool == "gdl":
                    cmd += ["-q"]
                cmd += ["-d", work, "--range", args.rng]
                if args.child_rng:
                    cmd += ["--child-range", args.child_rng]
                cmd.append(url)
                rc, wall, cu, cs, rss, out = run(cmd, timefile, args.timeout)
                files, nbytes, hashes = collect(work)
                row[f"{tool}_rc"] = rc
                row[f"{tool}_secs"] = round(wall, 2)
                row[f"{tool}_cpu"] = round((cu or 0) + (cs or 0), 2)
                row[f"{tool}_rss_kb"] = rss
                row[f"{tool}_files"] = files
                row[f"{tool}_bytes"] = nbytes
                row[f"{tool}_hashes"] = hashes
                row[f"{tool}_err"] = ("" if rc == 0 else
                                      (out.strip().splitlines()[-1][:200] if out.strip() else ""))
                shutil.rmtree(work, ignore_errors=True)
                try:
                    os.unlink(timefile)
                except OSError:
                    pass
            with open(args.out, "a") as f:
                f.write(json.dumps(row) + "\n")
            print(f"rep{rep} {category:<18} "
                  f"ald(rc={row['ald_rc']} f={row['ald_files']} {row['ald_secs']}s) "
                  f"gdl(rc={row['gdl_rc']} f={row['gdl_files']} {row['gdl_secs']}s)",
                  flush=True)


if __name__ == "__main__":
    main()
