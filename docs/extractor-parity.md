# Extractor parity fixtures

The offline extractor parity harness uses a checked-in fixture derived from
gallery-dl **1.32.22**, our pinned compatibility oracle.

## Files

- `tests/fixtures/gallerydl-1.32.22-parity.json` contains:
  - public URL routing cases from gallery-dl's `test/results/*.py`
  - expected Python extractor class and category metadata
  - the expected ALD category mapping for routing assertions
  - extractor configuration option names found in gallery-dl extractor sources
- `tests/fixtures/parity_deferred_routing.txt` lists suites whose strict routing
  assertions are temporarily deferred until their routing ticket lands. Each
  entry names the GitHub issue(s) that close the gap.

The fixture contains no cookies, tokens, credentials, or personal data.

## Regenerate

Run from the ALD repository root with a gallery-dl 1.32.22 checkout available:

```sh
python3 scripts/generate_gallerydl_parity_fixture.py --gallery-dl ../gallery-dl
```

The generator uses only the Python standard library, validates that the
checkout version is exactly `1.32.22`, and writes deterministic sorted JSON.
Check the diff before committing a refreshed fixture.

When adopting a newer gallery-dl release, update both the generator's expected
version and the fixture filename, regenerate, review routing/config diffs, and
update this document and the parity tests together.

## Deferred suites

When a routing-parity ticket lands, remove its suite from
`tests/fixtures/parity_deferred_routing.txt`. Strict assertions for that suite
then run automatically in `tests/extractor_parity.rs`. Category-prefixed test
cases are always enforced regardless of deferral.
