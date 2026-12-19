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

## Routing precedence

URL resolution follows one shared order:

1. Explicit `<category>:<url>` prefix, forcing the registered extractor category.
2. Platform-specific extractors, in registry order.
3. Fallback order: `directlink`, then `ytdl`, then `generic`.

Host-agnostic `lolisafe` is never auto-selected because its upstream domains are
user-configured; use the explicit `lolisafe:<url>` prefix when needed.

## Offline HTTP replay

`tests/fixtures/http_replay.json` contains recorded public HTTP responses from
`e621.net` (populated post, legitimately empty tag search, missing-post error,
and a queued artist lookup), plus one explicitly marked synthetic `404` for the
queued artist feed to exercise queued-child failure. Responses store only
method, URL, status, `content-type` header, and body; no cookies, tokens, or
credentials are present.

`tests/http_replay.rs` exercises the production extraction path offline:

1. `resolve_input` resolves the raw input to an extractor and category.
2. `Extractor::extract_stream` runs the real extractor through the streaming
   entry point used by the CLI.
3. `http::Client::with_replay` serves recorded responses at the HTTP-client
   boundary. Unrecorded requests return an error immediately and never fall
   back to the network. The network escape hatches (`raw()` and
   `client_with_verify()`) also return errors in replay mode. No extractor has
   replay-specific hooks.

The replay harness enforces failure semantics:

- A case marked `populated` fails if extraction errors or yields zero items.
- A wrong category or fallback selection fails before extraction.
- A case marked `error` fails if extraction succeeds, catching swallowed
  errors.
- A case marked `empty` must return an explicit empty outcome (no items and no
  queued URLs) and remains a valid result.
- Queued-child extraction failures mark the command as failed in normal,
  simulate, and URL-printing modes, while legitimately empty resources exit
  successfully in those modes.

Responses are replayed by exact request method and URL, so refreshed fixtures
also document the exact request URLs ALD sends. Add new responses with
provenance notes, mark synthetic responses explicitly, and review the diff
before committing.

`ReplayTransport` also records request headers and bodies for request-visible
assertions, and `insert_sequence` supplies ordered responses for retry tests.

## Partial-result streaming

Paginated extractors use `Extractor::extract_stream` to send each item through
the streaming channel as soon as its page or API batch completes. Extraction
errors on a later page propagate to the command, but items already emitted stay
consumed and downloaded/simulated. ImgBB albums are the pilot:
`tests/streaming.rs` verifies page-one media survives a page-two failure, that
multi-page order is preserved, and that non-streaming `extract()` still returns
all pages.

## Shared HTTP behavior

The shared `http::Client` applies gallery-dl-compatible defaults to every
request:

- default Firefox User-Agent derived from the gallery-dl 1.32.22 version
  schedule, `Accept: */*`, `Accept-Language: en-US,en;q=0.5`, and
  `Accept-Encoding: gzip, deflate, br`
- `browser` presets (`firefox`, `firefox/140`, `firefox/128`, `chrome`,
  `chrome/138`, `chrome/111`, with optional `:windows`/`:linux`/`:macos`
  platform) sending browser-like headers (`Sec-Fetch-*`, `Connection`, client
  hints, matching UA/Accept)
- `user-agent` presets (`+firefox`, `+chrome`, `+gallery-dl`, `+google-bot`) or
  raw strings
- custom `headers` as maps or browser preset strings, and per-request headers
  overriding defaults by header name

Per-extractor options are scoped into the client for each extraction:
`extractor.<category>.browser` (or the built-in gallery-dl Firefox defaults for
artstation, behance, fanbox, picazor, simplyhentai, twitter, and vsco),
`headers`, `retries`, `retry-codes`, `sleep-retries`, `sleep-429`, and
`referer`, with `extractor.base.*` fallback. Scoped clients share the parent
cookie jar, replay transport, and session primitives.

The client keeps one cookie jar per run. Cookie files and browser cookies load
into it, `Set-Cookie` responses update it, replay requests record the resulting
`Cookie` header, and `cookie_value` / `set_cookie` / cookie export remain the
shared session primitives. Extractor-specific CSRF tokens, guest tokens, and
OAuth artifacts flow through the same client headers and form bodies.

GET, HEAD, and POST request methods share retry handling: network errors,
HTTP 429, 5xx responses, and configured `retry-codes` are retried up to the
configured `retries` count (default 4). `Retry-After` is honored for 429 and
503 responses; otherwise waits follow `sleep-429` (gallery-dl default 60
seconds for 429), `sleep-retries`, or linear backoff. Builder and redirect
errors are not retried. `tests/http_parity.rs` verifies default/custom/browser
headers, per-extractor scoped headers/retries, cookies, CSRF and guest-token
extractor flows, OAuth form/basic-auth requests, and GET/POST retry sequences
offline.

## Output and metadata parity

See `docs/output-parity.md` for the per-module output format and metadata
inventory and `docs/final-parity-report.md` for final coverage and known
limitations.
