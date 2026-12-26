# ALD benchmark suite

Reproducible head-to-head benchmark of `ald` against `gallery-dl` on live sites.
Built so the numbers survive being questioned: fixed task set, interleaved
repetitions, content hashes instead of file counts, and confidence intervals
instead of point estimates.

## Run it

```bash
# gallery-dl from PyPI latest, isolated
python3 -m venv /tmp/gdlvenv && /tmp/gdlvenv/bin/pip install -U gallery-dl

# 8 parallel shards, 2 repetitions each
for i in $(seq 0 7); do
  python3 benchmarks/run.py --shard $i --nshards 8 --reps 2 --timeout 120 \
      --ald "$HOME/.local/bin/ald" \
      --gdl /tmp/gdlvenv/bin/gallery-dl \
      --out benchmarks/results/$(date +%F)/raw/shard$i.jsonl
done

python3 benchmarks/score.py \
    --raw 'benchmarks/results/2026-12-23/raw/shard*.jsonl' \
    --out benchmarks/results/2026-12-23 \
    --ald-version 0.3.0 --gdl-version 1.32.23
```

`--categories booth,tenor,bellazon` restricts a run to named manifest
categories, for re-measuring a fixed extractor without the full 248-task sweep.

`score.py` writes `summary.json` and `REPORT.md` into the output directory.
Raw rows stay next to them, so every table can be recomputed.

## Task set

Every category in [`tests/live/platform_manifest.json`](../tests/live/platform_manifest.json)
that has a `smoke_url` — 252 tasks, covering all three manifest states
(`working`, `upstream-blocked`, `auth-required`). The manifest records *why* a
category fails, so a blocked site is measured and reported, not silently dropped.

## Design decisions

| choice | reason |
| --- | --- |
| `--range 1-3` | bounds each run so 252 tasks are affordable; identical for both tools |
| interleaved order, alternating per repetition | CDN latency, rate limits and time-of-day drift hit both tools equally |
| 2+ repetitions | exposes flakiness; a single pass cannot tell a dead site from a hiccup |
| SHA-256 content multiset | file *counts* lie (thumbnails, retries, duplicate names); content does not |
| `/usr/bin/time` | CPU seconds and peak RSS measured by the kernel, not estimated in Python |
| 120 s timeout counted as failure | hung site and broken extractor both fail the user |
| parallel shards, disjoint task slices | wall-clock stays sane without two workers hitting the same site |

## Index

```
score = 100 * (0.50 * success + 0.30 * fidelity + 0.20 * speed)
```

- **success** — attempts that produced at least one file with exit code 0.
  Reported with a Wilson 95% interval.
- **fidelity** — of everything *either* tool retrieved for a task, the share of
  file contents (by SHA-256) this tool retrieved. Catches "downloads something"
  versus "downloads the same thing".
- **speed** — share of the speed budget from median wall time of successful
  runs: `other_median / (ald_median + gdl_median)`. Median and p90 carry
  bootstrap 95% intervals.

Weights favour correctness over speed on purpose: a downloader that misses files
is not faster, it is worse. Change the weights in `score.py` if you disagree —
the raw data supports it.

## Honesty rules

- A task where both tools fail is reported as such, never as a win.
- `upstream-blocked` categories stay in the denominator, so ALD cannot inflate
  its score by dropping hard tasks.
- Everything runs from one residential IP; a datacenter runner would measure the
  bot walls, not the extractors.
- Reference tool is always the latest published gallery-dl, pinned per report.
