# Final extractor parity report

Baseline: gallery-dl **1.32.22** (`tests/fixtures/gallerydl-1.32.22-parity.json`).

## Achieved coverage

- Routing parity: the pinned fixture contains 3,139 public URL routing cases.
  `tests/extractor_parity.rs` passes the full non-deferred matrix and all
  category-prefixed cases; deferred suites are limited to the explicit list in
  `tests/fixtures/parity_deferred_routing.txt`.
- Configuration parity: all 383 documented extractor options across the 104
  fixture modules have an explicit `handled` or `excluded` policy in
  `docs/config-parity.md`, enforced by `tests/config_parity.rs`.
- Output and metadata parity:
  - Core social modules (#24): Twitter, Instagram, Pixiv/pixiv-novel, Tumblr,
    Reddit, and TikTok adopt gallery-dl directory/filename/archive formats,
    nested metadata (`user`, `author`, `media`, `file`, `creator`, etc.), and
    item metadata fields, with golden path rendering in
    `tests/output_parity.rs` and replay regressions in
    `tests/live_regressions.rs`.
  - Creator/API/gallery majors (#25): Bluesky, Mastodon, Misskey, Patreon,
    Kemono, Facebook, DeviantArt, Flickr, ArtStation, Civitai, Danbooru,
    Fanbox, XenForo, MangaDex, and SteamGridDB adopt their pinned defaults and
    golden path tests.
  - Remaining batch A (#26): Nitter, Unsplash, VSCO, Tenor, Zerochan,
    Sizebooru, Philomena, Paheal, Rule34.xyz, and Wallhaven.
  - Remaining batch B (#27): AO3, Postmill, Foolslide, MangaFire, Webtoons,
    Poipiku, Itaku, Skeb, Booth, and Xfolio (already matching baseline).
  - Continuation batch C1 (post-program full-rewrite follow-up): the booru
    family — Gelbooru, Gelbooru v0.1 sites, Safebooru/Gelbooru v0.2 sites,
    Moebooru, Sankaku, Sankakucomplex news, Twibooru, Realbooru, and Scatbooru
    — now adopt their pinned formats with per-mode directory/archive overrides
    and golden tests. Live smoke (GitHub runs 50515374759, 50515747889) flipped
    Twibooru and Realbooru to `working` in the manifest; the other six remain
    `upstream-blocked` with run-specific rationales (GitHub-IP 403/401/timeout).
  - Continuation batch C2 (art sites): FurAffinity, Inkbunny, Newgrounds,
    Aryion, Iwara, and Weasyl adopt their pinned formats (including
    Inkbunny favorites resolution, Newgrounds `_index`/`_type`, Iwara
    `user[name]`/`type`/`file_id`, and Weasyl `submitid`/`journalid` fields)
    with golden tests. Live smoke (GitHub runs 50518409415, 50519205832)
    flipped Inkbunny and Iwara to `working`; FurAffinity/Newgrounds/Weasyl
    observed GitHub-IP 403 and Aryion empty success, so they stay
    `upstream-blocked` with run-specific rationales.
  - Continuation batch C3 (manga readers): Manganelo, MangaFreak, MangaHere,
    MangaPark, MangaRead, MangaTaro, MangaTown, Comick, and DynastyScans
    adopt the shared ChapterExtractor directory/filename/archive formats
    (with Comick covers and DynastyScans image overrides), and Mangoxo adopts
    its album formats. Live smoke (GitHub runs 50520496335, 50521514172)
    flipped DynastyScans, MangaHere, MangaRead, MangaTaro, and MangaTown to
    `working`; Comick/MangaPark/Mangoxo observed GitHub-runner 403/405/network
    failures and MangaFreak/Manganelo empty results, so they stay
    `upstream-blocked` with run-specific rationales.
  - Continuation batch C4 (image hosts): Imgur, Pixeldrain, Gofile, Bunkr,
    Chevereto sites, and ImageChest adopt their pinned formats (including
    Imgur album and Pixeldrain album/folder overrides, Chevereto
    `{user}/{album}` directory, and ImageChest gallery formats) with golden
    tests. Live smoke (GitHub runs 50523267332, 50523922307) flipped Imgur,
    Pixeldrain, and ImageChest to `working`; Bunkr/Gofile/Chevereto observed
    GitHub-runner 403/API/empty results and stay `upstream-blocked` with
    run-specific rationales.
  - Continuation batch C5 (creator platforms): Boosty, Ci-en, Fantia, and
    SubscribeStar adopt their pinned formats (Boosty `user`/`post`/`file` JSON
    plus media-route overrides, Ci-en nested `author`/`name`, Fantia and
    SubscribeStar post/file naming) with golden tests. Live smoke (GitHub runs
    50525141843, 50525584903) flipped Ci-en, Fantia, and SubscribeStar to
    `working`; Boosty's homepage smoke URL returned 401 and was switched to a
    real post URL, which extracted 1 item in run 50526510124 and flipped Boosty
    to `working`.
  - Continuation batch C6 (image hosts part 2): Catbox, ImageBam, ImageFap,
    ImgBB, ImgBox, Lensdump, and Telegraph adopt their pinned formats
    (including Catbox file overrides, ImageBam single-image overrides, ImageFap
    numbered filenames, ImgBB nested user/album directories, ImgBox and
    Lensdump single-image overrides, and Telegraph `num_formatted` filenames)
    with golden tests. Live smoke (GitHub runs 50530909344, 50532074955) flipped
    Catbox, ImgBB, ImgBox, and Telegraph to `working`; ImageBam/ImageFap/Lensdump
    observed empty/404/redesign failures and stay `upstream-blocked` with
    run-specific rationales.
  - Continuation batch C7 (audio/media file hosts): Soundgasm, Whyp,
    Webmshare, Mixdrop, Uploadir, and Audiochan adopt their pinned formats
    (including Whyp/Audiochan nested JSON fields, Webmshare optional title,
    and Mixdrop/Uploadir archive names) with golden tests. Live smoke (GitHub
    runs 50533561388, 50533912297) flipped Soundgasm and Whyp to `working`;
    Audiochan/Mixdrop/Uploadir/Webmshare observed empty/missing-script/DNS/403
    failures and stay `upstream-blocked` with run-specific rationales.
  - Continuation batch C8 (blog/social platforms): BBC, Blogger, HatenaBlog,
    Livedoor, Lofter, Pixnet, and Weibo adopt their pinned formats (including
    nested blog/post, user/status, post JSON fields, Pixnet photo/set
    overrides, and Weibo album overrides) with golden tests. Live smoke
    (GitHub runs 50534739862, 50536360182) flipped BBC, Blogger, HatenaBlog,
    Livedoor, and Lofter to `working`; Pixnet's new /albums layout and Weibo's
    403 ajax response stay `upstream-blocked` with run-specific rationales.
    Plurk was subsequently adopted in C25 as a queue-only extractor with
    default directory/filename formats and archive disabled.
  - Continuation batch C9 (remaining image/file hosts): Erome, Cyberdrop,
    Cyberfile, Imagepond, ImageShack, Imgth, Imgpile, and Koofr adopt their
    pinned formats (including Cyberdrop media directory override, ImageShack
    owner/gallery directories, Imgpile post JSON, and Koofr post/path
    formats) with golden tests. Live smoke (GitHub runs 50538118079,
    50539426781) flipped ImageShack and Koofr to `working`; the other six
    observed empty/410/password/404/markup/TLS failures and stay
    `upstream-blocked` with run-specific rationales.
  - Continuation batch C10 (repos/music/social): E621, KHInsider, Wikimedia,
    Itch.io, Tapas, VK, and RedGifs adopt their pinned formats (including
    nested album/series/user/game JSON, VK album/tag/wall overrides, RedGifs
    gallery/num filename and directory overrides, and Wikimedia file
    directories) with golden tests. Live smoke (GitHub runs 50540252206,
    50541937228) keeps E621 `working` and flips Itch.io, RedGifs, Tapas, and
    VK to `working`; KHInsider's Cloudflare 403 and Wikimedia's API failure
    stay `upstream-blocked` with run-specific rationales.
  - Continuation batch C11 (gallery/photo sites): WikiFeet, Fapello, Ahottie,
    Cfake, Architizer, Listal, MyPortfolio, Lightroom, and Desktopography
    already matched their pinned gallery-dl formats and are adopted with
    golden tests. Live smoke (GitHub runs 50543044524, 50543595828) flipped
    Lightroom and WikiFeet to `working`; the other seven observed
    failed/403/empty/reset/inconsistent results and stay `upstream-blocked`
    with run-specific rationales.
  - Continuation batch C12 (misc galleries): SlideShare, SpeakerDeck,
    Keenspot, Madokami, Nijie, Everia, Xasiat, and Yourlesbians already matched
    their pinned formats (with Nijie favorite/nuita overrides) and are adopted
    with golden tests. Live smoke (GitHub runs 50549567852, 50549987941) flipped
    Everia, SpeakerDeck, and Yourlesbians to `working`; the other five observed
    connection/auth/layout/403 failures and stay `upstream-blocked` with
    run-specific rationales.
  - Continuation batch C13 (format-aligned galleries): ComedyWildlifePhoto,
    ComicVine, Fapachi, FitNakedGirls, GirlsWithMuscle, Nudostar, YTDL, and
    Generic adopt their pinned formats (including FitNakedGirls video/blog
    archive overrides and Nudostar GalleryExtractor defaults) with golden
    tests. Live smoke (GitHub runs 50552409445, 50552899169) flipped Fapachi,
    FitNakedGirls, and YTDL to `working`; the others observed 403/markup/429
    failures and stay documented with run-specific rationales.
  - Continuation batch C14 (art/photo platforms): Picarto, Piczel,
    Toyhouse, Pexels, PhotoVogue, Foriio, Are.na, and WallpaperCave adopt
    their pinned formats (including Piczel folder overrides, Pexels
    collection/search/user directories, PhotoVogue/Foriio/Are.na nested
    JSON fields, and WallpaperCave archive disabled) with golden tests. Live
    smoke (GitHub runs 50557145824, 50557938438) flipped Foriio, Picarto,
    Piczel, and WallpaperCave to `working`; the other four observed
    403/404/500/Cloudflare failures and stay `upstream-blocked` with
    run-specific rationales.
  - Continuation batch C15 (adult gallery sites): Okporn, Pornpics,
    Fuskator, Pornstars.tube, Hotleak, LeakGallery, S3ndpics, and Thefap adopt
    their pinned formats (including GalleryExtractor defaults, Hotleak and
    LeakGallery filenames, S3ndpics nested user directory, and Thefap archive
    names) with golden tests. Live smoke (GitHub runs 50560981690, 50561624176)
    flipped LeakGallery, Okporn, Pornstars.tube, and S3ndpics to `working`;
    the other four observed request/timeout/empty/inconsistent results and stay
    `upstream-blocked` with run-specific rationales.
  - Continuation batch C16 (small utility/gallery modules): Noop,
    Directlink, Recursive, URLGalleries, SxyPix, Lexica, TMOHentai, and
    HentaiCosplays adopt their pinned formats (including disabled archives
    for Noop/Recursive, GalleryExtractor defaults for URLGalleries/SxyPix/
    TMOHentai, Lexica search tags, and HentaiCosplays site/filename fields)
    with golden tests. Live smoke (GitHub runs 50563235890, 50563911198)
    keeps Directlink/Noop/Recursive `working`; the other five observed
    request/timeout/403 failures and stay `upstream-blocked` with
    run-specific rationales.
  - Continuation batch C17 (manga readers part 2): SenManga, TCBScans,
    Kaliscan, Komikcast, Hiperdex, MangaFox, ReadComicOnline, and WeebCentral
    adopt the shared ChapterExtractor directory/filename/archive formats
    (with chapter-minor parsing and ReadComicOnline comic/issue formats) with
    golden tests. Live smoke (GitHub runs 50565863690, 50566458662) observed
    request/404/403/empty failures for all eight, which stay
    `upstream-blocked` with run-specific rationales.
  - Continuation batch C18 (adult tube/video sites): Eporner, AdultEmpire,
    XVideos, xHamster, FikFap, and Motherless adopt their pinned formats
    (including nested user/gallery/author JSON, FikFap hashtag overrides,
    and Motherless gallery/group overrides) with golden tests. Live smoke
    (GitHub runs 50568776854, 50570282120) observed empty/404/request/content
    failures for all six, which stay `upstream-blocked` with run-specific
    rationales.
  - Continuation batch C19 (imageboards/chan archives): Warosu, Vichan,
    Jschan, LynxChan, FoolFuuka, Szurubooru, Rule34.us, and Rule34Vault adopt
    their pinned formats (including board/subject directory fields,
    FoolFuuka nested board JSON/timestamps, and Szurubooru/Rule34Vault
    search/playlist overrides) with golden tests. Live smoke (GitHub runs
    50570955836, 50572620522) flipped FoolFuuka, LynxChan, and Vichan to
    `working`; the other five observed 403/timeout/400/request failures and
    stay `upstream-blocked` with run-specific rationales.
  - Continuation batch C20 (manga readers part 3): HentaiHere, WeebDex,
    Rawkuma, MangaReader, Hentai2Read, Dandadan, MyHentaiGallery, and Imhentai
    adopt their pinned formats (including ChapterExtractor defaults and
    reader-specific metadata normalization) with golden tests. Live smoke (GitHub runs 50582527414,
    50583176030) flipped Dandadan and Imhentai to `working`; the other six
    observed empty/DNS/timeout/403/522 failures and stay `upstream-blocked`
    with run-specific rationales.
  - Continuation batch C21 (misc galleries): Kabeuchi, GirlsReleased, Picazor,
    Furry34, Pictoa, Issuu, WikiArt, Seiga, Pillowfort, and Vanillarock adopt
    their pinned formats (including nested document metadata for Issuu,
    Pillowfort post/title fallbacks, and Seiga gallery defaults) with golden
    tests. Live smoke (GitHub runs 50582532041, 50583181246 and 50584930657,
    50586188823) flipped Furry34, Pictoa, Seiga, and Vanillarock to `working`;
    the other six observed 403/user-not-found/404/empty/invalid-JSON failures
    and stay `upstream-blocked` with run-specific rationales.
  - Continuation batch C22 (adult/archive galleries): ArcaLive, Poringa,
    Nozomi, Tungsten, Vipergirls, Slickpic, TheHentaiWorld, NSFWAlbum,
    JoyReactor, and DankeFuerLesen adopt their pinned formats (including
    per-mode directory/archive overrides, nested user/album/tag metadata, and
    chapter extraction formats) with golden tests. Live smoke (GitHub runs
    50582541324, 50583186417, 50584930657, 50586188823, 50586202087,
    50586206458, 50586197965, 50586726490) flipped Poringa, Tungsten,
    Vipergirls, NSFWAlbum, JoyReactor, and DankeFuerLesen to `working`; the
    other four observed 403/timeouts; Nozomi's home URL smoke was cancelled
    after ~82s and remains `upstream-blocked`.
  - Continuation batch C23 (misc social/archive galleries): Tumblrgallery,
    NekoHouse, Shimmie2, Yiffverse, AGNPH, SmugMug, Filester, Turbo, Pholder,
    and Shopify adopt their pinned formats (including search/tag/playlist
    overrides, SmugMug nested user/album/image JSON, Filester folder
    overrides, Turbo album-less overrides, Pholder subreddit naming, and
    Shopify collection/product JSON) with golden tests. Live smoke (GitHub
    runs 50582541324, 50583186417, 50582545902, 50583191843) flipped
    Yiffverse, Filester, Turbo, and Shopify to `working`; the other six
    observed 403/timeout/DNS/404 failures and stay `upstream-blocked`.
  - Continuation batch C24 (manga/social/adult parity): AllPornComic, Behance,
    Bellazon, Bilibili, Discord, Fansly, Lolisafe, Luscious, and Naver Blog
    adopt their pinned formats (including allporncomic JSON path slicing,
    Behance owners joins, Bellazon nested thread/post JSON, Discord server/DM/
    asset overrides, Fansly nested account/file JSON, Lolisafe album naming,
    Luscious nested album JSON, and Naver Blog nested blog/post/date parsing)
    with golden tests. Live smoke (GitHub runs 50582545902, 50583191843,
    50582550838, 50583584597) flipped Behance and Bilibili to `working`;
    Naver Blog observed timeout; Lolisafe skipped (category-prefixed
    requirement), Discord and Fansly remain `auth-required`, and the other
    modules observed 403/404/timeout failures with run-specific rationales.
  - Continuation batch C25 (final social/helper extractors): Naver Chzzk,
    OAuth, Pinterest, Plurk, Pornhub, Scrolller, Sex.com, SimplyHentai, and
    URL shortener adopt their pinned formats (including Naver Chzzk nested
    user JSON, Pinterest mode-specific board/section/search/user/related
    overrides, Pornhub gallery/gif overrides, Scrolller user override,
    Sex.com folder-mode overrides, and queue-only helper defaults with
    archives disabled) with golden tests. Live smoke (GitHub runs 50582550838,
    50583584597, 50582555524, 50583591502) flipped Naver Chzzk, Pinterest,
    Plurk, Scrolller, and Sex.com to `working`; OAuth remains `auth-required`,
    Pornhub observed 404, SimplyHentai Cloudflare 403, and URL shortener's
    resolved target had no registered extractor, so they remain
    `upstream-blocked`.
  - Streaming extraction follow-up (#29 spec, tickets #30–#32): paginated
    extractors now deliver media items page-by-page to the downloader instead
    of collecting everything first, with per-page progress lines and warn-and-
    stop behavior on later-page failures. Covered families: booru APIs
    (Danbooru, Moebooru, Szurubooru), social feeds (Twitter, Bluesky, Mastodon,
    Reddit, Pixiv, Kemono/Coomer, Instagram Tagged), and FoolFuuka paginated
    item modes; HTTP retries log loudly with redacted URLs globally. Replay
    streaming tests prove page-one items survive later-page failures; queue-only
    board modes and single-request extractors remain collect-first by design.
  - `docs/output-parity.md` accounts for every fixture module and every
    registered extractor category; `tests/output_parity.rs` verifies an
    explicit `adopted` or `excluded` policy for each one and renders golden
    directory, filename, and archive paths for adopted modules.
- Live extraction regression coverage: recorded offline replay tests cover
  Xfolio, Bilibili, Cloudflare/header presets, Twitter/X, Instagram, TikTok,
  and API contract responses for Luscious/500px/Behance/Scrolller/Mangapark/
  Civitai. The reviewed status manifest is
  `tests/live/platform_manifest.json` (documented in `docs/live-smoke.md`).

## Verification

All validation was performed through GitHub Actions offline CI (no local
builds), including `cargo build --all-targets`, `cargo test --all-targets`,
and `cargo clippy --all-targets -- -D warnings`. Final green code CI run:
`https://github.com/OpenSelena/ald/actions/runs/50650816712` on commit
`7a17e6b` (superseding earlier closeout runs as batches land); the subsequent
manifest/report closeout commit is validated by required CI as well.

- Local residential-IP smoke (2026-12-20): all 167 `upstream-blocked`/`auth-required`
  categories with a smoke URL were retested from a residential IP using a
  GitHub-built binary (Release workflow artifact; no local compile, so no local
  cargo cache/target garbage). 41 categories produced results on the first pass
  and 39 of them reproduced on a second pass (flickr and patreon were
  inconsistent, 1 of 2 runs). Confirmed local flips include agnph, arcalive,
  eporner, furaffinity, rawkuma, girlsreleased, warosu, weebcentral, and majors
  that had only been pending verification (ao3, danbooru, deviantart, facebook,
  fanbox, gelbooru, kemono, tumblr, wikimedia, xenforo; flickr and patreon were
  the inconsistent pair). This confirms many
  GitHub-smoke failures were datacenter-IP blocks rather than extractor bugs.
  Statuses in `tests/live/platform_manifest.json` were kept (the manifest is
  judged against the GitHub smoke reference); the local evidence is recorded in
  each flipped category's rationale. Categories still failing locally include
  nozomi and naver-blog (timeouts even residentially), pornhub (timeout),
  pillowfort (invalid JSON), discord (missing token), fansly (empty without
  token), and the 15 excluded modules with no ALD extractor.

## Remaining known limitations

- Continuation batch C26 (previously excluded modules): audit found most of
  the 15 were already ported under differently-named ALD files (chan2ch.rs,
  photo35.rs, px500.rs, naverwebtoon.rs, imagehosts.rs, joyreactor.rs for
  reactor) but never format-adopted. Adopted gallery-dl formats for 2ch, 2chan,
  2chen, 35photo, 3dbooru, 4archive, 4chan, 4chanarchives, 500px, 8chan, 8muses,
  imagehost, and naver-webtoon (plus joyreactor alignment to reactor.py), with
  golden tests. `booru` (base class only; covered via instance extractors) and
  `reactor` (ported as the joyreactor category) remain excluded rows with
  corrected rationales. Local residential-IP smoke (GitHub-built binary, no
  local compile) confirmed 2ch, 2chan, 8muses, 4chan (board URL; old thread
  smoke URL pruned), and naver-webtoon (current detail URL; old bestChallenge
  URL redirects home); the rest remain blocked/timeout/non-JSON locally with
  per-category rationales in the manifest.

- Modules still marked `excluded` in `docs/output-parity.md` are explicit
  permanent exclusions for gallery-dl modules without a standalone ALD
  category (base classes and already-covered instance families); each is
  documented rather than silently claimed as output parity.
- Live network smoke tests remain subject to auth-required or upstream-blocked
  statuses recorded in `tests/live/platform_manifest.json`; CI validation is
  offline-only as required.
- Optional gallery-dl behaviors explicitly excluded in `docs/config-parity.md`
  remain unsupported where documented (for example, browser/CAPTCHA style
  automation and optional metadata fetch modes).

## Live verification audit (2026-12-22/23)

Full installed-binary smoke of all 252 manifest categories
(`ald -d <tmp> --range 1-3 <smoke_url>`, residential IP, files deleted after
verdict; artifact `tests/live/baseline-smoke-2026-12-22.json`): PASS 102,
FAIL 99, TIMEOUT 26, EMPTY 21, NO_URL 4. Every FAIL was compared against
gallery-dl 1.32.22 (`tests/live/gallerydl-compare-fails-2026-12-22.json`,
`tests/live/retest-fails-2026-12-22.json`); timeouts were retried at a 300s
cap and auth categories with Firefox cookies.

Real ALD bugs found and fixed (each live-verified twice, exit 0):

- `dandadan` (`2302577`): accept `*.dandadan.net` chapter hosts.
- `imgpile` / `imhentai` (`acf45e8`, `e78d944`): current CDN-anchor and
  thumbnail-template page layouts.
- `wikiart` (`09db425`): `json=3`-only artist-collection pagination
  (duplicate `json` params returned empty).
- `keenspot` / `agnph` (`e78b2e8`): protocol-relative URLs inherit the root
  scheme; agnph `http://` file URLs upgraded to https.
- `bunkr` (`184845b`): album extraction now at gallery-dl API parity
  (`window.albumFiles` + `_001_v2` POST + XOR decrypt); the CDN still
  returns 403 on download to both tools, so it stays `upstream-blocked`.
- Earlier same-day fixes: Twitter user-id/transaction-id/streaming
  (`ad848da`, `cb7c788`, `f413259`), Instagram Polaris-first resolve/fallback
  (`d49ab86`), Facebook Highlights pagination (`58417db`..`78b21d0`,
  full-profile download verified: 286 files).

Manifest statuses updated from this evidence (`reviewed_at` 2026-12-23,
plus repeat-smoke promotions in `c16fa52`, TLS-fix promotions, and
paginated-streaming and zero-diff-audit promotions 2026-12-23, plus the
default-`Referer` and weasyl-journal promotions 2026-12-23): 135 `working`,
7 `auth-required`, 110 `upstream-blocked`.
`working` requires
repeated live PASS evidence (prior local/GitHub evidence plus a 2026-12-22
baseline PASS, or two post-fix PASS runs); single-run PASS rows stay
`upstream-blocked` pending repetition. Downgrades from `working` are limited
to FAIL/EMPTY baseline verdicts (e.g. dead fixtures `tiktok`, `everia`) and
are recorded per-category in the manifest rationales.

Remaining failure classes are upstream, not ALD parse bugs: Cloudflare/TLS
fingerprint bot walls (same-minute Python/curl 200 vs ALD 403 with identical
headers; captured ClientHellos showed ALD's `native-tls` defaults differ from
urllib3/curl — cipher order, session_ticket extension, missing ALPN/padding.
Resolved 2026-12-23 (`ef54d4c`..`89da157`) with a vendored `native-tls` patch
(security level 2, `NO_TICKET`, explicit Python-order cipher list),
system OpenSSL on Linux-gnu, and reqwest `native-tls-alpn`+`http2` features:
cipher order and supported groups now match Python exactly and ALPN is
present (padding extension still absent, ALPN position differs). Live
re-verification (double runs, `tests/live/cf-cluster-2026-12-23.json`)
promoted allporncomic, picazor, bellazon, vsco, artstation, and xasiat to
`working`; listal/simplyhentai then passed the TLS wall but still timed out on
eager pagination (fixed by streaming, below), and
tungsten/toyhouse/weasyl/slickpic/behance still fail their
stricter bot walls.),
dead instance APIs (misskey, mastodon,
girlsreleased set API), dead fixtures (everia media, tiktok shortlink,
lensdump adult gate), DNS failures (kemono.cr, media.128ducks.com), and
the remaining eager pagination cases listed in the streaming section below.
The 4 NO_URL rows (`foolslide`, `lolisafe`, `noop`, `oauth`) keep
their design-based statuses.

## Paginated streaming (2026-12-23)

gallery-dl streams a listing and stops as soon as `--range`/`--chapter-range`
is satisfied; ALD previously materialised every page before emitting the first
item, so listing-first categories timed out. Seven extractors now override
`Extractor::extract_stream` and push `MediaItem`s as each page is parsed, so
the range filter can stop extraction early
(`529dee6`, `26a0ef0`, `7803385`):

- `hotleak` — creator, category, and search listings; per-post detail pages are
  fetched inline.
- `rule34us` — tag-mode post listings.
- `listal` — picture/listing pages.
- `simplyhentai` — listing pages, via a shared `fetch_gallery_items` helper.
- `4chanarchives` — board mode, thread by thread.
- `itaku` — image/post listings via `stream_images`/`stream_posts`.
- `naver-blog` — blog post listing (`PostList` API) in streaming mode.

Installed-binary verification 2026-12-23 (GitHub-built release, commit
`0b5bb9f`, residential IP, `ald --range 1-3 -d <tmp> <smoke_url>`): all seven
categories PASS on two consecutive runs with 3 files each — hotleak 4–5s,
rule34us 68s/19s (video downloads dominate), listal 2–3s, simplyhentai 6s/1s,
4chanarchives 3–4s, itaku 6–8s, naver-blog 3–4s. All seven previously ended in
a TIMEOUT (or Cloudflare 403) before this change and are now `working`.

That first streaming run also exposed a general bug: non-ASCII gallery slugs
(e.g. `simplyhentai`) were placed raw in the `Referer` header, which makes the
request builder fail with `builder error` on every file. Referers are now
percent-encoded at the source and the downloader falls back to a normalised URL
when a header value is not valid ASCII (`src/downloader.rs`,
`src/extractor/simplyhentai.rs`, `0b5bb9f`).

## Zero-diff audit (2026-12-23)

Goal: find every category where gallery-dl 1.32.22 downloads a public URL but
ALD does not. Method: after the streaming and TLS work landed, all 129
non-`working` manifest categories were re-smoked with the installed
GitHub-built binary (`ald --range 1-3 <smoke_url>`, 90s cap, three parallel
chunks): PASS 6, FAIL 78, EMPTY 23, TIMEOUT 19, NO_URL 3. Every non-PASS row
was then run through gallery-dl 1.32.22 with the same URL and range and the
same residential IP: gallery-dl passed on only **four** of them, so those four
were the remaining ALD gaps. Six additional categories (patreon, facebook,
warosu, myhentaigallery, slideshare, architizer) passed at both ends and were
promoted; every other failure reproduced in gallery-dl as well (Cloudflare
challenge/403, dead or empty APIs, timeouts caused by the sites themselves).

The four real gaps, all fixed and live-verified three times each with the
GitHub-built release:

| category | ALD before | gallery-dl 1.32.22 | cause | fix |
| --- | --- | --- | --- | --- |
| `pinterest` | FAIL on every file (`originals/<sig>.jpg` 404) | 3 files | no pinimg fallback chain | `788f36d`: `.jpg` falls back to `.png`/`.webp`, other extensions to `.jpg`/`.png`/`.webp`, HLS video to `V_720P` (gallery-dl `_extract_image` parity) |
| `bluesky` | 403 on hashtag search | 3 files | `public.api.bsky.app` now 403s `app.bsky.feed.searchPosts`; gallery-dl uses `api.bsky.app` | `788f36d`: public host switched to `api.bsky.app` |
| `nozomi` | TIMEOUT, 117M queued URLs | 3 files (26s) | ranged index request sent compressible `Accept-Encoding`, so the CDN ignored `Range` and returned the whole 117,394,388-byte index four times | `788f36d`: `Accept-Encoding: identity`, decode only the requested 256-byte chunk, stream post items inline |
| `weibo` | 403 `{"error":"Forbidden"}` on `ajax/statuses/show` | 1 file | status request sent without `Referer`, so weibo returned 403 instead of redirecting into the Sina visitor system | `c3319f4`: send `Referer: https://weibo.com/` and retry once with a forced visitor-cookie refresh |

Live results after the fixes (`ald --range 1-3`, residential IP, installed
release `c6028ef`/`c3319f4`): pinterest 3 files 1–3s, bluesky 3 files ~22s,
nozomi 3 files 4–9s, weibo 1 file 3–4s — all exit 0 on three consecutive runs.
One known metadata-level difference remains: for weibo statuses ALD picks the
highest-quality entry of `playback_list` while gallery-dl pins `mp4_720p`, so
the downloaded video can differ in size (678 KiB vs 424 KiB on the smoke
status); both are valid sources of the same video.

## Default `Referer` (2026-12-23)

gallery-dl sets `Extractor.referer = True`, so every extractor request carries
`Referer: <extractor root>/` unless the extractor overrides it. ALD sent a
`Referer` only on download requests, which is why the same URL could answer 200
for gallery-dl and a Cloudflare interstitial for ALD.

`Client::set_default_referer` (`src/http.rs`) now injects that default for every
extractor request and any explicit per-request `Referer` still wins. `src/app.rs`
sets it per entry from the extractor root (`6b7ef66`).

Live verification with the GitHub-built release: `fapello`
(`https://fapello.com/carrykey/530/`) went from `403` + `Just a moment…` to
1 file in 1 s, and a 27-category regression sample of `working` categories
(2ch, 4chanarchives, architizer, artstation, bluesky, booth, danbooru,
deviantart, facebook, flickr, gelbooru, hotleak, itaku, listal,
myhentaigallery, naver-blog, nozomi, patreon, pinterest, pixiv, rule34us,
simplyhentai, slideshare, tumblr, vsco, warosu, weibo) re-smoked
**27/27 PASS** with the new binary.

## Weasyl journals (2026-12-23)

gallery-dl emits a journal as a single `text:` item holding the journal body, so
a journal without `<img>` tags still produces one `.html` file. ALD only emitted
the images found in the content, i.e. nothing at all for such journals (`EMPTY`).
`parse_journal_items` now emits the body as `text:<content>` with
`extension = html`, `_filename_format = "{journalid} {title}.{extension}"` and
`_archive_format = "{journalid}"`, and the directory uses `owner_login` instead
of the display name (`9bdb71d`, `1967ac7`).

Live: `ald --range 1-3 'https://www.weasyl.com/journal/12345'` →
`weasyl/silvixen/12345 Last Call for Commissions.html` (1009 B), byte-identical
to gallery-dl 1.32.22 on the same URL.

## Final gate: all 252 categories (2026-12-23)

After the default-`Referer` and journal changes, every manifest category was
re-smoked with the installed GitHub-release binary (`1967ac7`, built by
`release.yml`, downloaded from the run artifact — no local compile) against
live sites from a residential IP. Raw rows:
`tests/live/final-smoke-2026-12-23.json`.

Run shape: 8 parallel harness workers over disjoint manifest slices, 40 s cap,
so the whole 252-category set completes in ~7 minutes instead of ~1 hour
serially. Any `working` category that did not PASS under that cap was re-run
alone at a 150 s cap, and the seven slowest were run head-to-head against
gallery-dl 1.32.22 at a 240 s cap.

Final verdicts across 252 categories: **130 PASS, 76 FAIL, 24 EMPTY,
18 TIMEOUT, 4 NO_URL** (`foolslide`, `noop`, `oauth`, `lolisafe` have no smoke
URL by design; `noop` is a no-op extractor).

Every non-PASS category is one of:

- `upstream-blocked` (110 categories): reproduces identically in gallery-dl
  1.32.22 on the same URL at the same minute — Cloudflare/bot walls, dead
  fixtures, timeouts caused by the sites themselves.
- `auth-required` (7 categories): needs cookies/token that are not present.
- Four `working` categories that failed on the residential IP only because the
  local ISP drops TCP 443 to their hosts (`dynastyscans` 178.32.75.192,
  `filester` 186.2.163.129, `imgbb` 5.231.79.2, `inkbunny` 149.202.66.170):
  `/dev/tcp` and `curl` both time out, and gallery-dl 1.32.22 fails identically.
  Re-verified from a GitHub runner the same day (smoke run `51280995496`):
  ALD extracted 8 items (`dynastyscans`), 1 (`filester`), 1 (`imgbb`) and 502
  (`inkbunny`), all `observed=working, matched=true` in under 4 s. Network-level
  block, not a dead fixture and not an ALD gap.
- `noop`: no smoke URL by design.

Slow-but-correct `working` categories confirmed at the long cap: `bellazon`
3 files/196 s (gallery-dl still paginating at 240 s with 78 files), `leakgallery`
3 files/239 s (gallery-dl hits its own 240 s cap with the same 3 files),
`fantia` 123 s, `itchio` 101 s, `rule34us` 73 s (gallery-dl 113 s — the earlier
timeout was 16-worker contention, not the site).

Net result of the gate: **no `working` category regressed**, and no case was
found where gallery-dl 1.32.22 downloads a public URL that ALD cannot.

## 2026-12-25 benchmark gap audit

The `ald 0.4.0` vs `gallery-dl 1.32.23` benchmark
([`benchmarks/results/2026-12-25/REPORT.md`](../benchmarks/results/2026-12-25/REPORT.md),
496/496 unique rows, `--range 1-3 --child-range 1-3`) flagged 8 categories where
gallery-dl succeeded and ALD did not on every repetition. Retesting all 8 live
against both tools on the same day separated real extractor bugs from upstream
changes:

| category | real ALD bug? | finding |
| --- | --- | --- |
| `hentai2read` | **yes** | Site redesigned to `/original/<id>-<slug>` (Inertia JSON `props.chapters`) and `/reader/.../<cid>/page-N` (`props.images`). ALD now parses both (`c7174e5`, `85b1873`); 3 files in 2 s and 0 s on two runs with the installed 0.4.0 binary. gallery-dl 1.32.23 also fails on the old layout. Promoted to `working`. |
| `mangafreak` | **yes** | Chapter `<table>` removed, replaced by `<a class="chapter-link" href="/Read1_...">`. ALD now falls back to those links (`c7174e5`); 9 files (3 chapters x 3 pages) in 1 s and 2 s with `--range 1-3 --child-range 1-3`, matching gallery-dl's 9 files in the benchmark. Promoted to `working`. |
| `fantia` | no | ALD downloads 3 files in 107–120 s (slow post scan), vs ~20 s for gallery-dl. The 60 s benchmark cap cut ALD off before the first free image. |
| `bunkr` | no | CDN `c5bu-b.cdn.cr` returns `403 {"error":"forbidden"}` to curl, gallery-dl and ALD alike. |
| `500px` | no | `POST https://api.500px.com/graphql` returns 302 with empty body; both tools fail (invalid JSON / JSONDecodeError). |
| `arena` | no | `api.are.na/v2/channels/...` returns 403 to gallery-dl as well. |
| `lensdump` | no | Upstream markup changed; gallery-dl reports `':' URLs are not supported/enabled` with 0 files, ALD reports `image not found`. |
| `khinsider` | no | Cloudflare challenge / flaky for both tools. |

Result: 2 real ALD regressions fixed and promoted; 6 upstream changes documented
in the manifest. Manifest now **137 `working` / 7 `auth-required` / 108
`upstream-blocked`**.

Two harness fixes came out of the same audit: `smoke_harness.py` now defaults to
`--child-range 1-3`, and `benchmarks/run.py` + `score.py` record child range and
timeout explicitly. Without a child bound, a chapter-list site like mangafreak
queues every chapter under `--range 1-3`, which is why ALD hit 177–249 files in
90 s before the fix to the harness arguments.

## Listing caps and timeout fixes (2026-12-26)

The 2026-12-25 benchmark's 16 "gallery-dl only" tasks split into 8 extractor
bugs (fixed above) and 8 cases where ALD spent the whole 60 s budget paging a
listing that gallery-dl never reads, because it walks pages only as far as the
download range needs. ALD now does the same: `range_cap(ctx)` reports the
highest requested item number and `queue_cap(ctx)` the highest requested child
number (`src/extractor/mod.rs`). Listing loops stop once they have that many
entries instead of materialising every page.

| extractor | change |
| --- | --- |
| `tenor`, `subscribestar`, `furry34`, `leakgallery`, `picazor` | stop paging the result grid at `range_cap` |
| `tapas` | series chapter list stops at `queue_cap` |
| `booth` | shop and category listings stop at `queue_cap` |
| `bbc` | programme clip listing stops at `queue_cap` |
| `bellazon` | forum thread listing pages inline and stops at `queue_cap` instead of collecting every page up front |
| `bluesky` | hashtag and search results parse only `range_cap` posts, avoiding one PLC directory lookup per post |
| `kemono` | user and post listings slice to `range_cap` before fetching revisions |
| `filester` | download URL carries the unused cache host (`cache1`/`cache6`) as a downloader fallback |

## 2026-12-26 re-measure and second wave

Re-running the 16 categories the 2026-12-25 benchmark flagged (`ald 0.5.0` vs
`gallery-dl 1.32.23`, 2 repetitions, `--range 1-3 --child-range 1-3`, 90 s cap,
same residential IP, raw rows in `benchmarks/results/2026-12-26/raw-before-fixes/`)
showed nine categories where gallery-dl still produced files and ALD did not.
Four of them (`500px`, `bunkr`, `lensdump`, `khinsider`) had been written off as
upstream-blocked, and `fantia` had been recorded as working while returning zero
items. Each failure was a real ALD gap.

| category | root cause | fix |
| --- | --- | --- |
| `500px` | Site moved from `api.500px.com/graphql` to `api-neo.500px.com/graphql` with new queries (`getUserProfile`, `pageResources`, `GetGalleryById`, `PageGalleryItems`, `getPhotoGroupById`, `getPhotosById`); the old endpoint answers 302 with an empty body. | `src/extractor/px500.rs` rewritten against the neo API, including photo-group expansion and `size_4k` renditions. The retired `/liked` and `/{user}/galleries/{slug}` routes still resolve to the extractor and return nothing, matching gallery-dl 1.32.23, which dropped them. |
| `bunkr` | `cdn.cr` file hosts now require a signed URL; unsigned requests return `403 {"error":"forbidden"}`. | `fetch_file_url` uses `dl.bunkr.cr/api/_001_v2` plus `glb-apisign.cdn.cr/sign`, and keeps the legacy encrypted response as fallback. |
| `lensdump` | Adult images render a placeholder unless `ld_nsfw_ok=1` is set, so `og:image` was missing from the page. | lensdump sets the cookie before extracting. |
| `khinsider` | Cloudflare rejects non-browser requests with `403 Just a moment...`. | `khinsider` added to the Chrome header preset list (`default_category_browser`). |
| `fantia` | Fanclub listings queued posts as children, so `--child-range 1-3` stopped at three paid posts with no preview; gallery-dl reads every post inline. | Fanclub mode now fetches posts inline and stops at `range_cap`. |
| `kemono` | ALD always downloaded originals from `n1..n4.kemono.cr`; gallery-dl defaults to the `img.kemono.cr` thumbnail proxy for images and skips other file types unless `extractor.kemono.original` is set. | `collect_post_files` mirrors that default and honours `original`. |
| `filester` | `/api/public/download` returns a `download_url` for `cache1/cache6.filester.me`, hosts that no longer serve files; the working CDN is returned by `/v2/api/download`. | v2 endpoint used, URL built as `{server}/v2/{file}?token=...&download=true`. |
| `arena` | Any `Referer` header makes the `api.are.na` v2 API answer `403 Request blocked`. | `Extractor::referer_enabled` hook (mirrors gallery-dl's `referer = False`); arena opts out. |
| `bellazon` | Reverse thread paging collected all 100+ pages before extracting, and the job continued into external links after the file range was full. | Pages are consumed lazily and post scanning stops once `range_cap` items are collected. |

Two categories needed a second round after the first re-run:

- `arena` still answered `403 Automated access blocked`; the API blocks any
  `Mozilla/...` User-Agent, not just a `Referer` header. The extractor now sends
  `gallery-dl/1.32.22`, matching gallery-dl's `USERAGENT_GALLERYDL` override.
- `khinsider` returned zero items because the site changed its track table to
  `<td class="clickable-row album-track-title">` and its download link to
  `<p class="song-format">`; both regexes were updated.

A fidelity pass over the 2026-12-25 rows (both tools exit 0, ALD downloads fewer
files) found two extractors that streamed a listing inline instead of queueing
its children:

- `simplyhentai` fetched every gallery from `/v3/mangas` during the listing
  extraction, so `--range 1-3` was spent on the first gallery and the run
  downloaded 3 files where gallery-dl queued three galleries and got 9.
- `naver-blog` did the same with `PostList` posts.

Both now return a queue, matching gallery-dl, and stop paging at `queue_cap`.

`bellazon` also exposed an exit-code bug: a forum post linking to an external
file host with no extractor (`filejoker.net`) aborted the whole run with exit 1
after six files had downloaded. Unsupported queued children now warn, count as
a failed input and continue, matching gallery-dl's `handle_queue`.

After the fixes the same 16 categories were re-run with the 0.5.0 binary built
from the final commit; rows are in `benchmarks/results/2026-12-26/raw/`. Every
category matched gallery-dl's file count in both repetitions. `khinsider` is the
one case where gallery-dl failed during the final run (`rc=8`, zero files) while
ALD downloaded its single file. `leakgallery` timed out once at 90 s after
saving its three files and ran in 33-34 s in three separate later checks.
`simplyhentai` and `naver-blog` were re-checked after the queue change and both
returned 9 files, matching gallery-dl, in two repetitions each.
