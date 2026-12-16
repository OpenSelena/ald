# ald

Media gallery downloader written in Rust. Early work in progress; the goal is a
from-scratch Rust implementation covering gallery-dl's feature set.

## Status

| Area | State |
|---|---|
| CLI | basic (`-d`, `-D`, `-f`, `-c`, `-s`, `-j`, `--download-archive`, `-C`, `--no-part`, `--force`, `--list-extractors`) |
| Config | JSON (`~/.config/ald/config.json`, `-c FILE`) with `extractor.<category>.*` / `extractor.base.*` |
| Template engine | `{field}`, `{field:spec}` width/alignment/fill, `{field[start:end]}`, `{{`/`}}` |
| HTTP | reqwest + rustls, cookies.txt loading, retries, per-host concurrency via downloader |
| Archive | SQLite (`archive` table with `key TEXT PRIMARY KEY`) |
| Downloader | streaming, `.part` files, skip existing, simulate, concurrency |
| Extractors | Bluesky, e621/e926/e6ai, Safebooru, direct links |

Supported sites so far:

- `bluesky`: profiles (`/profile/<handle>`), media/posts/replies, single posts
- `e621`, `e926`, `e6ai`: tag searches and single posts
- `safebooru`: post listings/tag searches and single posts
- `directlink`: direct image/video/archive links

## Usage

```sh
# Simulate (print destinations)
ald -s https://bsky.app/profile/bsky.app

# Download to ./out
ald -d out https://e621.net/posts?tags=wolf

# Custom directory/filename formats
ald -D '{category}/{id}' -f '{id}_{num}.{extension}' 'https://safebooru.org/index.php?page=post&s=list&tags=hololive'
```

## Configuration

`~/.config/ald/config.json`:

```json
{
  "extractor": {
    "base": {
      "directory": "{category}",
      "filename": "{filename}.{extension}",
      "user-agent": "Mozilla/5.0 ..."
    },
    "bluesky": {
      "directory": "{category}/{author_handle}"
    }
  },
  "downloader": {
    "http": {
      "concurrent": 4,
      "retries": 3
    }
  }
}
```

## Development

- All builds and tests run in GitHub Actions (`.github/workflows/ci.yml`).
- `cargo test --all-targets` runs unit tests for config, templates, archive, and
  extractor parsers.

## License

GPL-2.0
