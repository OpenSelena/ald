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
| adultempire | C18 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| agnph | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| ahottie | C11 | adopted | {category}/{date:%Y-%m-%d} {title} ({gallery_id}) | {num:>03}.{extension} | {gallery_id}_{num}_{filename} | golden tests in tests/output_parity.rs |
| allporncomic | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| ao3 | B | adopted | {category}/{author} | {id} {title}.{extension} | {id}.{extension} | golden tests in tests/output_parity.rs |
| arcalive | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| architizer | C11 | adopted | {category}/{firm}/{title} | {filename}.{extension} | {gid}_{num} | golden tests in tests/output_parity.rs |
| arena | C14 | adopted | {category}/{user[full_name]} ({user[id]})/{channel[title]} ({channel[id]}) | {num:>03}{block[id]:? //}.{extension} | {channel[id]}/{block[id]} | golden tests in tests/output_parity.rs |
| artstation | core | adopted | {category}/{userinfo[username]} | {category}_{id}_{asset[id]}_{title}.{extension} | {asset[id]} | golden tests in tests/output_parity.rs |
| aryion | C2 | adopted | {category}/{user!l}/{path:I} | {id} {title}.{extension} | {id} | golden tests in tests/output_parity.rs |
| audiochan | C7 | adopted | {category}/{user[display_name]} | {title} ({slug}).{extension} | {audioFile[id]} | golden tests in tests/output_parity.rs |
| bbc | C8 | adopted | {category}/{path:I} | {num:>02}.{extension} | {programme}_{num} | golden tests in tests/output_parity.rs |
| behance | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| bellazon | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| bilibili | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| blogger | C8 | adopted | blogger/{blog[name]}/{post[date]:%Y-%m-%d} {post[title]} | {num:>03}.{extension} | {post[id]}_{num} | golden tests in tests/output_parity.rs |
| bluesky | core | adopted | {category}/{author[handle]} | {createdAt[:19]}_{post_id}_{num}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| booru | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| boosty | C5 | adopted | {category}/{user[blogUrl]} ({user[id]})/{post[date]:%Y-%m-%d} {post[int_id]} | {num:>02} {file[id]}.{extension} | {file[id]} | golden tests in tests/output_parity.rs |
| booth | B | adopted | {category}/{shop[name]}/{id} {name} | {num:>02} {filename}.{extension} | {id}_{filename} | golden tests in tests/output_parity.rs |
| bunkr | C4 | adopted | {category} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| catbox | C6 | adopted | {category}/{album_name} ({album_id}) | {filename}.{extension} | {album_id}_{filename} | golden tests in tests/output_parity.rs |
| cfake | C11 | adopted | {category}/{type}/{type_name} ({type_id}) | {category}_{type_name}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| chevereto | C4 | adopted | {category}/{user}/{album} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| cien | C5 | adopted | {category}/{author[name]}/{post_id} {name} | {num:>02} {filename}.{extension} | {post_id}_{num} | golden tests in tests/output_parity.rs |
| civitai | core | adopted | {category}/{user[username]}/images | {file[id]}.{extension} | {file[uuid]} | golden tests in tests/output_parity.rs |
| comedywildlifephoto | C13 | adopted | {category}/{section}/{title} | {num:>03} {filename}.{extension} | {section}/{title}/{num} | golden tests in tests/output_parity.rs |
| comick | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {chapter_hid}_{page} | golden tests in tests/output_parity.rs |
| comicvine | C13 | adopted | {category}/{tag} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| cyberdrop | C9 | adopted | {category}/{album_name} ({album_id}) | {filename}.{extension} | {album_id}_{id} | golden tests in tests/output_parity.rs |
| cyberfile | C9 | adopted | {category}/{uploader}/{folder} | {filename}.{extension} | (none) | golden tests in tests/output_parity.rs |
| danbooru | core | adopted | {category}/{search_tags} | {category}_{id}_{filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| dandadan | C20 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| dankefuerslesen | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| desktopography | C11 | adopted | {category} | {filename}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| deviantart | core | adopted | {category}/{username} | {category}_{index}_{title}.{extension} | g_{_username}_{index}.{extension} | golden tests in tests/output_parity.rs |
| directlink | C16 | adopted | {category} | {domain}/{path}/{filename}.{extension} | {domain}/{path}/{filename}.{extension} | golden tests in tests/output_parity.rs |
| discord | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| dynastyscans | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| e621 | C10 | adopted | {category} | {category}_{id}_{filename}.{extension} | (none) | golden tests in tests/output_parity.rs |
| eporner | C18 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| erome | C9 | adopted | {category}/{user} | {album_id} {title} {num:>02}.{extension} | {album_id}_{num} | golden tests in tests/output_parity.rs |
| everia | C12 | adopted | {category}/{title} | {filename}.{extension} | {post_url}_{num} | golden tests in tests/output_parity.rs |
| facebook | core | adopted | {category}/{username}/{title}{set_id:? (/)/} | {id}.{extension} | {id}.{extension} | golden tests in tests/output_parity.rs |
| fanbox | core | adopted | {category}/{creatorId} | {id}_{num}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| fansly | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fantia | C5 | adopted | {category}/{fanclub_id} | {post_id}_{file_id}.{extension} | {post_id}_{file_id} | golden tests in tests/output_parity.rs |
| fapachi | C13 | adopted | {category}/{user} | {user}_{id}.{extension} | {user}_{id} | golden tests in tests/output_parity.rs |
| fapello | C11 | adopted | {category}/{model} | {model}_{id}.{extension} | {type}_{model}_{id} | golden tests in tests/output_parity.rs |
| fikfap | C18 | adopted | {category}/{author[username]} | {postId} {label[:240]}.{extension} | {postId} | golden tests in tests/output_parity.rs |
| filester | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fitnakedgirls | C13 | adopted | {category}/{title} | {filename}.{extension} | {gallery_id}_{filename} | golden tests in tests/output_parity.rs |
| flickr | core | adopted | {category}/{user[username]} | {category}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| foolfuuka | C19 | adopted | {category} | {timestamp_ms} {filename_media}.{extension} | {board[shortname]}_{num}_{timestamp} | golden tests in tests/output_parity.rs |
| foolslide | B | adopted | {category}/{manga}/{chapter_string} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {id} | golden tests in tests/output_parity.rs |
| foriio | C14 | adopted | {category}/{author[screen_name]} ({author[id]})/{date:%Y-%m-%d} {title[b:230]} ({work_id}) | {num:>02} {file_id}.{extension} | {work_id}/{file_id}/{num} | golden tests in tests/output_parity.rs |
| furaffinity | C2 | adopted | {category}/{user!l} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| furry34 | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| fuskator | C15 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| gelbooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| gelbooru_v01 | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| gelbooru_v02 | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| generic | C13 | adopted | {category}/{subcategory}/{path} | {filename}.{extension} | {imageurl} | golden tests in tests/output_parity.rs |
| girlsreleased | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| girlswithmuscle | C13 | adopted | {category}/{model} | {model}_{id}.{extension} | {type}_{model}_{id} | golden tests in tests/output_parity.rs |
| gofile | C4 | adopted | {category}/{name} ({code}) | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| hatenablog | C8 | adopted | {category}/{domain} | {category}_{domain}_{entry}_{num:>02}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| hentai2read | C20 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {chapter_id}_{page} | golden tests in tests/output_parity.rs |
| hentaicosplays | C16 | adopted | {site}/{title} | {filename}.{extension} | {title}_{filename} | golden tests in tests/output_parity.rs |
| hentaihere | C20 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {chapter_id}_{page} | golden tests in tests/output_parity.rs |
| hiperdex | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| hotleak | C15 | adopted | {category}/{creator} | {creator}_{id}.{extension} | {type}_{creator}_{id} | golden tests in tests/output_parity.rs |
| imagebam | C6 | adopted | {category}/{title} {gallery_key} | {num:>03} {filename}.{extension} | {gallery_key}_{image_key} | golden tests in tests/output_parity.rs |
| imagechest | C4 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| imagefap | C6 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:?/_/>04}{filename}.{extension} | {gallery_id}_{image_id} | golden tests in tests/output_parity.rs |
| imagehost | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| imagepond | C9 | adopted | {category}/{user}/{album} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| imageshack | C9 | adopted | {category}/{owner[username]} | {date:%Y-%m-%d} {id}{title:? - //[:230]}.{extension} | {id} | golden tests in tests/output_parity.rs |
| imgbb | C6 | adopted | {category}/{user[name]:?//}{user[id]:? (/)/}/{album[title]} ({album[id]}) | {title} ({id}).{extension} | {user[id]} {id} | golden tests in tests/output_parity.rs |
| imgbox | C6 | adopted | {category}/{title} - {gallery_key} | {num:>03}-{filename}.{extension} | {gallery_key}_{image_key} | golden tests in tests/output_parity.rs |
| imgpile | C9 | adopted | {category}/{post[author]}/{post[title]} ({post[id_slug]}) | {filename}.{extension} | {post[id_slug]}_{id} | golden tests in tests/output_parity.rs |
| imgth | C9 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| imgur | C4 | adopted | {category} | {category}_{id}{title:?_//}.{extension} | {id} | golden tests in tests/output_parity.rs |
| imhentai | C20 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| inkbunny | C2 | adopted | {category}/{username!l} | {submission_id} {file_id} {title}.{extension} | {file_id} | golden tests in tests/output_parity.rs |
| instagram | core | adopted | {category}/{username} | {sidecar_media_id:?/_/}{media_id}.{extension} | {media_id} | golden tests in tests/output_parity.rs |
| issuu | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| itaku | B | adopted | {category}/{owner_username} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| itchio | C10 | adopted | {category}/{user[name]} | {game[title]} ({id}).{extension} | {id} | golden tests in tests/output_parity.rs |
| iwara | C2 | adopted | {category}/{user[name]} | {date} {id} {title[:200]} {filename}.{extension} | {type} {user[name]} {id} {file_id} | golden tests in tests/output_parity.rs |
| joyreactor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| jschan | C19 | adopted | {category}/{board}/{threadId} {subject&#124;nomarkup[:50]} | {postId}{num:?-//} {filename}.{extension} | {board}_{postId}_{num} | golden tests in tests/output_parity.rs |
| kabeuchi | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| kaliscan | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| keenspot | C12 | adopted | {category}/{comic} | {filename}.{extension} | {comic}_{filename} | golden tests in tests/output_parity.rs |
| kemono | core | adopted | {category}/{service}/{user} | {id}_{title[:180]}_{num:>02}_{filename[:180]}.{extension} | {service}_{user}_{id}_{num} | golden tests in tests/output_parity.rs |
| khinsider | C10 | adopted | {category}/{album[name]} | {filename}.{extension} | {filename}.{extension} | golden tests in tests/output_parity.rs |
| komikcast | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| koofr | C9 | adopted | {category}/{post[title]} ({post[id]})/{path:I} | {num:>03} {filename} ({hash&#124;id:[:8]}).{extension} | {post[id]}_{path:J/}_{hash&#124;id} | golden tests in tests/output_parity.rs |
| leakgallery | C15 | adopted | {category}/{creator} | {id}_{filename}.{extension} | {creator}_{id} | golden tests in tests/output_parity.rs |
| lensdump | C6 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| lexica | C16 | adopted | {category}/{search_tags} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| lightroom | C11 | adopted | {category}/{user}/{title} | {num:>04}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| listal | C11 | adopted | {category}/{title} | {id}_{filename}.{extension} | {id}/{filename} | golden tests in tests/output_parity.rs |
| livedoor | C8 | adopted | {category}/{post[user]} | {post[id]}_{post[title]}_{num:>02}.{extension} | {post[id]}_{hash} | golden tests in tests/output_parity.rs |
| lofter | C8 | adopted | {category}/{blog_name} | {id}_{num}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| lolisafe | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| luscious | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| lynxchan | C19 | adopted | {category}/{boardUri}/{threadId} {subject&#124;message[:50]} | {postId}{num:?-//} {filename}.{extension} | {boardUri}_{postId}_{num} | golden tests in tests/output_parity.rs |
| madokami | C12 | adopted | {category}/{manga} | {filename}.{extension} | {chapter_id} | golden tests in tests/output_parity.rs |
| mangadex | core | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor}_{page:>03}.{extension} | {chapter_id}_{page} | golden tests in tests/output_parity.rs |
| mangafire | B | adopted | {category}/{manga}/{volume:?v/ />02}{chapter:?c//>03}{chapter_minor:?//}{title:?: //} | {manga}{volume:?_v//>02}{chapter:?_c//>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga_id}_{chapter_id}_{page} | golden tests in tests/output_parity.rs |
| mangafox | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangafreak | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangahere | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| manganelo | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangapark | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangaread | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangareader | C20 | adopted | {category}/{manga}/{volume:?v/ />02}{chapter:?c//>03}{chapter_minor:?//}{title:?: //} | {manga}{volume:?_v//>02}{chapter:?_c//>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga_id}_{chapter_id}_{page} | golden tests in tests/output_parity.rs |
| mangataro | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangatown | C3 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| mangoxo | C3 | adopted | {category}/{channel[name]}/{album[name]} | {album[id]}_{num:>03}.{extension} | {album_id}_{num} | golden tests in tests/output_parity.rs |
| mastodon | core | adopted | mastodon/{instance}/{account[username]} | {category}_{id}_{media[id]}.{extension} | {media[id]} | golden tests in tests/output_parity.rs |
| misskey | core | adopted | misskey/{instance}/{user[username]} | {category}_{id}_{file[id]}.{extension} | {id}_{file[id]} | golden tests in tests/output_parity.rs |
| mixdrop | C7 | adopted | {category} | {title} ({id}).{extension} | {id} | golden tests in tests/output_parity.rs |
| moebooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| motherless | C18 | adopted | {category} | {id} {title}.{extension} | {id} | golden tests in tests/output_parity.rs |
| myhentaigallery | C20 | adopted | {category}/{gallery_id} {artist:?[/] /J, }{title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| myportfolio | C11 | adopted | {category}/{user}/{title} | {num:>02}.{extension} | {user}_{filename} | golden tests in tests/output_parity.rs |
| naver-blog | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naver-chzzk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naver-webtoon | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naverblog | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| naverchzzk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nekohouse | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| newgrounds | C2 | adopted | {category}/{artist[:10]:J, } | {category}_{_index}_{title}.{extension} | {_type}{_index} | golden tests in tests/output_parity.rs |
| nijie | C12 | adopted | {category}/{user_id} | {image_id}_p{num}.{extension} | {image_id}_{num} | golden tests in tests/output_parity.rs |
| nitter | A | adopted | nitter/{user[name]} | {tweet_id}_{num}.{extension} | {tweet_id}_{num} | golden tests in tests/output_parity.rs |
| noop | C16 | adopted | {category} | {filename}.{extension} | (none) | golden tests in tests/output_parity.rs |
| nozomi | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nsfwalbum | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| nudostar | C13 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| oauth | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| okporn | C15 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| paheal | A | adopted | {category}/{search_tags} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| patreon | core | adopted | {category}/{creator[full_name]} | {id}_{title}_{num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| pexels | C14 | adopted | {category} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| philomena | A | adopted | {category}/{search_tags} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| pholder | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| photovogue | C14 | adopted | {category}/{photographer[id]} {photographer[name]} | {id} {title}.{extension} | {id} | golden tests in tests/output_parity.rs |
| picarto | C14 | adopted | {category}/{channel[name]} | {id} {title}.{extension} | {id} | golden tests in tests/output_parity.rs |
| picazor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pictoa | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| piczel | C14 | adopted | {category}/{user[username]} | {category}_{id}_{title}_{num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| pillowfort | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pinterest | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pixeldrain | C4 | adopted | {category} | {filename[:230]} ({id}).{extension} | {id} | golden tests in tests/output_parity.rs |
| pixiv | core | adopted | {category}/{user[id]} {user[account]} | {id}_p{num}.{extension} | {id}{suffix}.{extension} | golden tests in tests/output_parity.rs |
| pixiv-novel | core | adopted | {category}/{user[id]} {user[account]} | {id}_p{num}.{extension} | {id}{suffix}.{extension} | golden tests in tests/output_parity.rs |
| pixnet | C8 | adopted | {category} | {num:>03}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| plurk | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| poipiku | B | adopted | {category}/{user_id} {user_name} | {post_id}_{num}.{extension} | {post_id}_{num} | golden tests in tests/output_parity.rs |
| poringa | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pornhub | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| pornpics | C15 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| pornstarstube | C15 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| postmill | B | adopted | {category}/{instance}/{forum} | {id}_{title[:220]}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| rawkuma | C20 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {chapter_id}_{page} | golden tests in tests/output_parity.rs |
| reactor | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| readcomiconline | C17 | adopted | {category}/{comic}/{issue:>03} | {comic}_{issue:>03}_{page:>03}.{extension} | {issue_id}_{page} | golden tests in tests/output_parity.rs |
| realbooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| recursive | C16 | adopted | {category} | {filename}.{extension} | (none) | golden tests in tests/output_parity.rs |
| reddit | core | adopted | {category}/{subreddit} | {id}{num:? //>02} {title&#124;link_title:[:220]}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| redgifs | C10 | adopted | {category} | {category}_{gallery:?//[:11]}{num:?_/_/>02}{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| rule34us | C19 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| rule34vault | C19 | adopted | {category} | {category}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| rule34xyz | A | adopted | {category}/{search_tags} | {category}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| s3ndpics | C15 | adopted | {category}/{user[username]}/{date} {title:?/ /}({id}) | {num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| safebooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| sankaku | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| sankakucomplex | C1 | adopted | {category}/{date:%Y-%m-%d} {title} | {filename}.{extension} | {date:%Y%m%d}_{filename} | golden tests in tests/output_parity.rs |
| scatbooru | C1 | adopted | {category} | {category}_{id}_{md5}.{extension} | {id} | golden tests in tests/output_parity.rs |
| scrolller | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| seiga | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| senmanga | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| sexcom | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| shimmie2 | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| shopify | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| simplyhentai | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| sizebooru | A | adopted | {category} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| skeb | B | adopted | {category}/{creator[screen_name]} | {post_num}_{file_id}.{extension} | {post_num}_{_file_id}_{content_category} | golden tests in tests/output_parity.rs |
| slickpic | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| slideshare | C12 | adopted | {category}/{user} | {presentation}-{num:>02}.{extension} | {presentation}_{num} | golden tests in tests/output_parity.rs |
| smugmug | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| soundgasm | C7 | adopted | {category}/{user} | {title}.{extension} | {user}_{slug} | golden tests in tests/output_parity.rs |
| speakerdeck | C12 | adopted | {category}/{user} | {presentation}-{num:>02}.{extension} | {presentation}_{num} | golden tests in tests/output_parity.rs |
| steamgriddb | core | adopted | {category}/{subcategory}/{game[id]} | {game[id]}_{id}_{num:>02}.{extension} | {filename} | golden tests in tests/output_parity.rs |
| subscribestar | C5 | adopted | {category}/{author_name} | {post_id}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| sxypix | C16 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| szurubooru | C19 | adopted | {category} | {id}_{version}_{checksumMD5}.{extension} | {id}_{version} | golden tests in tests/output_parity.rs |
| tapas | C10 | adopted | {category}/{series[title]}/{id} {title} | {num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| tcbscans | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| telegraph | C6 | adopted | {category}/{slug} | {num_formatted}_{filename}.{extension} | {slug}_{num} | golden tests in tests/output_parity.rs |
| tenor | A | adopted | {category} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| thefap | C15 | adopted | {category}/{model_name} ({model_id}) | {model}_{num:>03}.{extension} | {model_id}_{filename} | golden tests in tests/output_parity.rs |
| thehentaiworld | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tiktok | core | adopted | {category}/{user} | {id}{num:?_//>02} {title[b:150]}{file_id:? [/]/}.{extension} | {id}_{num}_{file_id} | golden tests in tests/output_parity.rs |
| tmohentai | C16 | adopted | {category}/{title} ({gallery_id}) | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| toyhouse | C14 | adopted | {category}/{user&#124;artists!S} | {filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| tumblr | core | adopted | {category}/{blog_name} | {category}_{blog_name}_{id}_{num:>02}.{extension} | {id}_{num} | golden tests in tests/output_parity.rs |
| tumblrgallery | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| tungsten | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| turbo | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| twibooru | C1 | adopted | {category} | {id}_{filename}.{extension} | {id} | golden tests in tests/output_parity.rs |
| twitter | core | adopted | {category}/{user[name]} | {tweet_id}_{num}.{extension} | {tweet_id}_{retweet_id}_{num} | golden tests in tests/output_parity.rs |
| unsplash | A | adopted | {category}/{user[username]} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| uploadir | C7 | adopted | {category} | {filename} ({id}).{extension} | {id} | golden tests in tests/output_parity.rs |
| urlgalleries | C16 | adopted | {category}/{gallery_id} {title} | {category}_{gallery_id}_{num:>03}.{extension} | {gallery_id}_{num} | golden tests in tests/output_parity.rs |
| urlshortener | - | excluded | n/a | n/a | n/a | Explicit exclusion: special helper/control extractor has no standard media output. |
| vanillarock | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| vichan | C19 | adopted | {category}/{board}/{thread} {title} | {time}{num:?-//} {filename}.{extension} | {board}_{thread}_{tim} | golden tests in tests/output_parity.rs |
| vipergirls | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| vk | C10 | adopted | {category}/{user[name]&#124;user[id]} | {id}.{extension} | {user[id]}_{id} | golden tests in tests/output_parity.rs |
| vsco | A | adopted | {category}/{user} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| wallhaven | A | adopted | {category} | {category}_{id}_{resolution}.{extension} | {id} | golden tests in tests/output_parity.rs |
| wallpapercave | C14 | adopted | {category} | {filename}.{extension} | (none) | golden tests in tests/output_parity.rs |
| warosu | C19 | adopted | {category}/{board}/{thread} - {title} | {tim} {filename}.{extension} | {board}_{thread}_{tim} | golden tests in tests/output_parity.rs |
| weasyl | C2 | adopted | {category}/{owner_login} | {submitid} {title}.{extension} | {submitid} | golden tests in tests/output_parity.rs |
| webmshare | C7 | adopted | {category} | {id}{title:? //}.{extension} | {id} | golden tests in tests/output_parity.rs |
| webtoons | B | adopted | {category}/{comic} | {episode_no}-{num:>02}{type:?-//}.{extension} | {title_no}_{episode_no}_{num} | golden tests in tests/output_parity.rs |
| weebcentral | C17 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {manga}_{chapter}{chapter_minor}_{page} | golden tests in tests/output_parity.rs |
| weebdex | C20 | adopted | {category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //} | {manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension} | {chapter_id}_{version}_{page} | golden tests in tests/output_parity.rs |
| weibo | C8 | adopted | {category}/{user[screen_name]} | {status[id]}_{num:>02}.{extension} | {status[id]}_{num} | golden tests in tests/output_parity.rs |
| whyp | C7 | adopted | {category}/{user[username]} ({user[id]}) | {id} {title}.{extension} | {id} | golden tests in tests/output_parity.rs |
| wikiart | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| wikifeet | C11 | adopted | {category}/{celebrity} | {category}_{celeb}_{pid}.{extension} | {type}_{celeb}_{pid} | golden tests in tests/output_parity.rs |
| wikimedia | C10 | adopted | {category} | {filename} ({sha1[:8]}).{extension} | {sha1} | golden tests in tests/output_parity.rs |
| xasiat | C12 | adopted | {category}/{title} | {filename}.{extension} | {album_url}_{num} | golden tests in tests/output_parity.rs |
| xenforo | core | adopted | {category}/{thread[section]}/{thread[title]} ({thread[id]}) | {post[id]}_{num:>02}{id:?_//}_{filename}.{extension} | {post[id]}/{type[0]}{id}_{filename} | golden tests in tests/output_parity.rs |
| xfolio | B | adopted | {category}/{creator_slug}/{work_id} | {work_id}_{image_id}.{extension} | {work_id}_{image_id} | golden tests in tests/output_parity.rs |
| xhamster | C18 | adopted | {category}/{user[name]}/{gallery[id]} {gallery[title]} | {num:>03}_{id}.{extension} | {id} | golden tests in tests/output_parity.rs |
| xvideos | C18 | adopted | {category}/{user[name]}/{gallery[id]} {gallery[title]} | {category}_{gallery[id]}_{num:>03}.{extension} | {gallery[id]}_{num} | golden tests in tests/output_parity.rs |
| yiffverse | - | excluded | n/a | n/a | n/a | Explicit exclusion: legacy ALD layout/default retained; recorded limitation pending a dedicated migration ticket. |
| yourlesbians | C12 | adopted | {category}/{title} | {num:>03} {filename}.{extension} | {title}/{num} | golden tests in tests/output_parity.rs |
| ytdl | C13 | adopted | {category}/{subcategory} | {title}-{id}.{extension} | {extractor_key} {id} | golden tests in tests/output_parity.rs |
| zerochan | A | adopted | {category}/{search_tags} | {id}.{extension} | {id} | golden tests in tests/output_parity.rs |
