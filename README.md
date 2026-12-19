# ald

Media gallery downloader written in Rust. Early work in progress; the goal is a
from-scratch Rust implementation covering gallery-dl's feature set.

## Status

| Area | State |
|---|---|
| CLI | `-d`, `-D`, `-f`, `-c` / `--config-yaml` / `--config-json` / `--config-toml` (repeatable), `--ignore-config` (`--config-ignore`), `--config-create`/`--config-open`/`--config-status`/`--config-type`, `-i` / `-I` (`--input-file-comment`) / `--input-file-delete` / `--no-input`, `-o`, `-s`/`--no-download`, `-g`/`--get-urls`, `-G`/`--resolve-urls`, `-J`/`--resolve-json`, `--dump-json`/`--jsonl`, `-N`/`--print`/`--Print`/`--print-to-file`, `-K`/`--list-keywords`, `-E`/`--extractor-info`, `-j`/`--jobs`, `-q`, `-w`/`--warning`, `--download-archive`, `-C`, `--cookies-export`, `--cookies-from-browser`, `--proxy`, `--source-address`, `--xff`, `--timeout` (`--http-timeout`), `-4`/`-6` (`--force-ipv4`/`--force-ipv6`), `--no-check-certificate`, `-r`/`--limit-rate`, `--chunk-size`, `--filesize-min`/`--filesize-max`, `--range`/`--post-range`/`--chapter-range`/`--file-range`, `--filter`/`--post-filter`/`--chapter-filter`/`--file-filter`, `--date-before`/`--date-after`, `--blacklist`/`--whitelist`, `--tags-blacklist`/`--tags-whitelist`, `--abort`/`--terminate`, `--path-restrict` (`--restrict-filenames`/`--windows-filenames`), `--sleep`/`--sleep-extractor`/`--sleep-skip`/`--sleep-request`/`--sleep-retries`/`--sleep-429`, `--no-part`, `--force` (`--no-skip`), `--no-mtime`, `--write-pages`, `--print-traffic`, `-P`/`-O`/`--no-postprocessors`, `--write-metadata`/`--write-info-json`/`--write-tags`, `--exec`/`--exec-after`, `--rename`/`--rename-to`, `--mtime` (`--mtime-from-date`), `--ugoira-conv` / `--ugoira-conv-copy` / `--ugoira-conv-lossless`, `--zip`, `--cbz`, `-u`/`-p`/`--netrc`, `--compat`, `--write-log`/`-e`/`--write-unsupported`, `--cache-status`/`--cache-show`/`--cache-vacuum`/`--clear-cache` (`--cache-clear`), `-U`/`--update`/`--update-check`/`--update-to`, `--list-modules`, `--list-extractors` (`--extractors`) |
| Config | JSON / TOML / YAML (`~/.config/ald/config.json`, `-c FILE` / `--config-yaml FILE` repeatable, `--ignore-config`, `~/.netrc`), `extractor.<category>.*` / `extractor.base.*` (`parent-directory`, `parent-metadata`, `parent-skip`, `parent-session`, `category-transfer`, `chapter-reverse`, `page-reverse`, `archive-format`, `archive-prefix`, `archive-table`, `archive-pragma`, `follow`, `init`, `keywords-default`, `keywords-global`, `keywords-eval`, `date-format`, `metadata-*`, `actions`, per-extractor `verify`/`headers`/`referer`/`retry-codes`), `output` (`mode`, `colors`, `--no-colors`, `shorten`/`eaw`, `skip`, `progress`, `log`, `logfile`), `signals-ignore` / `signals-actions`, plus `postprocessors` |
| Template engine | `{field}`, padding/alignment (`<`/`>`/`^`/`0N`), slices (`[start:end:step]`), chained specifiers (`?`, `L`, `J`, `R`, `D`, `A`, `M`, `O`, `S`, `X`, `C`, `I`), fallback (`\|`) & globals (`_now`/`_env`/`_lit`/`_nul`), conversions (`!l/!u/!c/!t/!s/!r/!a/!C/!D/!H/!I/!J/!L/!O/!Q/!R/!S/!T/!U/!W/!g/!n/!d/!i/!f`), strftime dates, special formatters (`\fE`/`\fF`/`\fJ`/`\fT`), `path-restrict` / `path-convert` / `path-extended` sanitization |
| HTTP | `reqwest` + `rustls`, HTTP/HTTPS/SOCKS proxy (`proxy-env`), TLS 1.2 / `truststore`, default `headers`, custom `retry-codes`, `--timeout`, `--source-address`, `--xff` geo/CIDR headers, IPv4/IPv6, `--no-check-certificate`, Netscape `cookies.txt` import/export (`cookies-select`), `--cookies-from-browser`, retries + `Retry-After` |
| Cache & Archive | SQLite download archive (`--download-archive`) and SQLite KV cache (`~/.cache/ald/cache.sqlite3`, `--cache-vacuum`) |
| Downloader | async streaming, `.part` / `part-directory` `Range` resume, `_fallback` URL retries, `--limit-rate`, `--chunk-size`, `--filesize-min`/`--filesize-max`, `adjust-extensions` sniffing, `validate-html`, `consume-content`, `progress`, HTTP `Last-Modified` mtime, `text:` inline writer, `yt-dlp` (`ytdl:` with `module`/`outtmpl`/`forward-cookies`/`verify`/`progress`/`cmdline-args`/`raw-options`/`config-file`/`deprecations`/`logging`), per-item `_http_*`/`_ytdl_*` hooks, queued URL following |
| Postprocessors | `rename` (`from`/`to`/`skip`), `exec` (`commands`, `async`, `output`, `session`, `success`/`error`, `verbose`), `metadata` (`json`/`infojson`/`tags`/`custom`/`print`/`jsonl`/`modify`/`delete`, `content-format`, `extension-format`, `metadata-path`, `include`/`exclude`/`private`, `indent`/`separators`/`ascii`/`newline`/`encoding`/`open`, `base-directory`/`skip`), `mtime` (`key`/`value`), `zip` (`compression`/`files`/`keep-files`/`mode:safe`), `ugoira` (`ffmpeg-*`/`mkvmerge-*`/`image2`/`framerate`/`twopass`/`keep-files`/`libx264-prevent-odd`/`repeat-last-frame`/`skip`), `classify`, `directory`, `hash` (`chunk-size`), `compare` (`replace`/`enumerate`), `actions` (`print`/`set`/`keyword`/`wait`/`exec`/`status`/`level`/`flag`/`abort`/`terminate`/`restart`/`raise`/`exit`), plus per-op `filter` and `archive` options |
| Extractors | Full `gallery-dl` site coverage (249 extractor modules / 252 registered extractors across boorus, manga/comics, social platforms, imageboards/forums, blogs/docs, audio/video/file hosts, and galleries, plus `oauth`, `urlshortener`, `recursive`, `noop`, `directlink`, `ytdl`, and `generic` HTML fallback) |

