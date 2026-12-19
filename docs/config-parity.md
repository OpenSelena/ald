# Configuration parity inventory

This table accounts for every documented gallery-dl 1.32.22 extractor option in
`tests/fixtures/gallerydl-1.32.22-parity.json`. `handled` options are wired to
observable ALD behavior or covered by the shared framework; `excluded` options are
explicit, documented exclusions rather than silently ignored settings.

| Module | Option | Status | Policy / test |
| --- | --- | --- | --- |
| ao3 | formats | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| arcalive | emoticons | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| arcalive | gifs | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| artstation | external | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| artstation | max-posts | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| artstation | mviews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| artstation | previews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| artstation | pro-first | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| artstation | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| aryion | recursive | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bbc | width | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| behance | modules | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| bellazon | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bellazon | quoted | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bilibili | livephoto | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| blogger | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| blogger | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bluesky | api-server | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bluesky | depth | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bluesky | endpoint | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| bluesky | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bluesky | quoted | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bluesky | reposts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bluesky | videos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| booru | notes | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| booru | tags | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| booru | url | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| boosty | allowed | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| boosty | bought | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| boosty | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| boosty | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| booth | strategy | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bunkr | endpoint | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| bunkr | tlds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| chevereto | password | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| cien | files | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| civitai | api | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| civitai | api-key | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| civitai | files | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| civitai | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| civitai | nsfw | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| civitai | period | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| civitai | quality | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| civitai | quality-videos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| civitai | sort | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| civitai | token | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| comick | chapter-reverse | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| comick | lang | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| cyberfile | recursive | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| danbooru | external | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| danbooru | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| danbooru | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| danbooru | threshold | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| danbooru | ugoira | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| dankefuerslesen | zip | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | auto-unwatch | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | auto-watch | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | client-id | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| deviantart | client-secret | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| deviantart | comments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | comments-avatars | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | extra | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | flat | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | folders | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | formats | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | group | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | intermediary | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | journals | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| deviantart | jwt | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | mature | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | original | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | pagination | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | previews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | public | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | quality | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| deviantart | refresh-token | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| deviantart | subfolders | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| deviantart | wait-min | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| discord | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| discord | threads | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| discord | token | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| dynastyscans | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| e621 | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| erome | reposts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| facebook | author-followups | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| facebook | fallback-retries | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| facebook | loop | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| facebook | videos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| fanbox | comments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fanbox | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fanbox | fee-max | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fanbox | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fanbox | offset | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fansly | formats | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fansly | previews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| fansly | token | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | contexts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | exif | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | info | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | profile | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | size-max | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| flickr | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foolslide | chapter-reverse | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foolslide | page-reverse | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foriio | audio | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foriio | external | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foriio | posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foriio | previews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| foriio | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| furaffinity | descriptions | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| furaffinity | external | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| furaffinity | layout | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| gelbooru | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| gelbooru_v02 | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| gelbooru_v02 | user-id | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| generic | enabled | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| gofile | api-token | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| gofile | password | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| gofile | recursive | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| imagechest | access-token | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| imgur | client-id | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| imgur | mp4 | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| inkbunny | orderby | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | api | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | audio | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | cursor | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | max-posts | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | order-files | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | order-posts | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | previews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | split | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | static-videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | user-cache | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | user-strategy | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | videos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| instagram | warn-images | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| instagram | warn-videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| itaku | order | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| itaku | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| iwara | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| joyreactor | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| joyreactor | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| joyreactor | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| joyreactor | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | announcements | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | archives | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | archives-format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | comments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | dms | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | duplicates | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | endpoint | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | favorites | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | files | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | max-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | order-revisions | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| kemono | revisions | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| khinsider | covers | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| khinsider | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| koofr | password | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| koofr | recursive | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| lolisafe | domain | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| luscious | gif | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| madokami | chapter-reverse | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| mangadex | api-parameters | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | api-server | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | chapter-reverse | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | client-id | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | client-secret | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | covers | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | data-saver | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | lang | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | page-reverse | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangadex | ratings | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangafire | lang | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| mangapark | chapter-reverse | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangapark | source | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mangareader | lang | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| mastodon | access-token | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| mastodon | cards | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| mastodon | reblogs | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| mastodon | replies | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| mastodon | text-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| misskey | access-token | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| misskey | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| misskey | renotes | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| misskey | replies | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| misskey | text-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| moebooru | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| naverblog | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| naverchzzk | offset | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| newgrounds | flash | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| newgrounds | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| nitter | quoted | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| nitter | retweets | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| nitter | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| oauth | api-key | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | api-secret | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | browser | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | cache | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | client-id | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | client-secret | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | host | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | port | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| oauth | username | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| paheal | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| patreon | cursor | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| patreon | files | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| patreon | format-images | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| patreon | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| philomena | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| philomena | filter | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| philomena | svg | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pillowfort | external | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pillowfort | inline | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pillowfort | reblogs | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pinterest | domain | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pinterest | sections | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pinterest | stories | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pinterest | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixeldrain | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixeldrain | recursive | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixeldrain | zip | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | captions | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | client-id | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| pixiv | client-secret | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| pixiv | comments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | covers | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | cursor | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | full-series | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | include | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | max-posts | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| pixiv | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | metadata-bookmark | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | refresh-token | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| pixiv | related | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | sanity | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | tags | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| pixiv | ugoira | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| plurk | comments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| poipiku | password | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| postmill | save-link-post-body | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reactor | gif | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| readcomiconline | captcha | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| readcomiconline | quality | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | api | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | client-id | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| reddit | comments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | limit | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| reddit | morecomments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | only | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | parent-directory | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| reddit | previews | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | recursion | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | refresh-token | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| reddit | selftext | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| reddit | user-agent | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| reddit | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| redgifs | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| rule34xyz | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| sankaku | refresh | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| sankaku | tags | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| sankakucomplex | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| sankakucomplex | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| sexcom | gifs | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| sizebooru | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| skeb | article | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| skeb | filters | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| skeb | sent-requests | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| skeb | thumbnails | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| smugmug | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| steamgriddb | animated | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | download-fake-png | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | epilepsy | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | humor | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | nsfw | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | sort | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | static | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| steamgriddb | untagged | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| szurubooru | token | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| szurubooru | username | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tenor | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tiktok | audio | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | covers | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | module | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tiktok | order-posts | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | photos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | subtitles | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | tiktok-range | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | videos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tiktok | ytdl | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tumblr | avatar | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | external | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | fallback-delay | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | fallback-retries | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | inline | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | offset | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tumblr | original | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | pagination | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | posts | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| tumblr | ratelimit | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| tumblr | reblogs | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twibooru | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twibooru | filter | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twibooru | svg | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | ads | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | articles | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | cards | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | cards-blacklist | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | conversations | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | csrf | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | cursor | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | expand | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | limit | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | locked | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | logout | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | metadata-user | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | pinned | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | previews | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | quoted | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | ratelimit | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | replies | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | retries-api | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | retweets | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | search-limit | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | search-pagination | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | search-results | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | search-stop | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | size | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | strategy | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | text-tweets | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | transform | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | tweet-endpoint | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | twitpic | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | unavailable | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | unique | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| twitter | users | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| twitter | videos | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| unsplash | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| vipergirls | domain | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| vipergirls | like | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| vipergirls | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| vk | offset | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| vsco | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| wallhaven | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| wallhaven | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weasyl | api-key | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weasyl | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| webtoons | banners | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| webtoons | bgm | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| webtoons | quality | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| webtoons | thumbnails | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weebdex | data-saver | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weebdex | lang | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | gifs | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | livephoto | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | movies | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | retweets | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | subalbums | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | text | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| weibo | videos | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| wikimedia | format | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| wikimedia | image-revisions | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| wikimedia | limit | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| wikimedia | subcategories | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| xenforo | attachments | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| xenforo | embeds | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| xenforo | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| xenforo | order-posts | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| xenforo | quoted | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| xfolio | fullsize | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| ytdl | enabled | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| ytdl | module | handled | Wired in extractor configuration handling and covered by parity/regression tests. |
| zerochan | extensions | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| zerochan | metadata | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| zerochan | pagination | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
| zerochan | redirects | excluded | Explicit exclusion: optional gallery-dl behavior not implemented by ALD simplified extractor; not read silently. |
