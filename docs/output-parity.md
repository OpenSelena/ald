# Output and metadata parity inventory

This inventory covers the pinned gallery-dl 1.32.22 extractor module set and all
registered extractor categories, including special extractors. `adopted` entries
are validated by `tests/output_parity.rs`; `excluded` entries are explicit,
reviewed exclusions recorded for final parity acceptance.

| Module | Batch | Status | Directory format | Filename format | Archive format | Golden / metadata coverage |
| --- | --- | --- | --- | --- | --- | --- |
| 2ch | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 2chan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 2chen | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 35photo | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 3dbooru | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 4archive | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 4chan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 4chanarchives | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 500px | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 8chan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| 8muses | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| adultempire | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| agnph | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| ahottie | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| allporncomic | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| ao3 | B | adopted | {category}/{author} | {id} {title}.{extension} | {id}.{extension} | golden tests in tests/output_parity.rs |
| arcalive | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| architizer | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| arena | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| artstation | core | adopted | {category}/{userinfo[username]} | {category}_{id}_{asset[id]}_{title}.{extension} | {asset[id]} | golden tests in tests/output_parity.rs |
| aryion | C2 | adopted | {category}/{user!l}/{path:I} | {id} {title}.{extension} | {id} | golden tests in tests/output_parity.rs |
| audiochan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| bbc | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| behance | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| bellazon | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| bilibili | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| blogger | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| bluesky | core | adopted | {category}/{author[handle]} | {createdAt[:19]}_{post_id}_{num}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| booru | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| boosty | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| booth | B | adopted | {category}/{shop[name]}/{id} {name} | {num:>02} {filename}.{extension} | {id}_{filename} | golden tests in tests/output_parity.rs |
| bunkr | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| catbox | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| cfake | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| chevereto | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| cien | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| civitai | core | adopted | {category}/{user[username]}/images | {file[id]}.{extension} | {file[uuid]} | golden tests in tests/output_parity.rs |
| comedywildlifephoto | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| comick | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {chapter_hid}_{page} | golden tests in tests/output_parity.rs |
| comicvine | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| cyberdrop | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| cyberfile | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| danbooru | core | adopted | {category}/{search_tags} | {category}_{id}_{filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| dandadan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| dankefuerslesen | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| desktopography | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| deviantart | core | adopted | {category}/{username} | {category}_{index}_{title}.{extension} | g_{_username}_{index}.{extension} | golden tests in tests/output_parity.rs |
| directlink | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| discord | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| dynastyscans | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| e621 | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| eporner | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| erome | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| everia | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| facebook | core | adopted | {category}/{username}/{title}{set_id:? (/)/} | {id}.{extension} | {id}.{extension} | golden tests in tests/output_parity.rs |
| fanbox | core | adopted | {category}/{creatorId} | {id}_{num}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| fansly | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fantia | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fapachi | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fapello | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fikfap | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| filester | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fitnakedgirls | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| flickr | core | adopted | {category}/{user[username]} | {category}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| foolfuuka | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| foolslide | B | adopted | {category}/{manga}/{chapter_string} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {id} | golden tests in tests/output_parity.rs |
| foriio | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| furaffinity | C2 | adopted | {category}/{user!l} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| furry34 | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fuskator | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| gelbooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| gelbooru_v01 | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| gelbooru_v02 | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| generic | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| girlsreleased | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| girlswithmuscle | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| gofile | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| hatenablog | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| hentai2read | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| hentaicosplays | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| hentaihere | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| hiperdex | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| hotleak | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imagebam | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imagechest | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imagefap | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imagehost | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imagepond | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imageshack | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imgbb | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imgbox | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imgpile | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imgth | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imgur | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imhentai | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| inkbunny | C2 | adopted | {category}/{username!l} | {submission_id} {file_id} {title}.{extension} | {file_id} | golden tests in tests/output_parity.rs |
| instagram | core | adopted | {category}/{username} | {sidecar_media_id:?/_/}{media_id}.{extension} | {media_id} | golden tests in tests/output_parity.rs |
| issuu | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| itaku | B | adopted | {category}/{owner_username} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| itchio | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| iwara | C2 | adopted | {category}/{user[name]} | {date} {id} {title[:200]} {filename}.{extension} | {type} {user[name]} {id} {file_id} | golden tests in tests/output_parity.rs |
| joyreactor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| jschan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| kabeuchi | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| kaliscan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| keenspot | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| kemono | core | adopted | {category}/{service}/{user} | {id}_{title[:180]}_{num:>02}_{filename[:180]}.{extension} | {service}_{user}_{id}_{num} | golden tests in tests/output_parity.rs |
| khinsider | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| komikcast | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| koofr | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| leakgallery | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lensdump | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lexica | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lightroom | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| listal | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| livedoor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lofter | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lolisafe | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| luscious | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lynxchan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| madokami | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| mangadex | core | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor}_{page:>03}.{extension} | {chapter_id}_{page} | golden tests in tests/output_parity.rs |
| mangafire | B | adopted | {category}/{manga}/{volume:?v/ />02}{chapter:?c//>03}{chapter_minor:?//}{title:?: //} | {manga}{volume:?_v//>02}{chapter:?_c//>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga_id}_{chapter_id}_{page} | golden tests in tests/output_parity.rs |
| mangafox | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| mangafreak | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangahere | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| manganelo | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangapark | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangaread | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangareader | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| mangataro | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangatown | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangoxo | C3 | adopted | {category}/{channel[name]}/{album[name]} | {album[id]}_{num:>03}.{extension} | {album_id}_{num} | golden tests in tests/output_parity.rs |
| mastodon | core | adopted | mastodon/{instance}/{account[username]} | {category}_{id}_{media[id]}.{extension} | {media[id]} | golden tests in tests/output_parity.rs |
| misskey | core | adopted | misskey/{instance}/{user[username]} | {category}_{id}_{file[id]}.{extension} | {id}_{file[id]} | golden tests in tests/output_parity.rs |
| mixdrop | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| moebooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| motherless | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| myhentaigallery | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| myportfolio | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naver-blog | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naver-chzzk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naver-webtoon | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naverblog | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naverchzzk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nekohouse | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| newgrounds | C2 | adopted | {category}/{artist[:10]:J, } | {category}_{_index}_{title}.{extension} | {_type}{_index} | golden tests in tests/output_parity.rs |
| nijie | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nitter | A | adopted | nitter/{user[name]} | {tweet_id}_{num}.{extension} | {tweet_id}_{num} | golden tests in tests/output_parity.rs |
| noop | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| nozomi | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nsfwalbum | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nudostar | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| oauth | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| okporn | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| paheal | A | adopted | {category}/{search_tags} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| patreon | core | adopted | {category}/{creator[full_name]} | {id}_{title}_{num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| pexels | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| philomena | A | adopted | {category}/{search_tags} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| pholder | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| photovogue | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| picarto | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| picazor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pictoa | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| piczel | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pillowfort | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pinterest | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pixeldrain | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pixiv | core | adopted | {category}/{user[id]} {user[account]} | {id}_p{num}.{extension} | {id}{suffix}.{extension} | golden tests in tests/output_parity.rs |
| pixiv-novel | core | adopted | {category}/{user[id]} {user[account]} | {id}_p{num}.{extension} | {id}{suffix}.{extension} | golden tests in tests/output_parity.rs |
| pixnet | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| plurk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| poipiku | B | adopted | {category}/{user_id} {user_name} | {post_id}_{num}.{extension} | {post_id}_{num} | golden tests in tests/output_parity.rs |
| poringa | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pornhub | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pornpics | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pornstarstube | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| postmill | B | adopted | {category}/{instance}/{forum} | {id}_{title[:220]}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| rawkuma | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| reactor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| readcomiconline | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| realbooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| recursive | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| reddit | core | adopted | {category}/{subreddit} | {id}{num:? //>02} {title&#124;link_title:[:220]}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| redgifs | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| rule34us | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| rule34vault | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| rule34xyz | A | adopted | {category}/{search_tags} | {category}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| s3ndpics | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| safebooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| sankaku | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| sankakucomplex | C1 | adopted | {category}/{date:%Y-%m-%d} {title} | {filename}.{extension} | {date:%Y%m%d}_{filename} | golden tests in tests/output_parity.rs |
| scatbooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| scrolller | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| seiga | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| senmanga | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| sexcom | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| shimmie2 | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| shopify | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| simplyhentai | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| sizebooru | A | adopted | {category} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| skeb | B | adopted | {category}/{creator[screen_name]} | {post_num}_{file_id}.{extension} | {post_num}_{_file_id}_{content_category} | golden tests in tests/output_parity.rs |
| slickpic | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| slideshare | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| smugmug | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| soundgasm | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| speakerdeck | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| steamgriddb | core | adopted | {category}/{subcategory}/{game[id]} | {game[id]}_{id}_{num:>02}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| subscribestar | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| sxypix | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| szurubooru | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tapas | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tcbscans | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| telegraph | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tenor | A | adopted | {category} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| thefap | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| thehentaiworld | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tiktok | core | adopted | {category}/{user} | {id}{num:?_//>02} {title[b:150]}{file_id:? [/]/}.{extension} | {id}_{num}_{file_id} | golden tests in tests/output_parity.rs |
| tmohentai | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| toyhouse | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tumblr | core | adopted | {category}/{blog_name} | {category}_{blog_name}_{id}_{num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| tumblrgallery | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tungsten | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| turbo | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| twibooru | C1 | adopted | {category} | {id}_{filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| twitter | core | adopted | {category}/{user[name]} | {tweet_id}_{num}.{extension} | {tweet_id}_{retweet_id}_{num} | golden tests in tests/output_parity.rs |
| unsplash | A | adopted | {category}/{user[username]} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| uploadir | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| urlgalleries | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| urlshortener | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| vanillarock | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| vichan | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| vipergirls | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| vk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| vsco | A | adopted | {category}/{user} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| wallhaven | A | adopted | {category} | {category}_{id}_{resolution}.{extension} | {id} | golden tests in tests/output_parity.rs |
| wallpapercave | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| warosu | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| weasyl | C2 | adopted | {category}/{owner_login} | {submitid} {title}.{extension} | {submitid} | golden tests in tests/output_parity.rs |
| webmshare | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| webtoons | B | adopted | {category}/{comic} | {episode_no}-{num:>02}{type:?-//}.{extension} | {title_no}_{episode_no}_{num} | golden tests in tests/output_parity.rs |
| weebcentral | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| weebdex | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| weibo | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| whyp | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| wikiart | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| wikifeet | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| wikimedia | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| xasiat | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| xenforo | core | adopted | {category}/{thread[section]}/{thread[title]} ({thread[id]}) | {post[id]}_{num:>02}{id:?_//}_{filename}.{extension} | {post[id]}/{type[0]}{id}_{filename} | golden tests in tests/output_parity.rs |
| xfolio | B | adopted | {category}/{creator_slug}/{work_id} | {work_id}_{image_id}.{extension} | {work_id}_{image_id} | golden tests in tests/output_parity.rs |
| xhamster | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| xvideos | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| yiffverse | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| yourlesbians | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| ytdl | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| zerochan | A | adopted | {category}/{search_tags} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