Supported sites so far:

- `bluesky`: profiles (`/profile/<handle>`), media/posts/replies/videos, likes, info, feeds, lists, follows, avatars, banners, bookmarks (`/saved`), search, hashtags, single posts (`bsky.app`, `bsky.social`, `fxbsky.app`/`vxbsky.app`/`cbsky.app`)
- `e621`, `e926`, `e6ai`: tag searches, pools, popular, favorites, artist lookup/search, and single posts (`e621.net`, `e621.cc`, `e621.anthro.fr`)
- `danbooru` (+ `atfbooru`, `aibooru`, `booruvar`): tag searches, single posts, media assets, popular, pools, favorite groups, random, artist lookup/search
- `gelbooru` (`gelbooru.com`), `safebooru`, `rule34`, `tbib`, `hypnohub`, `xbooru`: Gelbooru 0.2.5 / 0.2 listings, pools, favorites, redirects, and single posts
- Gelbooru 0.1 sites (`the-collection`, `illusioncardsbooru`, `allgirlbooru`, `drawfriends`, `vidyart2`)
- `yandere`, `konachan`, `sakugabooru`, `lolibooru`: tag searches, single posts, pools, popular (`popular_by_day`/`week`/`month`/`recent`)
- `bcbnsfw`, `snootbooru`, `visuabusters`: searches and single posts
- `realbooru`: tag searches, single posts, favorites, and pools
- `3dbooru`: tag searches, single posts, pools, and popular pages on `behoimi.org` via `/post/index.json`
- `scatbooru`: tag searches, favorites, and single posts on `scatbooru.co.uk`
- `reddit`: home feed, subreddit/user/search listings, single submissions (`redd.it`), share redirects (`/s/`), galleries
- `tumblr`: blogs, day archives, likes, following/followers, tags, search, single posts (legacy read + v2 API)
- `mangadex`: manga chapter queues, chapters, covers, authors, lists/list feeds, updates feed, following
- XenForo forums (SimpCity, CelebForum, NudoStar, ATF forum, TitsInTops, …): threads, forums (queued), media albums/categories/items/users, members
- Image hosts: Postimg, Pixhost, Imagetwist, TurboImageHost, Imx.to, and more
- Chevereto hosts (`jpgfish`, `imglike`, `putmega`): files, albums, categories, users
- `sankaku`, `sankakucomplex`, `idolcomplex`: tag searches, single posts, pools/books (`/books/<id>` and `/books?tags=...`, sankakuapi v2, `sankaku.app`) and `news.sankakucomplex.com` articles
- `pixiv`, `pixiv-novel`: artworks (incl. multi-page & unlisted), users, bookmarks, following, followed feed (`/bookmark_new_illust.php`), dashboard, avatars, backgrounds, series, search (`/search.php` & `/tags/`), ranking, `pixiv.me`, `sketch.pixiv.net`, `pixivision.net`, and Pixiv novels (`/novel/`)
- `dynastyscans`: series → chapters, anthologies, chapters, images, search
- `comick`: manga → chapters, covers, chapters
- `bunkr`: albums (queued files), file pages
- `catbox`: albums (`/c/<id>`) and file links (`files.catbox.moe`, `litter.catbox.moe`, `de.catbox.moe`)
- `sizebooru`, `twibooru`: posts, searches, galleries
- `misskey`: user notes, info/avatars/backgrounds, following, favorites, and single notes (Misskey instances)
- `mastodon`: user statuses, bookmarks, favorites, lists, following, tags, and single statuses (Mastodon instances)
- `manganelo` family (`manganato`, `mangakakalot`, `natomanga`, `nelomanga`): manga → chapters, chapters, bookmarks
- `twitter`: single tweets, quotes, user timelines (`tweets`/`with_replies`/`media`/`likes`/`highlights`), search, hashtags, home, bookmarks, lists & list members, communities, events, followers/following, avatars, banners via GraphQL/syndication, direct `pbs.twimg.com/media/` images, plus optional legacy `twitpic` resolution (`extractor.twitter.twitpic`)
- `instagram`: single posts/reels, user feeds/posts/reels/tagged/highlights (REST tray + GraphQL `edge_highlight_reels` fallback)/saved/collections, guides, stories & stories tray, tags, followers/following, info, avatars via REST/GraphQL/embed
- `tiktok`: single video/photo posts, `vm.tiktok.com`/`vt.tiktok.com` shortlinks, and paginated user posts, avatars, reposts, stories, likes, saved, and following feeds
- `mangafire`: manga pages queue chapters; chapters via the ajax/read API (VRF token)
- `mangafox` (FanFox): manga pages queue chapters (`fanfox.net`, `m.fanfox.net`, `mangafox.me`); multi-page chapter reader images
- `mangahere`: manga pages queue chapters; mobile chapter reader images
- `mangapark`: manga pages queue chapters; chapters via GraphQL (`/apo/`)
- `weebcentral`: series full-chapter list and long-strip chapter images
- `webtoons`: comic episode pagination, creator artist feeds (`/p/community/.../u/...`), and episode image lists
- `lolisafe`: explicit `lolisafe:` Lolisafe/chibisafe albums (`/a/<id>`) via `/api/album/get`
- `patreon`: API v2 paginated creator/collection/home posts + single-post bootstrap (with OpenGraph fallback)
- `fansly`: posts, creator timelines/media, home feeds, lists via `apiv3.fansly.com` (`extractor.fansly.token`)
- `kemono` / `coomer`: posts (incl. revisions / `order-revisions`), creator archives, favorites, artists directory, search, Discord channels/servers via `/api/v1`
- `fanbox`: Pixiv Fanbox posts, creators, tags, home/supporting feeds, and `pixiv.net/fanbox/creator` redirects
- `artstation`: artworks (`4k`), artwork listings (`/artwork?sorting=...`), user portfolios/albums/likes/collections/following, challenges, search, `artstn.co` links
- `wallhaven`: wallpapers, searches, user uploads, favorites/collections (`extractor.wallhaven.api-key`)
- `imgur`: images, albums, galleries (incl. animated `.mp4`), subreddits, tags, user submissions/favorites/folders, `/user/me`, search
- `redgifs`: single GIFs/videos (incl. legacy `gfycat.com` links), galleries, user profiles, collections, niches, search
- `pixeldrain`: single files, albums/lists (incl. ZIP option), filesystem folders
- `4chan`: board thread queues and thread media via `a.4cdn.org`
- `erome`: albums, user profiles, search
- `skeb`: works, creator portfolios, sent requests, Algolia search, following lists
- `zerochan`: single entries and paginated tag searches (`?json=1`)
- `gofile`: folders (auto guest token + `X-Website-Token`, optional password and recursion)
- `fantia`: posts, fanclubs, supporting plans via `/api/v1/posts`
- `subscribestar`: `.com` and `.adult` posts and infinite-scroll user timelines
- `newgrounds`: art, audio, portal movies, user tabs/favorites, followed users (`/favorites/following`), search
- `pinterest`: pins, related pins/boards (`#related`), carousels, story pins, videos, boards, board sections, search, `pin.it` short links
- `civitai`: images, posts, models (incl. modelVersionId), collections, user collections, reactions, generated images (`/generate`), Meilisearch search, tags, user galleries via tRPC (`original=true`)
- `unsplash`: photos, user uploads/likes, collections, search via `/napi/`
- `pexels`: photos (`__NEXT_DATA__`), collections, user media, search via `/en-us/api/v3`
- `inkbunny`: submissions, user galleries/scraps, pools, favorites, unread/following watches, search with guest/account `api_login.php` session
- `tapas`: comic episodes, series pagination, creator series lists
- `furaffinity`: submissions, galleries, folders, scraps, favorites, watchlist/following, search (`furaffinity.net`, `fx*` mirrors)
- `toyhouse`: user `/art` galleries, `~images` pages, CDN links, auto warning acceptance
- `wikimedia`: Wikipedia, Wikimedia Commons, Fandom, Wiki.gg, Bulbapedia, MarioWiki files, categories, and articles
- `boosty`: posts, user blogs, media albums, subscription feeds, dialogs via `api.boosty.to`
- `cyberdrop`: albums (`/a/<id>`) and file links (`/f/<id>`) via `api.cyberdrop.cr`
- `rule34vault`: posts, playlists, and tag searches via `/api/v2`
- `flickr`: photos (`flic.kr` + `staticflickr`), albums, galleries, groups, photostreams, favorites, search with auto public `site_key`
- `behance`: galleries (`beconfig-store_state` images/videos/collections/embeds), user portfolios, and moodboard collections via `/v3/graphql`
- `500px`: single photos (`v1/photos`), user profiles, galleries, and liked photos via GraphQL + 4096px `v1/photos` upgrade
- `vsco`: user galleries, collections, single images/videos (`.m3u8` via `ytdl`), avatars, and spaces (`__PRELOADED_STATE__` + APIs)
- `pillowfort`: posts and user blogs (`/json/`, incl. `/tagged/<tag>`) with inline image extraction and configurable reblog filtering
- `weasyl`: submissions, journals, user galleries, folders, and favorites with optional `X-Weasyl-API-Key`
- `iwara`: images, videos (with SHA-1 `X-Version` source resolution), playlists, profiles, following/followers, favorites, search, and tags on `iwara.tv` / `iwara.ai`
- `rule34xyz`: posts, playlists, and tag searches on `rule34.xyz` / `rule34.world` via `/api/v2`
- `imhentai`: galleries, tag/artist/parody/category/character listings, and search across `imhentai.xxx`, `hentaiera.com`, `hentairox.com`, `hentaifox.com`, `hentaienvy.com`, `hentaizap.com`
- `mangareader`: `mangareader.to` manga series and chapters/volumes via AJAX image lists (`lang` filter)
- `imagechest`: `imgchest.com` galleries (`data-page` JSON + optional Bearer API) and user profiles
- `imagefap`: photos, galleries (`partial=true` AJAX pagination), folders/organizers, and user profiles
- `paheal`: Shimmie2 posts and tag listings on `rule34.paheal.net` / `rule63.paheal.net` / `cosplay.paheal.net`
- `rule34us`: `rule34.us` posts and cursor-paginated tag searches (`id:<...`)
- `hentai2read`: manga series and chapters on `hentai2read.com` (`hentaicdn.com`)
- `hentaihere`: manga series and chapters (`/m/S<id>`) on `hentaihere.com` (`rff_imageList`)
- `komikcast`: chapters and manga across `komikcast*.*` mirrors
- `mangatown`: multi-page manga chapters and series lists on `mangatown.com`
- `tmohentai`: doujin galleries (`/contents/` and `/reader/`) on `tmohentai.com`
- `imagebam`: galleries and single images (incl. thumb CDN URLs) on `imagebam.com` with NSFW/SFW cookie bypass
- `sxypix`: galleries (`/w/<id>`) via `/php/gall.php` token POST on `sxypix.com`
- `imageshack`: single images, albums, and user libraries via `/rest_api/v2` on `imageshack.com`
- `imagepond`: images, videos, albums, and user profiles on `imagepond.net`
- `senmanga`: chapters with `viewer=1` all-pages cookie on `raw.senmanga.com`
- `mangaread`: manga series and chapter images on `mangaread.org`
- `mangafreak`: series tables and chapters across `ww*.mangafreak.me`
- `hentaicosplays`: story/image galleries across `hentai-cosplay-xxx.com`, `hentai-img-xxx.com`, `hentaiimg.com`, `pornimage.xyz`, and `porn-image.com`
- `myhentaigallery`: original gallery images (`/original/`) and category/artist/group/parody tag listings on `myhentaigallery.com`
- `pixnet`: photos (`api.pixnet.cc/oembed`), sets, folders, and user album lists on `*.pixnet.net`
- `smugmug`: images, albums, folders, and user galleries via SmugMug API v2 (`_expand` + `smugmug:album:` queues)
- `aryion`: galleries, favorites (recursive folders), watched submissions, tag/search pages, and single posts on `aryion.com` via HEAD `data.php` metadata (optional `extractor.aryion.username`/`password` phpBB login, `recursive` folder descent)
- `simplyhentai`: series/manga/tag/language listings (queued galleries) and gallery pages via `api-v3.simply-hentai.com`
- `thehentaiworld`: tag listings and single image/video posts (incl. multi-page doujin galleries) on `thehentaiworld.com`
- `mangataro`: manga chapter queues via signed `/auth/manga-chapters` (MD5 token) and chapters via `/auth/chapter-content` on `mangataro.org`
- `8muses`: albums and nested subalbums via ROT47 ractive JSON decoding on `comics.8muses.com`
- `imgbox`: galleries (`/g/<key>`) and single images (incl. `images*.imgbox.com` thumbs) on `imgbox.com`
- `imgbb`: single images (`ibb.co`), albums, and `*.imgbb.com` profiles with `/json` AJAX pagination
- `luscious`: albums and album searches via `members.luscious.net/graphql/nobatch` (`gif` toggle)
- `nozomi`: posts, index/tag `.nozomi` big-endian streams, and tag intersection/exclusion search on `nozomi.la`
- `booth`: items (`data-origin` + `.json` fallback with `adult=t`), shops, and browse listings on `*.booth.pm`
- `itaku`: images, videos, posts, galleries, stars, bookmarks, following/followers, and tag searches via `/api` on `itaku.ee`
- `imgpile`: posts (`/p/<slug>`) and user libraries (`/api/v1/posts`) on `imgpile.com`
- `foriio`: works (images via `foriio.imgix.net`, videos/audio via `ytdl`, web articles) and creator portfolios on `foriio.com` / `fori.io`
- `poipiku`: posts (authenticated `ShowIllustDetailF` and unauthenticated `ShowAppendFileF` AJAX) and user listings on `poipiku.com`
- `scrolller`: subreddits, reddit-user feeds, followed subreddits, and posts via Scrolller GraphQL API
- `weebdex`: chapters (`data-saver` toggle) and manga chapter lists (`tlang` filter) via `api.weebdex.org`
- `tcbscans`: chapters and manga series across `tcbscans.*`, `tcb-backup.bihar-mirchi.*`, and `onepiecechapters.*`
- `khinsider`: game soundtrack albums (`format` filter e.g. `mp3`/`flac`/`all` + optional covers) on `downloads.khinsider.com`
- `seiga`: illustrations and user galleries on `seiga.nicovideo.jp` / `sp.seiga.nicovideo.jp` / `lohas.nicoseiga.jp` (cookie or account login)
- `xfolio`: creator portfolios, series, works, and purchased ZIP archives on `xfolio.jp`
- `furry34`: posts, playlists, and tag/type searches on `furry34.com`
- `lexica`: AI image prompt searches on `lexica.art`
- `itchio`: game files and assets via CSRF token download endpoints on `*.itch.io`
- `steamgriddb`: single grids/heroes/logos/icons and filtered game/collection searches on `steamgriddb.com`
- `rawkuma`: manga chapters and HTMX chapter lists on `rawkuma.net` / `rawkuma.com`
- `kaliscan`: manga chapters (`chapImages`) and chapter lists on `kaliscan.me`
- `hiperdex`: manga chapters, AJAX chapter lists, and artist pages across `hiperdex`/`hipertoon` domains
- `bilibili`: `opus` / `t.bilibili.com` articles (with livephoto toggle), user feeds (`space.bilibili.com`), and favorites (`SESSDATA`)
- `cien`: `ci-en.net` / `ci-en.dlsite.com` article images/videos/downloads/galleries, creator listings, recent feeds, and subscriptions
- `joyreactor`: posts, tag searches, users, and search pages on `joyreactor.com` / `joyreactor.cc` / `pornreactor.cc` / `thatpervert.com` (`videos`/`format`/`embeds` options)
- `kabeuchi`: user uploads and `get_posts.php` pagination on `kabe-uchiroom.com`
- `arcalive`: posts (original images + video/GIF upgrades), board listings, and user posts on `arca.live`
- `foolfuuka`: threads, boards, searches, and galleries across FoolFuuka archives (`4plebs`, `archived.moe`, `archiveofsins`, `b4k`, `desuarchive`, `fireden`, `palanq`, `rbt`, `thebarchive`)
- `8chan`: threads and paginated boards on `8chan.moe` / `8chan.se` / `8chan.cc`
- `35photo`: single photos/series, user galleries, genres, and tag listings on `35photo.pro`
- `hatenablog`: blog entries, archive pages, and search results across `hatenablog.com`/`jp`, `hatenadiary.com`, `hateblo.jp`, and `hatenablog:` URLs
- `philomena`: images, searches/tags, and galleries across `derpibooru.org`, `ponybooru.org`, and `furbooru.org` (API key, filter, `svg` toggle)
- `shimmie2`: tag listings and single posts across `booru.cavemanon.xyz`, `rule34hentai.net`, `vidya.pics`, `noz.rip/booru`, `co.llection.pics`, and `soybooru.com`
- `readcomiconline`: comic issues (`baeu` image deobfuscation, `quality` setting), comic series, and artist/genre/publisher/writer listings on `readcomiconline.li` / `readcomiconline.to`
- `vichan`: threads (`extra_files` + `8kun` CDN) and board thread queues on `8kun.top`, `smuglo.li`/`smugloli.net`, and `boards.guro.cx`
- `warosu`: archived 4chan threads and attachments on `warosu.org`
- `wikiart`: artist galleries, single paintings, artwork categories, and artist directories via JSON API on `wikiart.org`
- `wallpapercave`: direct downloads, `tdownload`, and `<picture class="wallpaper">` images on `wallpapercave.com`
- `telegraph`: `<figure>`/`<img>` galleries and captions on `telegra.ph`
- `tenor`: single GIF views (`store-cache`), searches, and user/official feeds (`tenor.googleapis.com`, configurable `format`)
- `picarto`: artist gallery posts and variations via `ptvintern.picarto.tv`
- `piczel`: single images, folders, and user galleries via `piczel.tv/api`
- `lensdump`: single images, albums (`data-object`), and user album lists on `lensdump.com` / `*.l3n.co`
- `issuu`: magazine/document page extraction (`image.isu.pub`) and publisher queues on `issuu.com`
- `vk`: user photos, albums, tagged photos, and wall posts (`al_photos.php` + `/imp[fg]/` full-res rewrite)
- `weibo`: status posts, feeds, home/video/album/article tabs with Sina Visitor System cookie bootstrap
- `plurk`: single posts and paginated timelines (queued external media + optional comment replies) on `plurk.com`
- `lofter`: single posts and paginated blog home feeds (article, photo, video, answer types) on `lofter.com`
- `ao3`: works (`pdf`/`epub`/`mobi`/`azw3`/`html` formats), series, tags, searches, bookmarks, subscriptions, and login support on `archiveofourown.org`
- `arena`: channels (attachments and original/display/large images) via `api.are.na/v2`
- `blogger`: `*.blogspot.com` blogs, posts, labels, and search via Blogger API v3 (`s0` original images + `VIDEO_CONFIG` streams)
- `livedoor`: blog feeds and archive posts on `blog.livedoor.jp` (`livedoor.blogimg.jp` full-res upgrade)
- `naver-blog`: blog post queues and posts (`data-lazy-src` images + `rmcnmv` videos) on `blog.naver.com`
- `naver-webtoon`: comic episode queues (`/api/article/list`) and episode pages on `comic.naver.com`
- `nijie` / `horne`: user profiles, illustrations, doujin, favorites, nuita, feeds, followed users, and works (`view_popup.php`) with login support
- `nitter`: single tweets, user timelines, replies, media, search, and quoted tweets across `nitter.net`, `nitter.space`, `nitter.tiekoetter.com`, `xcancel.com`, and `lightbrd.com`
- `slideshare`: presentation slide extraction (`__NEXT_DATA__`) on `slideshare.net`
- `speakerdeck`: presentation slides via `/oembed.json` and `/player/` on `speakerdeck.com`
- `2ch` (`chan2ch`), `2chan` (`chan2`), `2chen` (`chen2`), `4archive`, `4chanarchives`, `jschan`, `lynxchan`, `audiochan`, `bellazon`, `postmill`: imageboard threads/boards/catalogs and community forums
- `architizer`, `bbc`, `comedywildlifephoto`, `desktopography`, `discord`, `koofr`, `lightroom`, `listal`, `myportfolio`, `naver-chzzk`, `photovogue`, `shopify`, `slickpic`, `tungsten`, `vanillarock`, `whyp`: art/design/photo portfolios, cloud shares, storefronts, audio, and Discord REST v10 channels/threads/DMs/search
- `cyberfile`, `filester`, `mixdrop`, `uploadir`: file hosting folders, shared files, and token/POST downloads
- `allporncomic`, `comicvine`, `dandadan`, `dankefuerslesen`, `foolslide`, `keenspot`, `madokami`, `pholder`, `soundgasm`, `webmshare`: comics/manga readers (incl. HTTP Basic Auth), webcomics, audio, and video shares
- `adultempire`, `agnph`, `ahottie`, `cfake`, `eporner`, `everia`, `fapachi`, `fapello`, `fikfap`, `fitnakedgirls`, `fuskator`, `girlsreleased`, `girlswithmuscle`, `hotleak`, `imgth`, `leakgallery`, `mangoxo`, `motherless`, `nekohouse`, `nsfwalbum`, `okporn`, `picazor`, `pictoa`, `poringa`, `pornhub`, `pornpics`, `pornstarstube`, `s3ndpics`, `sexcom`, `thefap`, `tumblrgallery`, `urlgalleries`, `vipergirls`, `wikifeet`, `xasiat`, `xhamster`, `xvideos`, `yiffverse`, `yourlesbians`: remaining gallery, booru, forum, and tube extractors
- `nudostar`: model photo sequences and image pages on `nudostar.tv`
- `turbo`: albums and media files on `turbo.cr`, `turbovid.cr`, and `saint*` hosts
- `facebook`: photos, paginated sets/posts, HD videos/audio, reels, stories & highlights via Comet GraphQL tray (`/stories/<bucket>/<card>/`, `/<user>/stories`, `/<user>/highlights`; bucket resolved from profile `story_bucket` or tray query, media via `StoriesSuspenseContentPane` query), user photos, albums, avatars, and profile info
- Pixiv ugoira: animated works download as ZIP with frame metadata; convert with the `ugoira` postprocessor (`ffmpeg`)
- `deviantart`: galleries/folders via RSS or DeviantArt OAuth2 (`mature_content=true`), favorites/collections, scraps, journals, statuses, tags, search/gallery-search, watched deviations/posts, avatars, backgrounds/banners, following (`watching`), `sta.sh` & `fav.me` links, `/view/<id>` and single deviations via OpenGraph
- `oauth`: interactive OAuth setup (`oauth:pixiv`, `oauth:reddit`, `oauth:deviantart`, `oauth:flickr`, `oauth:tumblr`, `oauth:smugmug`, `oauth:mastodon:<instance>`); caches tokens under `~/.cache/ald/tokens.json` (`extractor.<site>.refresh-token` / `access-token` / `access-token-secret` also accept explicit values or `"cache"`)
- `urlshortener`: shortlink expansion (`bit.ly`, `t.co`) into the URL queue
- `recursive`: link extraction crawler for `recursive:<url>` / `r:<url>` and local `r:file:///path` lists
- `noop`: no-op handler (`noop` / `nop`) for config, cookie, or dry-run validation
- `ytdl`: YouTube/Vimeo/Twitch/Dailymotion videos downloaded through `yt-dlp`
- `directlink`: direct image/video/archive links
- `generic`: simple HTML gallery pages (OpenGraph/Twitter image fallback)

