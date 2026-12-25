# ALD vs gallery-dl benchmark — 2026-12-25

* ALD `0.4.0` vs gallery-dl `1.32.23`
* 248 tasks (every manifest category with a live URL) x 2 repetitions x 2 tools = 992 runs, interleaved A/B and B/A
* Same residential IP, same `--range 1-3 --child-range 1-3`, 60s cap, 2026-12-25, GitHub-built ALD binary

## Index

`score = 100 * (0.50*success + 0.30*fidelity + 0.20*speed)`

| metric | ALD | gallery-dl |
| --- | --- | --- |
| **composite score** | **58.8** | **57.4** |
| success rate | 45.8% (41.4-50.2%) | 46.2% (41.8-50.6%) |
| fidelity (content SHA-256) | 82.7% | 84.9% |
| median time | 3.72s (3.01-4.57) | 4.68s (3.91-5.97) |
| p90 time | 19.74s | 22.73s |
| CPU per run (median) | 0.07s | 0.52s |
| peak RSS (median) | 23.1 MB | 46.2 MB |
| files | 757 | 807 |
| MB | 1017.2 | 1027.5 |

## Outcome

* both tools succeeded: 104 tasks
* ALD only: 13 (4chanarchives, deviantart, fapachi, flickr, gelbooru, imgpile, naver-chzzk, pixiv, plurk, speakerdeck, warosu, xasiat, ytdl)
* gallery-dl only: 16 (500px, arena, bellazon, booth, bunkr, fantia, filester, furry34, hentai2read, kemono, khinsider, leakgallery, lensdump, mangafreak, subscribestar, tenor)
* faster on shared tasks: ALD 65, gallery-dl 39

## Stability across repetitions

| tool | consistent (all reps agree) | flaky |
| --- | --- | --- |
| ALD | 241 | 7 |
| gallery-dl | 237 | 11 |

## Failure taxonomy (all attempts)

| class | ALD | gallery-dl |
| --- | --- | --- |
| connect | 4 | 2 |
| dns | 4 | 0 |
| empty | 52 | 41 |
| http_403 | 23 | 39 |
| http_404 | 16 | 14 |
| ok | 227 | 229 |
| rc_1 | 105 | 12 |
| rc_16 | 0 | 12 |
| rc_20 | 0 | 4 |
| rc_4 | 0 | 64 |
| rc_64 | 0 | 24 |
| rc_8 | 0 | 2 |
| timeout | 65 | 53 |

## Method

* Task set: `tests/live/platform_manifest.json`, every category with a `smoke_url`.
* Each task runs once per tool per repetition, order alternated per repetition.
* Success = exit code 0 and at least one file downloaded.
* Fidelity = share of the union of file contents (SHA-256) that a tool retrieved.
* Speed share = the other tool's median / (both medians), from successful runs only.
* Timeouts (60 s) count as failures; CPU and peak RSS come from `/usr/bin/time`.
* Raw rows: `raw/shard*.jsonl` next to this report.
