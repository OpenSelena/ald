# ALD vs gallery-dl benchmark — 2026-12-23

* ALD `0.3.0` vs gallery-dl `1.32.23`
* 248 tasks (every manifest category with a live URL) x 2 repetitions x 2 tools = 972 runs, interleaved A/B and B/A
* Same residential IP, same `--range 1-3`, 2026-12-23, GitHub-built ALD binary

## Index

`score = 100 * (0.50*success + 0.30*fidelity + 0.20*speed)`

| metric | ALD | gallery-dl |
| --- | --- | --- |
| **composite score** | **55.7** | **55.1** |
| success rate | 47.3% (42.9-51.8%) | 39.7% (35.5-44.1%) |
| fidelity (content SHA-256) | 71.2% | 86.2% |
| median time | 3.81s (3.03-4.64) | 4.34s (3.7-5.23) |
| p90 time | 21.67s | 26.95s |
| CPU per run (median) | 0.06s | 0.53s |
| peak RSS (median) | 23.1 MB | 46.3 MB |
| files | 568 | 2727 |
| MB | 820.3 | 2206.7 |

## Outcome

* both tools succeeded: 90 tasks
* ALD only: 32 (2ch, 4chanarchives, 8muses, agnph, arcalive, bbc, bilibili, deviantart, fapachi, gelbooru, hatenablog, hotleak, imgpile, imhentai, lynxchan, mangataro, mangatown, myportfolio, naver-blog, naver-chzzk, pixiv, plurk, rawkuma, simplyhentai, speakerdeck, tapas, tumblr, vanillarock, vipergirls, warosu, xasiat, ytdl)
* gallery-dl only: 13 (500px, arena, bunkr, fantia, filester, hentai2read, kemono, khinsider, leakgallery, lensdump, recursive, rule34us, subscribestar)
* faster on shared tasks: ALD 54, gallery-dl 36

## Stability across repetitions

| tool | consistent (all reps agree) | flaky |
| --- | --- | --- |
| ALD | 237 | 11 |
| gallery-dl | 240 | 8 |

## Failure taxonomy (all attempts)

| class | ALD | gallery-dl |
| --- | --- | --- |
| connect | 4 | 2 |
| dns | 4 | 0 |
| empty | 44 | 36 |
| http_403 | 24 | 39 |
| http_404 | 14 | 15 |
| ok | 230 | 193 |
| rc_1 | 105 | 9 |
| rc_16 | 0 | 12 |
| rc_20 | 0 | 4 |
| rc_4 | 0 | 63 |
| rc_64 | 0 | 24 |
| rc_8 | 0 | 2 |
| timeout | 61 | 87 |

## Method

* Task set: `tests/live/platform_manifest.json`, every category with a `smoke_url`.
* Each task runs once per tool per repetition, order alternated per repetition.
* Success = exit code 0 and at least one file downloaded.
* Fidelity = share of the union of file contents (SHA-256) that a tool retrieved.
* Speed share = the other tool's median / (both medians), from successful runs only.
* Timeouts (120 s) count as failures; CPU and peak RSS come from `/usr/bin/time`.
* Raw rows: `raw/shard*.jsonl` next to this report.