## Usage

```sh
# Simulate (print destinations)
ald -s https://bsky.app/profile/bsky.app

# Download to ./out
ald -d out https://e621.net/posts?tags=wolf

# Custom directory/filename formats
ald -D '{category}/{id}' -f '{id}_{num}.{extension}' 'https://safebooru.org/index.php?page=post&s=list&tags=hololive'

# Interactive OAuth token setup (caches token in ~/.cache/ald/tokens.json)
ald oauth:pixiv
ald oauth:reddit
ald oauth:mastodon:mastodon.social

# Expand shortlinks or crawl links recursively
ald -s https://bit.ly/3abcXYZ
ald -s recursive:https://example.com/links.html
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

## Browser cookies

Use `--cookies-from-browser` to load cookies straight from an installed
browser profile instead of exporting a `cookies.txt` file by hand:

```sh
ald --cookies-from-browser https://www.instagram.com/<user>/
ald --cookies-from-browser chrome https://x.com/<user>
ald --cookies-from-browser firefox:<profile-dir> <url>
```

Universal support: Chrome, Chromium, Brave, Edge, Vivaldi, Opera, Helium and
Arc (AES-128-GCM `v10` decryption; key derived from the OS keyring password
via `secret-tool` when available, otherwise Chrome's `peanuts` fallback),
Firefox-family browsers (Firefox, Zen, LibreWolf, Waterfox, Floorp, Mullvad
Browser, Tor Browser) via a locked-database-safe copy of `cookies.sqlite`,
and Safari on macOS (`Cookies.binarycookies`). Native, Flatpak, and Snap
installs are all detected on Linux; macOS and Windows profile locations are
covered too. All profiles of the chosen browser are merged, and omitting the
value (`--cookies-from-browser`) auto-detects and merges cookies from *every*
installed browser. These cookies load into the shared cookie jar, so they
apply to all extractors/sites — not just social platforms. A profile can be
selected with `browser:<profile-dir>`, `browser:<profile-name>`
(e.g. `chrome:Profile 2`, `firefox:default-release`).

## Development

- All builds and tests run in GitHub Actions (`.github/workflows/ci.yml`).
- `cargo test --all-targets` runs unit tests for config, templates, archive, and
  extractor parsers.

## License

GPL-2.0
