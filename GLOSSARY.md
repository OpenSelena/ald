# ALD

ALD is a media gallery downloader whose extractors mirror gallery-dl's site coverage.

## Language

**Extractor**:
A module that turns URLs for one platform or site family into media items and queued URLs.
_Avoid_: Scraper, plugin

**Platform**:
An upstream site or family of sites served by one or more extractors.
_Avoid_: Site module, source

**Category**:
The stable identifier an extractor uses for configuration, output directories, and archive keys.
_Avoid_: Extractor name, module name

**Working**:
A platform is working when its supported URLs extract expected media end-to-end under a defined configuration and environment. A platform blocked upstream is not working in that environment, but is not an ALD regression when gallery-dl is blocked identically.
_Avoid_: Supported, aligned

**Parity**:
Behavior equivalent to gallery-dl's Python extractor for the same URL and configuration: routing, extraction, metadata, output, and options.
_Avoid_: Compatibility, matching

**Compatibility oracle**:
The gallery-dl Python extractor implementation and its test fixtures used to decide expected behavior when ALD and gallery-dl differ.
_Avoid_: Reference implementation

**Routing parity**:
A URL supported by gallery-dl resolves to the equivalent ALD extractor and category instead of falling through to another extractor or a fallback.

**Upstream-blocked**:
A platform status where extraction cannot proceed in an environment because the upstream site blocks both ALD and gallery-dl with access controls.
_Avoid_: Broken

**Auth-required**:
A platform status where content requires credentials, cookies, or login artifacts not present in the test environment.
_Avoid_: Not working

**Dead**:
A platform status where the upstream site or domain no longer exists or no longer serves content.
_Avoid_: Retired, broken

**Streaming extraction**:
Extraction that delivers each fetched page's media items as pages arrive, instead of after all pages are fetched. Items already delivered survive a later page failure.
_Avoid_: Incremental download

**Paginated extractor**:
An extractor whose extraction fetches multiple sequentially dependent pages, where each page depends on a cursor or link from the previous page, before it can return items.
