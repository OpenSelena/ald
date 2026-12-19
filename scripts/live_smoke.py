#!/usr/bin/env python3
"""Run live smoke checks against the reviewed per-platform status manifest.

This script is used by the scheduled/manual smoke workflow. It never runs in
required pull-request CI. Observed results are compared to the manifest and
written as a JSON report and optional Markdown summary.
"""

from __future__ import annotations

import argparse
import datetime
import json
import subprocess
import sys
import tempfile
import time
from pathlib import Path

VALID_STATES = ("working", "auth-required", "upstream-blocked", "dead")


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", default="target/release/ald", help="path to ald binary")
    parser.add_argument(
        "--manifest",
        default="tests/live/platform_manifest.json",
        help="reviewed platform manifest JSON",
    )
    parser.add_argument(
        "--report",
        default="live-smoke-report.json",
        help="output JSON report path",
    )
    parser.add_argument(
        "--summary-file",
        default=None,
        help="append a Markdown summary (e.g. $GITHUB_STEP_SUMMARY)",
    )
    parser.add_argument(
        "--categories",
        default="",
        help="comma-separated category filter (default: all)",
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=20,
        help="per-request timeout seconds passed to ald",
    )
    parser.add_argument(
        "--fail-on-mismatch",
        action="store_true",
        help="exit non-zero when observed results differ from the manifest",
    )
    parser.add_argument(
        "--validate-only",
        action="store_true",
        help="validate manifest structure without running network checks",
    )
    return parser.parse_args()


def load_manifest(path: Path) -> dict:
    data = json.loads(path.read_text())
    if data.get("schema_version") != 1:
        raise ValueError("manifest schema_version must be 1")
    platforms = data.get("platforms")
    if not isinstance(platforms, dict) or not platforms:
        raise ValueError("manifest must contain non-empty 'platforms' object")
    for category, entry in platforms.items():
        if not isinstance(entry, dict):
            raise ValueError(f"{category}: entry must be an object")
        status = entry.get("status")
        if status not in VALID_STATES:
            raise ValueError(f"{category}: invalid status {status!r}")
        if status != "working" and not str(entry.get("rationale", "")).strip():
            raise ValueError(f"{category}: non-working platform requires rationale")
        smoke_url = entry.get("smoke_url")
        if smoke_url is not None and not isinstance(smoke_url, str):
            raise ValueError(f"{category}: smoke_url must be string or null")
    return data


def parse_jsonl(stdout: str) -> tuple[int, int]:
    items = 0
    queued = 0
    for line in stdout.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            record = json.loads(line)
        except json.JSONDecodeError:
            continue
        if not isinstance(record, dict):
            continue
        if record.get("type") == "queue":
            queued += 1
        elif "url" in record:
            items += 1
    return items, queued


def run_platform(binary: Path, entry: dict, timeout: int) -> dict:
    smoke_url = entry.get("smoke_url")
    if not smoke_url:
        return {
            "observed": "skipped",
            "matched": None,
            "exit_code": None,
            "items": 0,
            "queue": 0,
            "duration_secs": 0.0,
            "detail": "no smoke_url in manifest",
        }

    started = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="ald-live-smoke-") as tmp:
        cmd = [
            str(binary),
            "--ignore-config",
            "--no-input",
            "--retries",
            "1",
            "--timeout",
            str(timeout),
            "--dump-json",
            "--jsonl",
            "--destination",
            tmp,
            smoke_url,
        ]
        try:
            proc = subprocess.run(
                cmd,
                capture_output=True,
                text=True,
                timeout=max(30, timeout * 3 + 10),
                check=False,
            )
            duration = round(time.monotonic() - started, 3)
            items, queued = parse_jsonl(proc.stdout)
            if proc.returncode != 0:
                detail = (proc.stderr or proc.stdout).strip().splitlines()
                observed = "failed"
                error_line = next(
                    (line for line in detail if "error" in line.lower()),
                    detail[-1] if detail else f"exit {proc.returncode}",
                )
                detail_text = error_line[:300]
            elif items > 0 or queued > 0:
                observed = "working"
                detail_text = f"extracted {items} item(s), {queued} queued URL(s)"
            else:
                observed = "empty"
                detail_text = "command succeeded with no items or queued URLs"
            return {
                "observed": observed,
                "matched": compare(entry["status"], observed),
                "exit_code": proc.returncode,
                "items": items,
                "queue": queued,
                "duration_secs": duration,
                "detail": detail_text,
            }
        except subprocess.TimeoutExpired as exc:
            return {
                "observed": "failed",
                "matched": compare(entry["status"], "failed"),
                "exit_code": None,
                "items": 0,
                "queue": 0,
                "duration_secs": round(time.monotonic() - started, 3),
                "detail": f"timeout after {exc.timeout}s",
            }
        except OSError as exc:
            return {
                "observed": "failed",
                "matched": compare(entry["status"], "failed"),
                "exit_code": None,
                "items": 0,
                "queue": 0,
                "duration_secs": round(time.monotonic() - started, 3),
                "detail": f"failed to launch binary: {exc}",
            }


