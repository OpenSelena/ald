# Live smoke tests and platform manifest

Required pull-request CI stays offline and deterministic (see
`docs/adr/0002-live-network-tests-outside-required-ci.md`). Live checks run in
a separate scheduled or manually triggered workflow against the reviewed
manifest in `tests/live/platform_manifest.json`.

## Manifest

The manifest covers every registered ALD category. Each entry has:

- `status`: one of the reviewed states from `GLOSSARY.md`
  - `working`: live extraction is expected to produce media or queued results
  - `auth-required`: protected resources need cookies, session, guest-token,
    or API credentials
  - `upstream-blocked`: the platform blocks automated extraction or has not
    passed reviewed live verification
  - `dead`: the upstream site or domain no longer serves usable content
- `rationale`: justification for non-working states and optional review notes
  for working states
- `smoke_url`: representative public URL (or explicit category-prefixed input)
  used by the smoke runner; `null` for interactive/config-only extractors such
  as `oauth` and `lolisafe`

The manifest is reviewed data, not an auto-generated snapshot. The smoke
runner reports differences from it; it never rewrites it silently.

## Running locally

```sh
cargo build --release
python3 scripts/live_smoke.py \
  --binary ./target/release/ald \
  --manifest tests/live/platform_manifest.json \
  --report live-smoke-report.json
```

Useful flags:

- `--categories twitter,instagram` runs a subset (also the workflow input)
- `--timeout 20` sets the per-request timeout passed to ALD
- `--validate-only` checks manifest structure without network access
- `--fail-on-mismatch` returns non-zero when observed results differ
- `--summary-file PATH` appends a Markdown summary, such as
  `$GITHUB_STEP_SUMMARY`

The runner executes each manifest URL with `ald --dump-json --jsonl` under a
temporary destination directory, counts extracted items and queued URLs, and
classifies the observation as `working`, `empty`, `failed`, or `skipped`.
Differences are reported for:

- manifest `working` that observed `empty` or `failed`
- manifest non-working that unexpectedly observed `working`
- categories without a `smoke_url` (listed as `skipped`)

## Workflow and review

`.github/workflows/smoke.yml` runs weekly on a schedule and on manual
`workflow_dispatch` with an optional category filter. It builds the release
binary, runs `scripts/live_smoke.py`, writes the report to the workflow summary,
and uploads `live-smoke-report.json` as an artifact. It is separate from the
offline pull-request CI workflow and does not gate pull requests.

Review each smoke report by checking reported differences, confirming whether
the platform is still working/auth-required/upstream-blocked/dead, adding a
recorded deterministic regression test for confirmed ALD-side failures, and
updating the manifest entry and rationale in a reviewed change.