def compare(manifest_status: str, observed: str) -> bool | None:
    if observed == "skipped":
        return None
    if manifest_status == "working":
        return observed == "working"
    return observed != "working"


def main() -> int:
    args = parse_args()
    manifest_path = Path(args.manifest)
    manifest = load_manifest(manifest_path)

    if args.validate_only:
        print(f"manifest OK: {len(manifest['platforms'])} platform(s)")
        return 0

    binary = Path(args.binary)
    if not binary.exists():
        print(f"error: binary not found: {binary}", file=sys.stderr)
        return 2

    filter_set = {item.strip() for item in args.categories.split(",") if item.strip()}
    categories = sorted(manifest["platforms"])
    if filter_set:
        unknown = sorted(filter_set - set(manifest["platforms"]))
        if unknown:
            print(f"error: unknown categories: {', '.join(unknown)}", file=sys.stderr)
            return 2
        categories = [category for category in categories if category in filter_set]

    results = []
    for index, category in enumerate(categories, 1):
        entry = manifest["platforms"][category]
        result = run_platform(binary, entry, args.timeout)
        results.append(
            {
                "category": category,
                "manifest_status": entry["status"],
                "rationale": entry.get("rationale", ""),
                "smoke_url": entry.get("smoke_url"),
                **result,
            }
        )
        print(
            f"[{index}/{len(categories)}] {category}: "
            f"{entry['status']} -> {result['observed']} "
            f"({'match' if result['matched'] else 'DIFF' if result['matched'] is False else 'skip'})"
        )

    mismatches = [r for r in results if r["matched"] is False]
    skipped = [r for r in results if r["matched"] is None]
    summary = {
        "total": len(results),
        "matched": sum(1 for r in results if r["matched"] is True),
        "mismatches": len(mismatches),
        "skipped": len(skipped),
        "observed_working": sum(1 for r in results if r["observed"] == "working"),
    }
    report = {
        "schema_version": 1,
        "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "manifest": str(manifest_path),
        "binary": str(binary),
        "summary": summary,
        "platforms": results,
    }
    Path(args.report).write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")

    lines = [
        "## Live smoke report",
        "",
        f"Total: {summary['total']}, matched: {summary['matched']}, "
        f"mismatches: {summary['mismatches']}, skipped: {summary['skipped']}, "
        f"observed working: {summary['observed_working']}",
        "",
    ]
    if mismatches:
        lines.append("### Differences from manifest")
        lines.append("")
        for item in mismatches:
            lines.append(
                f"- `{item['category']}`: manifest `{item['manifest_status']}` -> "
                f"observed `{item['observed']}` ({item['detail']})"
            )
        lines.append("")
    if skipped:
        lines.append("### Skipped (no smoke URL)")
        lines.append("")
        for item in skipped:
            lines.append(f"- `{item['category']}`: {item['detail']}")
        lines.append("")
    summary_text = "\n".join(lines) + "\n"
    if args.summary_file:
        with open(args.summary_file, "a", encoding="utf-8") as handle:
            handle.write(summary_text)
    print(summary_text)

    if args.fail_on_mismatch and mismatches:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
