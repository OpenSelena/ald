use ald::extractor;
use ald::template;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

const FIXTURE: &str = include_str!("fixtures/gallerydl-1.32.22-parity.json");
const DOC: &str = include_str!("../docs/output-parity.md");

#[derive(Deserialize)]
struct Fixture {
    config_options: BTreeMap<String, Vec<String>>,
}

fn documented_policies() -> BTreeMap<String, String> {
    let mut rows = BTreeMap::new();
    for line in DOC.lines() {
        if !line.starts_with("| ") || line.starts_with("| Module ") || line.starts_with("| ---") {
            continue;
        }
        let cells: Vec<&str> = line.split('|').collect();
        if cells.len() < 4 {
            continue;
        }
        let module = cells[1].trim().to_string();
        let status = cells[3].trim().to_string();
        if !module.is_empty() {
            rows.insert(module, status);
        }
    }
    rows
}

fn formats_for(category: &str) -> (String, String, String) {
    let input = format!("{category}:https://example.com/path");
    let resolved = extractor::resolve_input(&input)
        .unwrap_or_else(|err| panic!("resolve {input}: {err}"))
        .unwrap_or_else(|| panic!("no extractor for {input}"));
    (
        resolved.extractor.directory_format().to_string(),
        resolved.extractor.filename_format().to_string(),
        resolved.extractor.archive_format().to_string(),
    )
}

fn fields(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn every_fixture_and_registered_category_has_output_policy() {
    let fixture: Fixture = serde_json::from_str(FIXTURE).expect("fixture JSON");
    let documented = documented_policies();
    let allowed: BTreeSet<&str> = ["adopted", "excluded"].into_iter().collect();
    let mut missing = Vec::new();
    for module in fixture.config_options.keys() {
        match documented.get(module) {
            Some(status) if allowed.contains(status.as_str()) => {}
            Some(status) => missing.push(format!("{module}: invalid status {status}")),
            None => missing.push(format!("{module}: fixture module not documented")),
        }
    }
    for (category, _) in extractor::list() {
        match documented.get(category) {
            Some(status) if allowed.contains(status.as_str()) => {}
            Some(status) => missing.push(format!("{category}: invalid status {status}")),
            None => missing.push(format!("{category}: registered category not documented")),
        }
    }
    assert!(missing.is_empty(), "output parity policy gaps:\n{}", missing.join("\n"));
    assert!(documented.values().any(|status| status == "adopted"));
    assert!(documented.values().any(|status| status == "excluded"));
}

#[test]
fn adopted_default_formats_match_pinned_gallery_dl_baseline() {
    let expected: &[(&str, &str, &str, &str)] = &[
        ("twitter", "{category}/{user[name]}", "{tweet_id}_{num}.{extension}", "{tweet_id}_{retweet_id}_{num}"),
        ("instagram", "{category}/{username}", "{sidecar_media_id:?/_/}{media_id}.{extension}", "{media_id}"),
        ("pixiv", "{category}/{user[id]} {user[account]}", "{id}_p{num}.{extension}", "{id}{suffix}.{extension}"),
        ("pixiv-novel", "{category}/{user[id]} {user[account]}", "{id}_p{num}.{extension}", "{id}{suffix}.{extension}"),
        ("tumblr", "{category}/{blog_name}", "{category}_{blog_name}_{id}_{num:>02}.{extension}", "{id}_{num}"),
        ("reddit", "{category}/{subreddit}", "{id}{num:? //>02} {title|link_title:[:220]}.{extension}", "{filename}"),
        ("tiktok", "{category}/{user}", "{id}{num:?_//>02} {title[b:150]}{file_id:? [/]/}.{extension}", "{id}_{num}_{file_id}"),
        ("bluesky", "{category}/{author[handle]}", "{createdAt[:19]}_{post_id}_{num}.{extension}", "{filename}"),
        ("mastodon", "mastodon/{instance}/{account[username]}", "{category}_{id}_{media[id]}.{extension}", "{media[id]}"),
        ("misskey", "misskey/{instance}/{user[username]}", "{category}_{id}_{file[id]}.{extension}", "{id}_{file[id]}"),
        ("patreon", "{category}/{creator[full_name]}", "{id}_{title}_{num:>02}.{extension}", "{id}_{num}"),
        ("kemono", "{category}/{service}/{user}", "{id}_{title[:180]}_{num:>02}_{filename[:180]}.{extension}", "{service}_{user}_{id}_{num}"),
        ("facebook", "{category}/{username}/{title}{set_id:? (/)/}", "{id}.{extension}", "{id}.{extension}"),
        ("deviantart", "{category}/{username}", "{category}_{index}_{title}.{extension}", "g_{_username}_{index}.{extension}"),
        ("flickr", "{category}/{user[username]}", "{category}_{id}.{extension}", "{id}"),
        ("artstation", "{category}/{userinfo[username]}", "{category}_{id}_{asset[id]}_{title}.{extension}", "{asset[id]}"),
        ("civitai", "{category}/{user[username]}/images", "{file[id]}.{extension}", "{file[uuid]}"),
        ("danbooru", "{category}/{search_tags}", "{category}_{id}_{filename}.{extension}", "{id}"),
        ("fanbox", "{category}/{creatorId}", "{id}_{num}.{extension}", "{id}_{num}"),
        ("xenforo", "{category}/{thread[section]}/{thread[title]} ({thread[id]})", "{post[id]}_{num:>02}{id:?_//}_{filename}.{extension}", "{post[id]}/{type[0]}{id}_{filename}"),
        ("mangadex", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor}_{page:>03}.{extension}", "{chapter_id}_{page}"),
        ("steamgriddb", "{category}/{subcategory}/{game[id]}", "{game[id]}_{id}_{num:>02}.{extension}", "{filename}"),
        ("nitter", "nitter/{user[name]}", "{tweet_id}_{num}.{extension}", "{tweet_id}_{num}"),
        ("unsplash", "{category}/{user[username]}", "{id}.{extension}", "{id}"),
        ("vsco", "{category}/{user}", "{id}.{extension}", "{id}"),
        ("tenor", "{category}", "{id}{title:? //}.{extension}", "{id}"),
        ("zerochan", "{category}/{search_tags}", "{id}.{extension}", "{id}"),
        ("sizebooru", "{category}", "{id}.{extension}", "{id}"),
        ("philomena", "{category}/{search_tags}", "{filename}.{extension}", "{id}"),
        ("paheal", "{category}/{search_tags}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("rule34xyz", "{category}/{search_tags}", "{category}_{id}.{extension}", "{id}"),
        ("wallhaven", "{category}", "{category}_{id}_{resolution}.{extension}", "{id}"),
        ("ao3", "{category}/{author}", "{id} {title}.{extension}", "{id}.{extension}"),
        ("postmill", "{category}/{instance}/{forum}", "{id}_{title[:220]}.{extension}", "{filename}"),
        ("foolslide", "{category}/{manga}/{chapter_string}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{id}"),
        ("mangafire", "{category}/{manga}/{volume:?v/ />02}{chapter:?c//>03}{chapter_minor:?//}{title:?: //}", "{manga}{volume:?_v//>02}{chapter:?_c//>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga_id}_{chapter_id}_{page}"),
        ("webtoons", "{category}/{comic}", "{episode_no}-{num:>02}{type:?-//}.{extension}", "{title_no}_{episode_no}_{num}"),
        ("poipiku", "{category}/{user_id} {user_name}", "{post_id}_{num}.{extension}", "{post_id}_{num}"),
        ("itaku", "{category}/{owner_username}", "{id}{title:? //}.{extension}", "{id}"),
        ("skeb", "{category}/{creator[screen_name]}", "{post_num}_{file_id}.{extension}", "{post_num}_{_file_id}_{content_category}"),
        ("booth", "{category}/{shop[name]}/{id} {name}", "{num:>02} {filename}.{extension}", "{id}_{filename}"),
        ("xfolio", "{category}/{creator_slug}/{work_id}", "{work_id}_{image_id}.{extension}", "{work_id}_{image_id}"),
        // Continuation batch C1 (booru family; gelbooru_v02 covered via safebooru)
        ("gelbooru", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("gelbooru_v01", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("safebooru", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("moebooru", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("sankaku", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("realbooru", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("scatbooru", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("twibooru", "{category}", "{id}_{filename}.{extension}", "{id}"),
        ("sankakucomplex", "{category}/{date:%Y-%m-%d} {title}", "{filename}.{extension}", "{date:%Y%m%d}_{filename}"),
        // Continuation batch C2 (art sites)
        ("furaffinity", "{category}/{user!l}", "{id}{title:? //}.{extension}", "{id}"),
        ("inkbunny", "{category}/{username!l}", "{submission_id} {file_id} {title}.{extension}", "{file_id}"),
        ("newgrounds", "{category}/{artist[:10]:J, }", "{category}_{_index}_{title}.{extension}", "{_type}{_index}"),
        ("aryion", "{category}/{user!l}/{path:I}", "{id} {title}.{extension}", "{id}"),
        ("iwara", "{category}/{user[name]}", "{date} {id} {title[:200]} {filename}.{extension}", "{type} {user[name]} {id} {file_id}"),
        ("weasyl", "{category}/{owner_login}", "{submitid} {title}.{extension}", "{submitid}"),
        // Continuation batch C3 (manga ChapterExtractor family + Mangoxo album)
        ("manganelo", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangafreak", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangahere", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangapark", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangaread", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangataro", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangatown", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("comick", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{chapter_hid}_{page}"),
        ("dynastyscans", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangoxo", "{category}/{channel[name]}/{album[name]}", "{album[id]}_{num:>03}.{extension}", "{album_id}_{num}"),
        // Continuation batch C4 (image hosts)
        ("imgur", "{category}", "{category}_{id}{title:?_//}.{extension}", "{id}"),
        ("pixeldrain", "{category}", "{filename[:230]} ({id}).{extension}", "{id}"),
        ("gofile", "{category}/{name} ({code})", "{filename}.{extension}", "{id}"),
        ("bunkr", "{category}", "{filename}.{extension}", "{id}"),
        ("chevereto", "{category}/{user}/{album}", "{filename}.{extension}", "{id}"),
        ("imagechest", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        // Continuation batch C5 (creator platforms)
        ("boosty", "{category}/{user[blogUrl]} ({user[id]})/{post[date]:%Y-%m-%d} {post[int_id]}", "{num:>02} {file[id]}.{extension}", "{file[id]}"),
        ("cien", "{category}/{author[name]}/{post_id} {name}", "{num:>02} {filename}.{extension}", "{post_id}_{num}"),
        ("fantia", "{category}/{fanclub_id}", "{post_id}_{file_id}.{extension}", "{post_id}_{file_id}"),
        ("subscribestar", "{category}/{author_name}", "{post_id}_{id}.{extension}", "{id}"),
        // Continuation batch C6 (image hosts part 2)
        ("catbox", "{category}/{album_name} ({album_id})", "{filename}.{extension}", "{album_id}_{filename}"),
        ("imagebam", "{category}/{title} {gallery_key}", "{num:>03} {filename}.{extension}", "{gallery_key}_{image_key}"),
        ("imagefap", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:?/_/>04}{filename}.{extension}", "{gallery_id}_{image_id}"),
        ("imgbb", "{category}/{user[name]:?//}{user[id]:? (/)/}/{album[title]} ({album[id]})", "{title} ({id}).{extension}", "{user[id]} {id}"),
        ("imgbox", "{category}/{title} - {gallery_key}", "{num:>03}-{filename}.{extension}", "{gallery_key}_{image_key}"),
        ("lensdump", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("telegraph", "{category}/{slug}", "{num_formatted}_{filename}.{extension}", "{slug}_{num}"),
        // Continuation batch C7 (audio/media file hosts)
        ("soundgasm", "{category}/{user}", "{title}.{extension}", "{user}_{slug}"),
        ("whyp", "{category}/{user[username]} ({user[id]})", "{id} {title}.{extension}", "{id}"),
        ("webmshare", "{category}", "{id}{title:? //}.{extension}", "{id}"),
        ("mixdrop", "{category}", "{title} ({id}).{extension}", "{id}"),
        ("uploadir", "{category}", "{filename} ({id}).{extension}", "{id}"),
        ("audiochan", "{category}/{user[display_name]}", "{title} ({slug}).{extension}", "{audioFile[id]}"),
        // Continuation batch C8 (blog/social platforms)
        ("bbc", "{category}/{path:I}", "{num:>02}.{extension}", "{programme}_{num}"),
        ("blogger", "blogger/{blog[name]}/{post[date]:%Y-%m-%d} {post[title]}", "{num:>03}.{extension}", "{post[id]}_{num}"),
        ("hatenablog", "{category}/{domain}", "{category}_{domain}_{entry}_{num:>02}.{extension}", "{filename}"),
        ("livedoor", "{category}/{post[user]}", "{post[id]}_{post[title]}_{num:>02}.{extension}", "{post[id]}_{hash}"),
        ("lofter", "{category}/{blog_name}", "{id}_{num}.{extension}", "{id}_{num}"),
        ("pixnet", "{category}", "{num:>03}_{id}.{extension}", "{id}"),
        ("weibo", "{category}/{user[screen_name]}", "{status[id]}_{num:>02}.{extension}", "{status[id]}_{num}"),
        // Continuation batch C9 (remaining image/file hosts)
        ("erome", "{category}/{user}", "{album_id} {title} {num:>02}.{extension}", "{album_id}_{num}"),
        ("cyberdrop", "{category}/{album_name} ({album_id})", "{filename}.{extension}", "{album_id}_{id}"),
        ("cyberfile", "{category}/{uploader}/{folder}", "{filename}.{extension}", ""),
        ("imagepond", "{category}/{user}/{album}", "{filename}.{extension}", "{id}"),
        ("imageshack", "{category}/{owner[username]}", "{date:%Y-%m-%d} {id}{title:? - //[:230]}.{extension}", "{id}"),
        ("imgth", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("imgpile", "{category}/{post[author]}/{post[title]} ({post[id_slug]})", "{filename}.{extension}", "{post[id_slug]}_{id}"),
        ("koofr", "{category}/{post[title]} ({post[id]})/{path:I}", "{num:>03} {filename} ({hash|id:[:8]}).{extension}", "{post[id]}_{path:J/}_{hash|id}"),
        // Continuation batch C10 (repos/music/social)
        ("e621", "{category}", "{category}_{id}_{filename}.{extension}", ""),
        ("khinsider", "{category}/{album[name]}", "{filename}.{extension}", "{filename}.{extension}"),
        ("wikimedia", "{category}", "{filename} ({sha1[:8]}).{extension}", "{sha1}"),
        ("itchio", "{category}/{user[name]}", "{game[title]} ({id}).{extension}", "{id}"),
        ("tapas", "{category}/{series[title]}/{id} {title}", "{num:>02}.{extension}", "{id}_{num}"),
        ("vk", "{category}/{user[name]|user[id]}", "{id}.{extension}", "{user[id]}_{id}"),
        ("redgifs", "{category}", "{category}_{gallery:?//[:11]}{num:?_/_/>02}{id}.{extension}", "{id}"),
        // Continuation batch C11 (gallery/photo sites)
        ("wikifeet", "{category}/{celebrity}", "{category}_{celeb}_{pid}.{extension}", "{type}_{celeb}_{pid}"),
        ("fapello", "{category}/{model}", "{model}_{id}.{extension}", "{type}_{model}_{id}"),
        ("ahottie", "{category}/{date:%Y-%m-%d} {title} ({gallery_id})", "{num:>03}.{extension}", "{gallery_id}_{num}_{filename}"),
        ("cfake", "{category}/{type}/{type_name} ({type_id})", "{category}_{type_name}_{id}.{extension}", "{id}"),
        ("architizer", "{category}/{firm}/{title}", "{filename}.{extension}", "{gid}_{num}"),
        ("listal", "{category}/{title}", "{id}_{filename}.{extension}", "{id}/{filename}"),
        ("myportfolio", "{category}/{user}/{title}", "{num:>02}.{extension}", "{user}_{filename}"),
        ("lightroom", "{category}/{user}/{title}", "{num:>04}_{id}.{extension}", "{id}"),
        ("desktopography", "{category}", "{filename}.{extension}", "{filename}"),
        // Continuation batch C12 (misc galleries)
        ("slideshare", "{category}/{user}", "{presentation}-{num:>02}.{extension}", "{presentation}_{num}"),
        ("speakerdeck", "{category}/{user}", "{presentation}-{num:>02}.{extension}", "{presentation}_{num}"),
        ("keenspot", "{category}/{comic}", "{filename}.{extension}", "{comic}_{filename}"),
        ("madokami", "{category}/{manga}", "{filename}.{extension}", "{chapter_id}"),
        ("nijie", "{category}/{user_id}", "{image_id}_p{num}.{extension}", "{image_id}_{num}"),
        ("everia", "{category}/{title}", "{filename}.{extension}", "{post_url}_{num}"),
        ("xasiat", "{category}/{title}", "{filename}.{extension}", "{album_url}_{num}"),
        ("yourlesbians", "{category}/{title}", "{num:>03} {filename}.{extension}", "{title}/{num}"),
        // Continuation batch C13 (format-aligned galleries)
        ("comedywildlifephoto", "{category}/{section}/{title}", "{num:>03} {filename}.{extension}", "{section}/{title}/{num}"),
        ("comicvine", "{category}/{tag}", "{filename}.{extension}", "{id}"),
        ("fapachi", "{category}/{user}", "{user}_{id}.{extension}", "{user}_{id}"),
        ("fitnakedgirls", "{category}/{title}", "{filename}.{extension}", "{gallery_id}_{filename}"),
        ("girlswithmuscle", "{category}/{model}", "{model}_{id}.{extension}", "{type}_{model}_{id}"),
        ("nudostar", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("ytdl", "{category}/{subcategory}", "{title}-{id}.{extension}", "{extractor_key} {id}"),
        ("generic", "{category}/{subcategory}/{path}", "{filename}.{extension}", "{imageurl}"),
        // Continuation batch C14 (art/photo platforms)
        ("picarto", "{category}/{channel[name]}", "{id} {title}.{extension}", "{id}"),
        ("piczel", "{category}/{user[username]}", "{category}_{id}_{title}_{num:>02}.{extension}", "{id}_{num}"),
        ("toyhouse", "{category}/{user|artists!S}", "{filename}.{extension}", "{id}"),
        ("pexels", "{category}", "{filename}.{extension}", "{id}"),
        ("photovogue", "{category}/{photographer[id]} {photographer[name]}", "{id} {title}.{extension}", "{id}"),
        ("foriio", "{category}/{author[screen_name]} ({author[id]})/{date:%Y-%m-%d} {title[b:230]} ({work_id})", "{num:>02} {file_id}.{extension}", "{work_id}/{file_id}/{num}"),
        ("arena", "{category}/{user[full_name]} ({user[id]})/{channel[title]} ({channel[id]})", "{num:>03}{block[id]:? //}.{extension}", "{channel[id]}/{block[id]}"),
        ("wallpapercave", "{category}", "{filename}.{extension}", ""),
        // Continuation batch C15 (adult gallery sites)
        ("okporn", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("pornpics", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("fuskator", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("pornstarstube", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("hotleak", "{category}/{creator}", "{creator}_{id}.{extension}", "{type}_{creator}_{id}"),
        ("leakgallery", "{category}/{creator}", "{id}_{filename}.{extension}", "{creator}_{id}"),
        ("s3ndpics", "{category}/{user[username]}/{date} {title:?/ /}({id})", "{num:>02}.{extension}", "{id}_{num}"),
        ("thefap", "{category}/{model_name} ({model_id})", "{model}_{num:>03}.{extension}", "{model_id}_{filename}"),
        // Continuation batch C16 (small utility/gallery modules)
        ("noop", "{category}", "{filename}.{extension}", ""),
        ("directlink", "{category}", "{domain}/{path}/{filename}.{extension}", "{domain}/{path}/{filename}.{extension}"),
        ("recursive", "{category}", "{filename}.{extension}", ""),
        ("urlgalleries", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("sxypix", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("lexica", "{category}/{search_tags}", "{filename}.{extension}", "{id}"),
        ("tmohentai", "{category}/{title} ({gallery_id})", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("hentaicosplays", "{site}/{title}", "{filename}.{extension}", "{title}_{filename}"),
        // Continuation batch C17 (manga readers part 2)
        ("senmanga", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("tcbscans", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("kaliscan", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("komikcast", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("hiperdex", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("mangafox", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("weebcentral", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("readcomiconline", "{category}/{comic}/{issue:>03}", "{comic}_{issue:>03}_{page:>03}.{extension}", "{issue_id}_{page}"),
        // Continuation batch C18 (adult tube/video sites)
        ("eporner", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("adultempire", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("xvideos", "{category}/{user[name]}/{gallery[id]} {gallery[title]}", "{category}_{gallery[id]}_{num:>03}.{extension}", "{gallery[id]}_{num}"),
        ("xhamster", "{category}/{user[name]}/{gallery[id]} {gallery[title]}", "{num:>03}_{id}.{extension}", "{id}"),
        ("fikfap", "{category}/{author[username]}", "{postId} {label[:240]}.{extension}", "{postId}"),
        ("motherless", "{category}", "{id} {title}.{extension}", "{id}"),
        // Continuation batch C19 (imageboards/chan archives)
        ("warosu", "{category}/{board}/{thread} - {title}", "{tim} {filename}.{extension}", "{board}_{thread}_{tim}"),
        ("vichan", "{category}/{board}/{thread} {title}", "{time}{num:?-//} {filename}.{extension}", "{board}_{thread}_{tim}"),
        ("jschan", "{category}/{board}/{threadId} {subject|nomarkup[:50]}", "{postId}{num:?-//} {filename}.{extension}", "{board}_{postId}_{num}"),
        ("lynxchan", "{category}/{boardUri}/{threadId} {subject|message[:50]}", "{postId}{num:?-//} {filename}.{extension}", "{boardUri}_{postId}_{num}"),
        ("foolfuuka", "{category}", "{timestamp_ms} {filename_media}.{extension}", "{board[shortname]}_{num}_{timestamp}"),
        ("szurubooru", "{category}", "{id}_{version}_{checksumMD5}.{extension}", "{id}_{version}"),
        ("rule34us", "{category}", "{category}_{id}_{md5}.{extension}", "{id}"),
        ("rule34vault", "{category}", "{category}_{id}.{extension}", "{id}"),
        // Continuation batch C20 (manga readers part 3)
        ("hentaihere", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{chapter_id}_{page}"),
        ("weebdex", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{chapter_id}_{version}_{page}"),
        ("rawkuma", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{chapter_id}_{page}"),
        ("mangareader", "{category}/{manga}/{volume:?v/ />02}{chapter:?c//>03}{chapter_minor:?//}{title:?: //}", "{manga}{volume:?_v//>02}{chapter:?_c//>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga_id}_{chapter_id}_{page}"),
        ("hentai2read", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{chapter_id}_{page}"),
        ("dandadan", "{category}/{manga}/{volume:?v/ />02}c{chapter:>03}{chapter_minor:?//}{title:?: //}", "{manga}_c{chapter:>03}{chapter_minor:?//}_{page:>03}.{extension}", "{manga}_{chapter}{chapter_minor}_{page}"),
        ("myhentaigallery", "{category}/{gallery_id} {artist:?[/] /J, }{title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        ("imhentai", "{category}/{gallery_id} {title}", "{category}_{gallery_id}_{num:>03}.{extension}", "{gallery_id}_{num}"),
        // Continuation batch C21 (misc galleries/social)
        ("kabeuchi", "{category}/{twitter_user_id} {twitter_id}", "{id}_{num:>02}{title:?_//}.{extension}", "{id}_{num}"),
        ("girlsreleased", "{category}", "{filename}.{extension}", ""),
        ("picazor", "{category}/{user}", "{id}_{num:>03}.{extension}", "{id}_{num}"),
        ("furry34", "{category}", "{category}_{id}.{extension}", "{id}"),
        ("pictoa", "{category}/{album_id} {album_title}", "{id}.{extension}", "{id}"),
        ("issuu", "{category}/{document[username]}/{document[date]:%Y-%m-%d} {document[title]}", "{num:>03}.{extension}", "{document[publicationId]}_{num}"),
        ("wikiart", "{category}", "{id}_{title}.{extension}", "{id}"),
        ("seiga", "{category}", "{category}_{image_id}.{extension}", "{image_id}"),
        ("pillowfort", "{category}/{username}", "{post_id} {title|original_post[title]:?/ /}{num:>02}.{extension}", "{id}"),
        ("vanillarock", "{category}/{path}", "{num:>02}.{extension}", "{filename}"),
    ];
    for (category, dir, file, archive) in expected {
        assert_eq!(
            formats_for(category),
            ((*dir).to_string(), (*file).to_string(), (*archive).to_string()),
            "default output formats for {category}"
        );
    }
}

#[test]
fn golden_rendered_paths_for_adopted_modules() {
    type Row = (&'static str, Vec<(&'static str, &'static str)>, &'static str, &'static str, &'static str);
    let rows: Vec<Row> = vec![
        ("twitter", vec![("category", "twitter"), ("user", r#"{"name":"alice"}"#), ("tweet_id", "123"), ("retweet_id", "0"), ("num", "1"), ("extension", "jpg")], "twitter/alice", "123_1.jpg", "123_0_1"),
        ("instagram", vec![("category", "instagram"), ("username", "alice"), ("media_id", "456"), ("extension", "jpg")], "instagram/alice", "456.jpg", "456"),
        ("instagram", vec![("category", "instagram"), ("username", "alice"), ("media_id", "456"), ("sidecar_media_id", "789"), ("extension", "jpg")], "instagram/alice", "789_456.jpg", "456"),
        ("pixiv", vec![("category", "pixiv"), ("user", r#"{"id":"55","account":"artist"}"#), ("id", "100"), ("num", "0"), ("suffix", ""), ("extension", "jpg")], "pixiv/55 artist", "100_p0.jpg", "100.jpg"),
        ("pixiv-novel", vec![("category", "pixiv-novel"), ("user", r#"{"id":"55","account":"artist"}"#), ("id", "9"), ("num", "0"), ("suffix", ""), ("extension", "txt")], "pixiv-novel/55 artist", "9_p0.txt", "9.txt"),
        ("tumblr", vec![("category", "tumblr"), ("blog_name", "alice"), ("id", "9"), ("num", "1"), ("extension", "jpg")], "tumblr/alice", "tumblr_alice_9_01.jpg", "9_1"),
        ("reddit", vec![("category", "reddit"), ("subreddit", "pics"), ("id", "abc"), ("num", "0"), ("title", "Hello"), ("link_title", "Hello"), ("filename", "abc"), ("extension", "jpg")], "reddit/pics", "abc Hello.jpg", "abc"),
        ("tiktok", vec![("category", "tiktok"), ("user", "alice"), ("id", "123"), ("num", "0"), ("title", "Hi"), ("file_id", ""), ("extension", "mp4")], "tiktok/alice", "123 Hi.mp4", "123_0_"),
        ("bluesky", vec![("category", "bluesky"), ("author", r#"{"handle":"alice.bsky.social"}"#), ("createdAt", "2026-12-17T00:00:00Z"), ("post_id", "p1"), ("num", "1"), ("filename", "cid"), ("extension", "jpg")], "bluesky/alice.bsky.social", "2026-12-17T00:00:00_p1_1.jpg", "cid"),
        ("mastodon", vec![("category", "mastodon"), ("instance", "mastodon.social"), ("account", r#"{"username":"alice"}"#), ("id", "42"), ("media", r#"{"id":"m1"}"#), ("extension", "jpg")], "mastodon/mastodon.social/alice", "mastodon_42_m1.jpg", "m1"),
        ("misskey", vec![("category", "misskey"), ("instance", "misskey.io"), ("user", r#"{"username":"alice"}"#), ("id", "n1"), ("file", r#"{"id":"f1"}"#), ("extension", "png")], "misskey/misskey.io/alice", "misskey_n1_f1.png", "n1_f1"),
        ("patreon", vec![("category", "patreon"), ("creator", r#"{"full_name":"Alice"}"#), ("id", "42"), ("title", "Post"), ("num", "1"), ("extension", "jpg")], "patreon/Alice", "42_Post_01.jpg", "42_1"),
        ("kemono", vec![("category", "kemono"), ("service", "patreon"), ("user", "42"), ("id", "7"), ("title", "Post"), ("filename", "art"), ("num", "1"), ("extension", "jpg")], "kemono/patreon/42", "7_Post_01_art.jpg", "patreon_42_7_1"),
        ("facebook", vec![("category", "facebook"), ("username", "alice"), ("title", "Album"), ("set_id", ""), ("id", "55"), ("extension", "jpg")], "facebook/alice/Album", "55.jpg", "55.jpg"),
        ("deviantart", vec![("category", "deviantart"), ("username", "Alice"), ("_username", "alice"), ("index", "123"), ("title", "Art"), ("extension", "jpg")], "deviantart/Alice", "deviantart_123_Art.jpg", "g_alice_123.jpg"),
        ("flickr", vec![("category", "flickr"), ("user", r#"{"username":"alice"}"#), ("id", "42"), ("extension", "jpg")], "flickr/alice", "flickr_42.jpg", "42"),
        ("artstation", vec![("category", "artstation"), ("userinfo", r#"{"username":"alice"}"#), ("id", "hash"), ("asset", r#"{"id":"55"}"#), ("title", "Art"), ("extension", "jpg")], "artstation/alice", "artstation_hash_55_Art.jpg", "55"),
        ("civitai", vec![("category", "civitai"), ("user", r#"{"username":"alice"}"#), ("file", r#"{"id":"7","uuid":"u1"}"#), ("extension", "png")], "civitai/alice/images", "7.png", "u1"),
        ("danbooru", vec![("category", "danbooru"), ("search_tags", "wolf"), ("id", "7"), ("filename", "bb"), ("extension", "jpg")], "danbooru/wolf", "danbooru_7_bb.jpg", "7"),
        ("fanbox", vec![("category", "fanbox"), ("creatorId", "55"), ("id", "42"), ("num", "1"), ("extension", "jpg")], "fanbox/55", "42_1.jpg", "42_1"),
        ("xenforo", vec![("category", "xenforo"), ("thread", r#"{"section":"forum","title":"Topic","id":"9"}"#), ("post", r#"{"id":"77"}"#), ("id", "5"), ("num", "1"), ("filename", "img"), ("type", "inline"), ("extension", "jpg")], "xenforo/forum/Topic (9)", "77_01_5_img.jpg", "77/i5_img"),
        ("mangadex", vec![("category", "mangadex"), ("manga", "Manga"), ("volume", "0"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", ""), ("page", "1"), ("chapter_id", "cid"), ("extension", "jpg")], "mangadex/Manga/c012.5", "Manga_c012.5_001.jpg", "cid_1"),
        ("steamgriddb", vec![("category", "steamgriddb"), ("subcategory", "grids"), ("game", r#"{"id":"400"}"#), ("id", "3001"), ("num", "1"), ("filename", "abc"), ("extension", "png")], "steamgriddb/grids/400", "400_3001_01.png", "abc"),
        ("nitter", vec![("category", "nitter"), ("user", r#"{"name":"alice"}"#), ("tweet_id", "99"), ("num", "1"), ("extension", "jpg")], "nitter/alice", "99_1.jpg", "99_1"),
        ("unsplash", vec![("category", "unsplash"), ("user", r#"{"username":"alice"}"#), ("id", "abc"), ("extension", "jpg")], "unsplash/alice", "abc.jpg", "abc"),
        ("vsco", vec![("category", "vsco"), ("user", "alice"), ("id", "abc"), ("extension", "jpg")], "vsco/alice", "abc.jpg", "abc"),
        ("tenor", vec![("category", "tenor"), ("id", "123"), ("title", "Cat"), ("extension", "gif")], "tenor", "123 Cat.gif", "123"),
        ("zerochan", vec![("category", "zerochan"), ("search_tags", "wolf"), ("id", "55"), ("extension", "jpg")], "zerochan/wolf", "55.jpg", "55"),
        ("sizebooru", vec![("category", "sizebooru"), ("id", "55"), ("extension", "jpg")], "sizebooru", "55.jpg", "55"),
        ("philomena", vec![("category", "derpibooru"), ("search_tags", "safe"), ("id", "7"), ("filename", "derpibooru_7"), ("extension", "png")], "derpibooru/safe", "derpibooru_7.png", "7"),
        ("paheal", vec![("category", "paheal"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "png")], "paheal/wolf", "paheal_7_abc.png", "7"),
        ("rule34xyz", vec![("category", "rule34xyz"), ("search_tags", "wolf"), ("id", "7"), ("extension", "jpg")], "rule34xyz/wolf", "rule34xyz_7.jpg", "7"),
        ("wallhaven", vec![("category", "wallhaven"), ("id", "7"), ("resolution", "1920x1080"), ("extension", "png")], "wallhaven", "wallhaven_7_1920x1080.png", "7"),
        ("ao3", vec![("category", "ao3"), ("author", "Alice"), ("id", "123"), ("title", "Story"), ("extension", "html")], "ao3/Alice", "123 Story.html", "123.html"),
        ("postmill", vec![("category", "postmill"), ("instance", "forum.example"), ("forum", "general"), ("id", "9"), ("title", "Hello"), ("filename", "img"), ("extension", "jpg")], "postmill/forum.example/general", "9_Hello.jpg", "img"),
        ("foolslide", vec![("category", "foolslide"), ("manga", "M"), ("chapter_string", "c1"), ("chapter", "12"), ("chapter_minor", ""), ("page", "1"), ("id", "cid"), ("extension", "jpg")], "foolslide/M/c1", "M_c012_001.jpg", "cid"),
        ("mangafire", vec![("category", "mangafire"), ("manga", "M"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "1"), ("manga_id", "mid"), ("chapter_id", "cid"), ("extension", "jpg")], "mangafire/M/c005", "M_c005_001.jpg", "mid_cid_1"),
        ("webtoons", vec![("category", "webtoons"), ("comic", "C"), ("episode_no", "5"), ("num", "1"), ("type", ""), ("title_no", "7"), ("extension", "jpg")], "webtoons/C", "5-01.jpg", "7_5_1"),
        ("poipiku", vec![("category", "poipiku"), ("user_id", "42"), ("user_name", "Alice"), ("post_id", "99"), ("num", "1"), ("extension", "png")], "poipiku/42 Alice", "99_1.png", "99_1"),
        ("itaku", vec![("category", "itaku"), ("owner_username", "alice"), ("id", "55"), ("title", "Art"), ("extension", "jpg")], "itaku/alice", "55 Art.jpg", "55"),
        ("skeb", vec![("category", "skeb"), ("creator", r#"{"screen_name":"alice"}"#), ("post_num", "42"), ("file_id", "f1"), ("_file_id", "f2"), ("content_category", "preview"), ("extension", "png")], "skeb/alice", "42_f1.png", "42_f2_preview"),
        ("booth", vec![("category", "booth"), ("shop", r#"{"name":"AliceShop"}"#), ("id", "123"), ("name", "Item"), ("num", "1"), ("filename", "img"), ("extension", "jpg")], "booth/AliceShop/123 Item", "01 img.jpg", "123_img"),
        ("xfolio", vec![("category", "xfolio"), ("creator_slug", "alice"), ("work_id", "87495"), ("image_id", "555"), ("extension", "jpg")], "xfolio/alice/87495", "87495_555.jpg", "87495_555"),
        ("gelbooru", vec![("category", "gelbooru"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "gelbooru/wolf", "gelbooru_7_abc.jpg", "t_wolf_7"),
        ("gelbooru_v01", vec![("category", "gelbooru_v01"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "gelbooru_v01/wolf", "gelbooru_v01_7_abc.jpg", "t_wolf_7"),
        ("safebooru", vec![("category", "safebooru"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "safebooru/wolf", "safebooru_7_abc.jpg", "t_wolf_7"),
        ("moebooru", vec![("category", "moebooru"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "moebooru/wolf", "moebooru_7_abc.jpg", "t_wolf_7"),
        ("moebooru", vec![("category", "moebooru"), ("pool", "95"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/pool/{pool}"), ("_archive_format", "p_{pool}_{id}")], "moebooru/pool/95", "moebooru_7_abc.jpg", "p_95_7"),
        ("sankaku", vec![("category", "sankaku"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "sankaku/wolf", "sankaku_7_abc.jpg", "t_wolf_7"),
        ("sankaku", vec![("category", "sankaku"), ("pool", r#"{"id":"123","name_en":"Pool Name"}"#), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/pool/{pool[id]} {pool[name_en]}"), ("_archive_format", "p_{pool[id]}_{id}")], "sankaku/pool/123 Pool Name", "sankaku_7_abc.jpg", "p_123_7"),
        ("realbooru", vec![("category", "realbooru"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "realbooru/wolf", "realbooru_7_abc.jpg", "t_wolf_7"),
        ("scatbooru", vec![("category", "scatbooru"), ("search_tags", "wolf"), ("id", "7"), ("md5", "abc"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "scatbooru/wolf", "scatbooru_7_abc.jpg", "t_wolf_7"),
        ("twibooru", vec![("category", "twibooru"), ("search_tags", "wolf"), ("id", "7"), ("filename", "art"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}")], "twibooru/wolf", "7_art.jpg", "7"),
        ("sankakucomplex", vec![("category", "sankakucomplex"), ("date", "2019-05-11T00:00:00Z"), ("title", "News"), ("filename", "img"), ("extension", "jpg")], "sankakucomplex/2019-05-11 News", "img.jpg", "20190511_img"),
        ("furaffinity", vec![("category", "furaffinity"), ("user", "Alice"), ("id", "555"), ("title", "Wolf Art"), ("extension", "png")], "furaffinity/alice", "555 Wolf Art.png", "555"),
        ("inkbunny", vec![("category", "inkbunny"), ("username", "Alice"), ("submission_id", "10"), ("file_id", "20"), ("title", "Art"), ("extension", "png")], "inkbunny/alice", "10 20 Art.png", "20"),
        ("newgrounds", vec![("category", "newgrounds"), ("artist", "tomfulp"), ("_index", "94"), ("_type", "i"), ("title", "Ryu"), ("extension", "gif")], "newgrounds/tomfulp", "newgrounds_94_Ryu.gif", "i94"),
        ("aryion", vec![("category", "aryion"), ("user", "Alice"), ("path", "gallery/Alice"), ("id", "42"), ("title", "Art"), ("extension", "jpg")], "aryion/alice/gallery/Alice", "42 Art.jpg", "42"),
        ("iwara", vec![("category", "iwara"), ("user", r#"{"name":"Alice","username":"alice"}"#), ("date", "2026-01-01"), ("id", "img1"), ("title", "Hat"), ("filename", "file1"), ("extension", "jpg"), ("type", "image"), ("file_id", "f1")], "iwara/Alice", "2026-01-01 img1 Hat file1.jpg", "image Alice img1 f1"),
        ("weasyl", vec![("category", "weasyl"), ("owner_login", "alice"), ("submitid", "5555"), ("title", "Forest Dragon"), ("extension", "png")], "weasyl/alice", "5555 Forest Dragon.png", "5555"),
        ("weasyl", vec![("category", "weasyl"), ("owner_login", "alice"), ("journalid", "777"), ("title", "Notes"), ("extension", "jpg"), ("_filename_format", "{journalid} {title}.{extension}"), ("_archive_format", "{journalid}")], "weasyl/alice", "777 Notes.jpg", "777"),
        ("manganelo", vec![("category", "manganelo"), ("manga", "Manga"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "manganelo/Manga/c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("mangafreak", vec![("category", "mangafreak"), ("manga", "Manga"), ("chapter", "1"), ("chapter_minor", "a"), ("page", "3"), ("extension", "jpg")], "mangafreak/Manga/c001a", "Manga_c001a_003.jpg", "Manga_1a_3"),
        ("mangahere", vec![("category", "mangahere"), ("manga", "Manga"), ("volume", "2"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "mangahere/Manga/v02 c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("mangapark", vec![("category", "mangapark"), ("manga", "Manga"), ("volume", "0"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "mangapark/Manga/c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("mangaread", vec![("category", "mangaread"), ("manga", "Manga"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "mangaread/Manga/c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("mangataro", vec![("category", "mangataro"), ("manga", "Manga"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "mangataro/Manga/c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("mangatown", vec![("category", "mangatown"), ("manga", "Manga"), ("chapter", "5"), ("chapter_minor", ""), ("page", "1"), ("extension", "jpg")], "mangatown/Manga/c005", "Manga_c005_001.jpg", "Manga_5_1"),
        ("comick", vec![("category", "comick"), ("manga", "Manga"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("chapter_hid", "hid1"), ("extension", "jpg")], "comick/Manga/c012.5: Title", "Manga_c012.5_003.jpg", "hid1_3"),
        ("comick", vec![("category", "comick"), ("manga", "Manga"), ("volume", "1"), ("lang", "en"), ("id", "cov1"), ("extension", "jpg"), ("_directory_format", "{category}/{manga}/Covers"), ("_filename_format", "{volume:>02}_{lang}.{extension}"), ("_archive_format", "c_{id}")], "comick/Manga/Covers", "01_en.jpg", "c_cov1"),
        ("dynastyscans", vec![("category", "dynastyscans"), ("manga", "Manga"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "dynastyscans/Manga/c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("dynastyscans", vec![("category", "dynastyscans"), ("image_id", "55"), ("extension", "jpg"), ("_directory_format", "{category}/Images"), ("_filename_format", "{image_id}.{extension}"), ("_archive_format", "i_{image_id}")], "dynastyscans/Images", "55.jpg", "i_55"),
        ("mangoxo", vec![("category", "mangoxo"), ("channel", r#"{"name":"Chan"}"#), ("album", r#"{"id":"alb1","name":"Album"}"#), ("album_id", "alb1"), ("num", "3"), ("extension", "jpg")], "mangoxo/Chan/Album", "alb1_003.jpg", "alb1_3"),
        ("imgur", vec![("category", "imgur"), ("id", "abc"), ("title", "My Title"), ("extension", "jpg")], "imgur", "imgur_abc_My Title.jpg", "abc"),
        ("imgur", vec![("category", "imgur"), ("album", r#"{"id":"alb1","title":"Album"}"#), ("id", "img1"), ("num", "2"), ("extension", "jpg"), ("_directory_format", "{category}/{album[id]}{album[title]:? - //}"), ("_filename_format", "{category}_{album[id]}_{num:>03}_{id}.{extension}"), ("_archive_format", "{album[id]}_{id}")], "imgur/alb1 - Album", "imgur_alb1_002_img1.jpg", "alb1_img1"),
        ("pixeldrain", vec![("category", "pixeldrain"), ("filename", "photo"), ("id", "fid1"), ("extension", "jpg")], "pixeldrain", "photo (fid1).jpg", "fid1"),
        ("pixeldrain", vec![("category", "pixeldrain"), ("album", r#"{"id":"list1","title":"Album","date":"2026-01-02"}"#), ("num", "3"), ("filename", "photo"), ("id", "fid1"), ("extension", "jpg"), ("_directory_format", "{category}/{album[date]:%Y-%m-%d} {album[title]} ({album[id]})"), ("_filename_format", "{num:>03} {filename[:230]} ({id}).{extension}")], "pixeldrain/2026-01-02 Album (list1)", "003 photo (fid1).jpg", "fid1"),
        ("pixeldrain", vec![("category", "pixeldrain"), ("path", "/folder/sub"), ("num", "2"), ("filename", "photo"), ("extension", "jpg"), ("_filename_format", "{filename[:230]}.{extension}"), ("_archive_format", "{path}_{num}")], "pixeldrain", "photo.jpg", "/folder/sub_2"),
        ("gofile", vec![("category", "gofile"), ("name", "Folder"), ("code", "abc123"), ("filename", "file"), ("extension", "txt"), ("id", "f1")], "gofile/Folder (abc123)", "file.txt", "f1"),
        ("bunkr", vec![("category", "bunkr"), ("filename", "file"), ("extension", "jpg"), ("id", "slug1")], "bunkr", "file.jpg", "slug1"),
        ("chevereto", vec![("category", "chevereto"), ("user", "alice"), ("album", "myalbum"), ("filename", "img"), ("extension", "jpg"), ("id", "i1")], "chevereto/alice/myalbum", "img.jpg", "i1"),
        ("imagechest", vec![("category", "imagechest"), ("gallery_id", "g1"), ("title", "My Gallery"), ("num", "2"), ("extension", "jpg")], "imagechest/g1 My Gallery", "imagechest_g1_002.jpg", "g1_2"),
        ("boosty", vec![("category", "boosty"), ("user", r#"{"blogUrl":"alice","id":"42"}"#), ("post", r#"{"date":"2026-01-02T00:00:00Z","int_id":"777"}"#), ("file", r#"{"id":"f1"}"#), ("num", "1"), ("extension", "jpg")], "boosty/alice (42)/2026-01-02 777", "01 f1.jpg", "f1"),
        ("cien", vec![("category", "cien"), ("author", r#"{"name":"Alice","id":"123"}"#), ("post_id", "4567"), ("name", "My Article"), ("num", "2"), ("filename", "img1"), ("extension", "jpg")], "cien/Alice/4567 My Article", "02 img1.jpg", "4567_2"),
        ("fantia", vec![("category", "fantia"), ("fanclub_id", "6939"), ("post_id", "111"), ("file_id", "222"), ("extension", "jpg")], "fantia/6939", "111_222.jpg", "111_222"),
        ("subscribestar", vec![("category", "subscribestar"), ("author_name", "Alice"), ("post_id", "p1"), ("id", "f1"), ("extension", "jpg")], "subscribestar/Alice", "p1_f1.jpg", "f1"),
        ("catbox", vec![("category", "catbox"), ("album_name", "Album"), ("album_id", "alb1"), ("filename", "file"), ("extension", "jpg")], "catbox/Album (alb1)", "file.jpg", "alb1_file"),
        ("catbox", vec![("category", "catbox"), ("filename", "doc"), ("extension", "txt"), ("_directory_format", "{category}"), ("_archive_format", "{filename}")], "catbox", "doc.txt", "doc"),
        ("imagebam", vec![("category", "imagebam"), ("title", "Gallery"), ("gallery_key", "G1"), ("num", "2"), ("filename", "photo"), ("image_key", "M1"), ("extension", "jpg")], "imagebam/Gallery G1", "002 photo.jpg", "G1_M1"),
        ("imagebam", vec![("category", "imagebam"), ("filename", "photo"), ("image_key", "M2"), ("extension", "jpg"), ("_directory_format", "{category}"), ("_filename_format", "{filename}.{extension}"), ("_archive_format", "{image_key}")], "imagebam", "photo.jpg", "M2"),
        ("imagefap", vec![("category", "imagefap"), ("gallery_id", "123"), ("title", "Sunset"), ("num", "5"), ("filename", "999"), ("image_id", "999"), ("extension", "jpg")], "imagefap/123 Sunset", "imagefap_123_0005_999.jpg", "123_999"),
        ("imagefap", vec![("category", "imagefap"), ("gallery_id", "123"), ("title", "Sunset"), ("filename", "abc"), ("image_id", "999"), ("extension", "jpg")], "imagefap/123 Sunset", "imagefap_123_abc.jpg", "123_999"),
        ("imgbb", vec![("category", "imgbb"), ("user", r#"{"id":"u1","name":"Alice"}"#), ("album", r#"{"id":"a1","title":"Album"}"#), ("title", "Photo"), ("id", "img1"), ("extension", "jpg")], "imgbb/Alice (u1)/Album (a1)", "Photo (img1).jpg", "u1 img1"),
        ("imgbb", vec![("category", "imgbb"), ("user", r#"{"id":"u1","name":"Alice"}"#), ("title", "Photo"), ("id", "img1"), ("extension", "jpg"), ("_directory_format", "{category}/{user[name]} ({user[id]})")], "imgbb/Alice (u1)", "Photo (img1).jpg", "u1 img1"),
        ("imgbb", vec![("category", "imgbb"), ("user", r#"{"id":"u1","name":"Alice"}"#), ("title", "Photo"), ("id", "img1"), ("extension", "jpg"), ("_directory_format", "{category}/{user[name]:?//}{user[id]:? (/)/}")], "imgbb/Alice (u1)", "Photo (img1).jpg", "u1 img1"),
        ("imgbox", vec![("category", "imgbox"), ("title", "Trip"), ("gallery_key", "g12345abcde"), ("image_key", "1234abcd"), ("num", "1"), ("filename", "photo_one"), ("extension", "png")], "imgbox/Trip - g12345abcde", "001-photo_one.png", "g12345abcde_1234abcd"),
        ("imgbox", vec![("category", "imgbox"), ("image_key", "1234abcd"), ("filename", "photo_one"), ("extension", "png"), ("_directory_format", "{category}"), ("_filename_format", "{filename}.{extension}"), ("_archive_format", "{image_key}")], "imgbox", "photo_one.png", "1234abcd"),
        ("lensdump", vec![("category", "lensdump"), ("gallery_id", "alb1"), ("title", "Album"), ("num", "3"), ("extension", "png")], "lensdump/alb1 Album", "lensdump_alb1_003.png", "alb1_3"),
        ("lensdump", vec![("category", "lensdump"), ("id", "key1"), ("title", "My Pic"), ("extension", "webp"), ("_directory_format", "{category}"), ("_filename_format", "{category}_{id}{title:?_//}.{extension}"), ("_archive_format", "{id}")], "lensdump", "lensdump_key1_My Pic.webp", "key1"),
        ("telegraph", vec![("category", "telegraph"), ("slug", "Post-01-01"), ("num_formatted", "01"), ("filename", "abc"), ("extension", "png"), ("num", "1")], "telegraph/Post-01-01", "01_abc.png", "Post-01-01_1"),
        ("soundgasm", vec![("category", "soundgasm"), ("user", "alice"), ("slug", "my-track"), ("title", "Rainy"), ("extension", "m4a")], "soundgasm/alice", "Rainy.m4a", "alice_my-track"),
        ("whyp", vec![("category", "whyp"), ("id", "123"), ("title", "Demo"), ("extension", "flac"), ("user", r#"{"id":"77","username":"alice"}"#)], "whyp/alice (77)", "123 Demo.flac", "123"),
        ("webmshare", vec![("category", "webmshare"), ("id", "abc123"), ("title", "Funny"), ("extension", "webm")], "webmshare", "abc123 Funny.webm", "abc123"),
        ("webmshare", vec![("category", "webmshare"), ("id", "abc123"), ("title", ""), ("extension", "webm")], "webmshare", "abc123.webm", "abc123"),
        ("mixdrop", vec![("category", "mixdrop"), ("title", "Sample Video"), ("id", "abc123"), ("extension", "mp4")], "mixdrop", "Sample Video (abc123).mp4", "abc123"),
        ("uploadir", vec![("category", "uploadir"), ("filename", "Sample"), ("id", "AbC123"), ("extension", "pdf")], "uploadir", "Sample (AbC123).pdf", "AbC123"),
        ("audiochan", vec![("category", "audiochan"), ("user", r#"{"display_name":"Alice"}"#), ("title", "Rain Sounds"), ("slug", "rain-sounds"), ("extension", "flac"), ("audioFile", r#"{"id":"af_123"}"#)], "audiochan/Alice", "Rain Sounds (rain-sounds).flac", "af_123"),
        ("bbc", vec![("category", "bbc"), ("programme", "p084qtzs"), ("path", "BBC One/Drama"), ("title", "Title"), ("num", "1"), ("extension", "jpg")], "bbc/BBC One/Drama", "01.jpg", "p084qtzs_1"),
        ("blogger", vec![("category", "blogger"), ("blog", r#"{"name":"My Blog"}"#), ("post", r#"{"id":"p1","date":"2024-05-06T00:00:00Z","title":"Post Title"}"#), ("num", "2"), ("extension", "jpg")], "blogger/My Blog/2024-05-06 Post Title", "002.jpg", "p1_2"),
        ("hatenablog", vec![("category", "hatenablog"), ("domain", "foo.hatenablog.com"), ("entry", "abc"), ("num", "2"), ("filename", "img1"), ("extension", "jpg")], "hatenablog/foo.hatenablog.com", "hatenablog_foo.hatenablog.com_abc_02.jpg", "img1"),
        ("livedoor", vec![("category", "livedoor"), ("post", r#"{"id":"9988","title":"First & Best","user":"demo"}"#), ("num", "2"), ("hash", "abcd1234"), ("extension", "jpg")], "livedoor/demo", "9988_First & Best_02.jpg", "9988_abcd1234"),
        ("lofter", vec![("category", "lofter"), ("blog_name", "gengar563"), ("id", "1e82da8c_1c98dae1b"), ("num", "2"), ("extension", "jpg")], "lofter/gengar563", "1e82da8c_1c98dae1b_2.jpg", "1e82da8c_1c98dae1b_2"),
        ("pixnet", vec![("category", "pixnet"), ("id", "123"), ("blog", "alice"), ("extension", "jpg"), ("_directory_format", "{category}/{blog}"), ("_filename_format", "{id}.{extension}")], "pixnet/alice", "123.jpg", "123"),
        ("pixnet", vec![("category", "pixnet"), ("blog", "alice"), ("folder_id", "1405768"), ("folder_title", "Folder"), ("set_id", "654321"), ("set_title", "Trips"), ("id", "101"), ("num", "2"), ("extension", "jpg"), ("_directory_format", "{category}/{blog}/{folder_id} {folder_title}/{set_id} {set_title}")], "pixnet/alice/1405768 Folder/654321 Trips", "002_101.jpg", "101"),
        ("weibo", vec![("category", "weibo"), ("user", r#"{"screen_name":"Alice"}"#), ("status", r#"{"id":"4339748116375525"}"#), ("num", "2"), ("extension", "jpg")], "weibo/Alice", "4339748116375525_02.jpg", "4339748116375525_2"),
        ("weibo", vec![("category", "weibo"), ("user", r#"{"screen_name":"Alice"}"#), ("subalbum", r#"{"pic_title":"Album 1"}"#), ("pid", "p1"), ("filename", "p1"), ("extension", "jpg"), ("_directory_format", "{category}/{user[screen_name]}/Album/{subalbum[pic_title]|''}"), ("_filename_format", "{filename}.{extension}"), ("_archive_format", "{subalbum[pic_title]}_{pid}")], "weibo/Alice/Album/Album 1", "p1.jpg", "Album 1_p1"),
        ("erome", vec![("category", "erome"), ("user", "alice"), ("album_id", "A1"), ("title", "Album"), ("num", "2"), ("extension", "mp4")], "erome/alice", "A1 Album 02.mp4", "A1_2"),
        ("cyberdrop", vec![("category", "cyberdrop"), ("album_id", "alb1"), ("album_name", "Album"), ("num", "2"), ("filename", "file"), ("id", "f1"), ("extension", "jpg")], "cyberdrop/Album (alb1)", "file.jpg", "alb1_f1"),
        ("cyberdrop", vec![("category", "cyberdrop"), ("album_id", ""), ("album_name", ""), ("filename", "doc"), ("id", "f2"), ("extension", "mp4"), ("_directory_format", "{category}")], "cyberdrop", "doc.mp4", "_f2"),
        ("cyberfile", vec![("category", "cyberfile"), ("uploader", "Alice"), ("folder", "MyFolder"), ("filename", "archive_01"), ("extension", "zip")], "cyberfile/Alice/MyFolder", "archive_01.zip", ""),
        ("imagepond", vec![("category", "imagepond"), ("user", "alice"), ("album", "Album"), ("filename", "photo"), ("id", "abc"), ("extension", "webp")], "imagepond/alice/Album", "photo.webp", "abc"),
        ("imageshack", vec![("category", "imageshack"), ("owner", r#"{"username":"alice"}"#), ("date", "2024-05-06T00:00:00Z"), ("id", "p987"), ("title", "Sunset"), ("extension", "png")], "imageshack/alice", "2024-05-06 p987 - Sunset.png", "p987"),
        ("imageshack", vec![("category", "imageshack"), ("owner", r#"{"username":"alice"}"#), ("gallery", r#"{"id":"alb456","title":"Trip"}"#), ("date", "2024-05-06T00:00:00Z"), ("id", "p987"), ("title", "Sunset"), ("extension", "png"), ("_directory_format", "{category}/{owner[username]}/{gallery[title]} ({gallery[id]})"), ("_archive_format", "{gallery[id]}/{id}")], "imageshack/alice/Trip (alb456)", "2024-05-06 p987 - Sunset.png", "alb456/p987"),
        ("imgth", vec![("category", "imgth"), ("gallery_id", "37"), ("title", "Wallpaper"), ("num", "2"), ("extension", "jpg")], "imgth/37 Wallpaper", "imgth_37_002.jpg", "37_2"),
        ("imgpile", vec![("category", "imgpile"), ("post", r#"{"author":"alice","title":"My Set","id_slug":"AbCdEfG","id":"42"}"#), ("id", "1001"), ("filename", "a"), ("extension", "png")], "imgpile/alice/My Set (AbCdEfG)", "a.png", "AbCdEfG_1001"),
        ("koofr", vec![("category", "koofr"), ("post", r#"{"id":"p1","title":"Album"}"#), ("path", "folder/sub"), ("id", "id1"), ("hash", "deadbeefcafe0000"), ("num", "1"), ("filename", "photo"), ("extension", "jpg")], "koofr/Album (p1)/folder/sub", "001 photo (deadbeef).jpg", "p1_folder/sub_deadbeefcafe0000"),
        ("koofr", vec![("category", "koofr"), ("post", r#"{"id":"p1","title":"Album"}"#), ("path", "folder"), ("id", "id1"), ("hash", ""), ("num", "2"), ("filename", "photo"), ("extension", "jpg")], "koofr/Album (p1)/folder", "002 photo (id1).jpg", "p1_folder_id1"),
        ("e621", vec![("category", "e621"), ("id", "123"), ("filename", "abc123"), ("extension", "jpg")], "e621", "e621_123_abc123.jpg", ""),
        ("khinsider", vec![("category", "khinsider"), ("album", r#"{"name":"OST"}"#), ("filename", "01"), ("extension", "mp3")], "khinsider/OST", "01.mp3", "01.mp3"),
        ("wikimedia", vec![("category", "bulbapedia"), ("filename", "Link"), ("sha1", "abcdef1234567890"), ("extension", "png")], "bulbapedia", "Link (abcdef12).png", "abcdef1234567890"),
        ("wikimedia", vec![("category", "bulbapedia"), ("page", "File:Link.png"), ("filename", "Link"), ("sha1", "abcdef1234567890"), ("extension", "png"), ("_directory_format", "{category}/{page}")], "bulbapedia/File:Link.png", "Link (abcdef12).png", "abcdef1234567890"),
        ("itchio", vec![("category", "itchio"), ("user", r#"{"name":"Alice"}"#), ("game", r#"{"title":"My Game"}"#), ("id", "101"), ("extension", "zip")], "itchio/Alice", "My Game (101).zip", "101"),
        ("tapas", vec![("category", "tapas"), ("series", r#"{"title":"My Series"}"#), ("id", "12345"), ("title", "Ep 1"), ("num", "2"), ("extension", "jpg")], "tapas/My Series/12345 Ep 1", "02.jpg", "12345_2"),
        ("vk", vec![("category", "vk"), ("user", r#"{"id":"123"}"#), ("id", "999"), ("extension", "jpg")], "vk/123", "999.jpg", "123_999"),
        ("vk", vec![("category", "vk"), ("user", r#"{"id":"123","name":"Alice"}"#), ("id", "999"), ("extension", "jpg")], "vk/Alice", "999.jpg", "123_999"),
        ("vk", vec![("category", "vk"), ("user", r#"{"id":"123"}"#), ("wall", r#"{"id":"456"}"#), ("num", "2"), ("id", "999"), ("extension", "jpg"), ("_directory_format", "{category}/{user[id]}/wall"), ("_filename_format", "{wall[id]}_{num}.{extension}")], "vk/123/wall", "456_2.jpg", "123_999"),
        ("redgifs", vec![("category", "redgifs"), ("id", "abc"), ("gallery", ""), ("num", "0"), ("extension", "mp4")], "redgifs", "redgifs_abc.mp4", "abc"),
        ("redgifs", vec![("category", "redgifs"), ("id", "def"), ("gallery", "gal1234567890"), ("num", "1"), ("extension", "mp4")], "redgifs", "redgifs_gal12345678_01_def.mp4", "def"),
        ("redgifs", vec![("category", "redgifs"), ("userName", "alice"), ("id", "abc"), ("gallery", ""), ("num", "0"), ("extension", "mp4"), ("_directory_format", "{category}/{userName}")], "redgifs/alice", "redgifs_abc.mp4", "abc"),
        ("wikifeet", vec![("category", "wikifeet"), ("celebrity", "Chris Hemsworth"), ("celeb", "Chris_Hemsworth"), ("pid", "123"), ("type", "men"), ("extension", "jpg")], "wikifeet/Chris Hemsworth", "wikifeet_Chris_Hemsworth_123.jpg", "men_Chris_Hemsworth_123"),
        ("fapello", vec![("category", "fapello"), ("model", "alice"), ("id", "123"), ("type", "photo"), ("filename", "file"), ("extension", "jpg")], "fapello/alice", "alice_123.jpg", "photo_alice_123"),
        ("ahottie", vec![("category", "ahottie"), ("date", "2024-05-06T00:00:00Z"), ("title", "Album"), ("gallery_id", "g1"), ("num", "2"), ("filename", "img"), ("extension", "jpg")], "ahottie/2024-05-06 Album (g1)", "002.jpg", "g1_2_img"),
        ("cfake", vec![("category", "cfake"), ("type", "celebrity"), ("type_name", "Jane Doe"), ("type_id", "42"), ("id", "999"), ("extension", "jpg")], "cfake/celebrity/Jane Doe (42)", "cfake_Jane Doe_999.jpg", "999"),
        ("architizer", vec![("category", "architizer"), ("firm", "Firm"), ("title", "Project"), ("filename", "photo"), ("gid", "g1"), ("num", "3"), ("extension", "jpg")], "architizer/Firm/Project", "photo.jpg", "g1_3"),
        ("listal", vec![("category", "listal"), ("title", "Gallery"), ("id", "123"), ("filename", "photo"), ("extension", "jpg")], "listal/Gallery", "123_photo.jpg", "123/photo"),
        ("myportfolio", vec![("category", "myportfolio"), ("user", "andrew"), ("title", "Project"), ("num", "2"), ("filename", "photo"), ("extension", "jpg")], "myportfolio/andrew/Project", "02.jpg", "andrew_photo"),
        ("lightroom", vec![("category", "lightroom"), ("user", "user1"), ("title", "Album"), ("num", "12"), ("id", "asset1"), ("extension", "jpg")], "lightroom/user1/Album", "0012_asset1.jpg", "asset1"),
        ("desktopography", vec![("category", "desktopography"), ("filename", "wallpaper"), ("extension", "jpg")], "desktopography", "wallpaper.jpg", "wallpaper"),
        ("slideshare", vec![("category", "slideshare"), ("user", "alice"), ("presentation", "123"), ("num", "2"), ("extension", "jpg")], "slideshare/alice", "123-02.jpg", "123_2"),
        ("speakerdeck", vec![("category", "speakerdeck"), ("user", "alice"), ("presentation", "123"), ("num", "2"), ("extension", "jpg")], "speakerdeck/alice", "123-02.jpg", "123_2"),
        ("keenspot", vec![("category", "keenspot"), ("comic", "Comic"), ("filename", "strip1"), ("extension", "jpg")], "keenspot/Comic", "strip1.jpg", "Comic_strip1"),
        ("madokami", vec![("category", "madokami"), ("manga", "Manga"), ("chapter_id", "ch1"), ("filename", "file"), ("extension", "zip")], "madokami/Manga", "file.zip", "ch1"),
        ("nijie", vec![("category", "nijie"), ("user_id", "123"), ("image_id", "999"), ("num", "0"), ("extension", "jpg")], "nijie/123", "999_p0.jpg", "999_0"),
        ("nijie", vec![("category", "nijie"), ("user_id", "123"), ("image_id", "999"), ("num", "0"), ("extension", "jpg"), ("_directory_format", "{category}/bookmarks/{user_id}"), ("_archive_format", "f_{user_id}_{image_id}_{num}")], "nijie/bookmarks/123", "999_p0.jpg", "f_123_999_0"),
        ("everia", vec![("category", "everia"), ("title", "Post"), ("post_url", "https://example.com/post"), ("num", "2"), ("filename", "img"), ("extension", "jpg")], "everia/Post", "img.jpg", "https://example.com/post_2"),
        ("xasiat", vec![("category", "xasiat"), ("title", "Album"), ("album_url", "https://example.com/a"), ("num", "2"), ("filename", "img"), ("extension", "jpg")], "xasiat/Album", "img.jpg", "https://example.com/a_2"),
        ("yourlesbians", vec![("category", "yourlesbians"), ("title", "Album"), ("num", "2"), ("filename", "img"), ("extension", "jpg")], "yourlesbians/Album", "002 img.jpg", "Album/2"),
        ("comedywildlifephoto", vec![("category", "comedywildlifephoto"), ("section", "finalists"), ("title", "Title"), ("num", "2"), ("filename", "img"), ("extension", "jpg")], "comedywildlifephoto/finalists/Title", "002 img.jpg", "finalists/Title/2"),
        ("comicvine", vec![("category", "comicvine"), ("tag", "Batman"), ("filename", "img"), ("id", "999"), ("extension", "jpg")], "comicvine/Batman", "img.jpg", "999"),
        ("fapachi", vec![("category", "fapachi"), ("user", "ferxiita"), ("id", "0159"), ("filename", "file"), ("extension", "jpg")], "fapachi/ferxiita", "ferxiita_0159.jpg", "ferxiita_0159"),
        ("fitnakedgirls", vec![("category", "fitnakedgirls"), ("title", "Gallery"), ("gallery_id", "g1"), ("filename", "photo"), ("extension", "jpg")], "fitnakedgirls/Gallery", "photo.jpg", "g1_photo"),
        ("fitnakedgirls", vec![("category", "fitnakedgirls"), ("title", "Video"), ("video_id", "v1"), ("filename", "clip"), ("extension", "mp4"), ("_archive_format", "{video_id}_{filename}")], "fitnakedgirls/Video", "clip.mp4", "v1_clip"),
        ("fitnakedgirls", vec![("category", "fitnakedgirls"), ("title", "Blog"), ("post_id", "p1"), ("filename", "img"), ("extension", "jpg"), ("_archive_format", "{post_id}_{filename}")], "fitnakedgirls/Blog", "img.jpg", "p1_img"),
        ("girlswithmuscle", vec![("category", "girlswithmuscle"), ("model", "Model"), ("id", "123"), ("type", "image"), ("extension", "jpg")], "girlswithmuscle/Model", "Model_123.jpg", "image_Model_123"),
        ("nudostar", vec![("category", "nudostar"), ("gallery_id", "slug"), ("title", "Title"), ("num", "2"), ("extension", "jpg")], "nudostar/slug Title", "nudostar_slug_002.jpg", "slug_2"),
        ("ytdl", vec![("category", "ytdl"), ("subcategory", "default"), ("title", "Trailer"), ("id", "abc"), ("extractor_key", "YoutubeDL"), ("extension", "mp4")], "ytdl/default", "Trailer-abc.mp4", "YoutubeDL abc"),
        ("generic", vec![("category", "generic"), ("subcategory", "default"), ("path", "a/b"), ("filename", "img"), ("imageurl", "https://x/y.jpg"), ("extension", "jpg")], "generic/default/a/b", "img.jpg", "https://x/y.jpg"),
        ("picarto", vec![("category", "picarto"), ("channel", r#"{"name":"alice"}"#), ("id", "100"), ("title", "Portrait"), ("extension", "png")], "picarto/alice", "100 Portrait.png", "100"),
        ("piczel", vec![("category", "piczel"), ("user", r#"{"username":"alice"}"#), ("id", "99"), ("title", "Sketchbook"), ("num", "1"), ("extension", "png")], "piczel/alice", "piczel_99_Sketchbook_01.png", "99_1"),
        ("piczel", vec![("category", "piczel"), ("user", r#"{"username":"alice"}"#), ("folder", r#"{"id":"7","name":"Folder"}"#), ("id", "99"), ("title", "Sketchbook"), ("num", "1"), ("extension", "png"), ("_directory_format", "{category}/{user[username]}/{folder[name]}"), ("_archive_format", "f{folder[id]}_{id}_{num}")], "piczel/alice/Folder", "piczel_99_Sketchbook_01.png", "f7_99_1"),
        ("toyhouse", vec![("category", "toyhouse"), ("user", "alice"), ("filename", "img"), ("id", "123"), ("extension", "png")], "toyhouse/alice", "img.png", "123"),
        ("pexels", vec![("category", "pexels"), ("filename", "sunset"), ("id", "999"), ("extension", "jpg")], "pexels", "sunset.jpg", "999"),
        ("pexels", vec![("category", "pexels"), ("collection", "nature-a1b2c3"), ("filename", "photo"), ("id", "1"), ("extension", "jpg"), ("_directory_format", "{category}/Collections/{collection}")], "pexels/Collections/nature-a1b2c3", "photo.jpg", "1"),
        ("photovogue", vec![("category", "photovogue"), ("photographer", r#"{"id":"12345","name":"Jane Doe"}"#), ("id", "42"), ("title", "Autumn Light"), ("extension", "jpg")], "photovogue/12345 Jane Doe", "42 Autumn Light.jpg", "42"),
        ("foriio", vec![("category", "foriio"), ("author", r#"{"screen_name":"Alice","id":"42"}"#), ("date", "2024-05-06T00:00:00Z"), ("title", "Work"), ("work_id", "123"), ("num", "2"), ("file_id", "f1"), ("extension", "jpg")], "foriio/Alice (42)/2024-05-06 Work (123)", "02 f1.jpg", "123/f1/2"),
        ("arena", vec![("category", "arena"), ("user", r#"{"full_name":"Evan Collins","id":"12"}"#), ("channel", r#"{"title":"Cassette Futurism","id":"99"}"#), ("block", r#"{"id":"1001"}"#), ("num", "1"), ("extension", "pdf")], "arena/Evan Collins (12)/Cassette Futurism (99)", "001 1001.pdf", "99/1001"),
        ("wallpapercave", vec![("category", "wallpapercave"), ("filename", "wallpaper"), ("extension", "jpg")], "wallpapercave", "wallpaper.jpg", ""),
        ("okporn", vec![("category", "okporn"), ("gallery_id", "123"), ("title", "Album"), ("num", "2"), ("extension", "jpg")], "okporn/123 Album", "okporn_123_002.jpg", "123_2"),
        ("pornpics", vec![("category", "pornpics"), ("gallery_id", "123"), ("title", "Album"), ("num", "2"), ("extension", "jpg")], "pornpics/123 Album", "pornpics_123_002.jpg", "123_2"),
        ("fuskator", vec![("category", "fuskator"), ("gallery_id", "123"), ("title", "Album"), ("num", "2"), ("extension", "jpg")], "fuskator/123 Album", "fuskator_123_002.jpg", "123_2"),
        ("pornstarstube", vec![("category", "pornstarstube"), ("gallery_id", "123"), ("title", "Album"), ("num", "2"), ("extension", "jpg")], "pornstarstube/123 Album", "pornstarstube_123_002.jpg", "123_2"),
        ("hotleak", vec![("category", "hotleak"), ("creator", "model"), ("id", "123"), ("type", "photo"), ("filename", "model_123"), ("extension", "jpg")], "hotleak/model", "model_123.jpg", "photo_model_123"),
        ("leakgallery", vec![("category", "leakgallery"), ("creator", "model"), ("id", "123"), ("filename", "img"), ("extension", "jpg")], "leakgallery/model", "123_img.jpg", "model_123"),
        ("s3ndpics", vec![("category", "s3ndpics"), ("user", r#"{"username":"alice"}"#), ("date", "2024-05-06"), ("title", "My Post"), ("id", "abc"), ("num", "2"), ("extension", "jpg")], "s3ndpics/alice/2024-05-06 My Post (abc)", "02.jpg", "abc_2"),
        ("thefap", vec![("category", "thefap"), ("model_name", "Model"), ("model_id", "123"), ("model", "m"), ("num", "2"), ("filename", "img"), ("extension", "jpg")], "thefap/Model (123)", "m_002.jpg", "123_img"),
        ("noop", vec![("category", "noop"), ("filename", "file"), ("extension", "jpg")], "noop", "file.jpg", ""),
        ("directlink", vec![("category", "directlink"), ("domain", "example.com"), ("path", "a/b"), ("filename", "photo"), ("extension", "jpg")], "directlink", "example.com/a/b/photo.jpg", "example.com/a/b/photo.jpg"),
        ("recursive", vec![("category", "recursive"), ("filename", "file"), ("extension", "txt")], "recursive", "file.txt", ""),
        ("urlgalleries", vec![("category", "urlgalleries"), ("gallery_id", "123"), ("title", "Title"), ("num", "2"), ("extension", "jpg")], "urlgalleries/123 Title", "urlgalleries_123_002.jpg", "123_2"),
        ("sxypix", vec![("category", "sxypix"), ("gallery_id", "g1"), ("title", "Demo"), ("num", "2"), ("extension", "png")], "sxypix/g1 Demo", "sxypix_g1_002.png", "g1_2"),
        ("lexica", vec![("category", "lexica"), ("search_tags", "cats"), ("id", "img1"), ("filename", "img1"), ("extension", "jpg")], "lexica/cats", "img1.jpg", "img1"),
        ("tmohentai", vec![("category", "tmohentai"), ("title", "Demo"), ("gallery_id", "abc123"), ("num", "1"), ("extension", "webp")], "tmohentai/Demo (abc123)", "tmohentai_abc123_001.webp", "abc123_1"),
        ("hentaicosplays", vec![("category", "hentaicosplays"), ("site", "hentai-cosplay-xxx"), ("title", "Cosplay Set"), ("filename", "01"), ("extension", "jpg")], "hentai-cosplay-xxx/Cosplay Set", "01.jpg", "Cosplay Set_01"),
        ("senmanga", vec![("category", "senmanga"), ("manga", "Manga"), ("volume", "0"), ("chapter", "12"), ("chapter_minor", ""), ("title", ""), ("page", "3"), ("extension", "jpg")], "senmanga/Manga/c012", "Manga_c012_003.jpg", "Manga_12_3"),
        ("tcbscans", vec![("category", "tcbscans"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "1"), ("extension", "jpg")], "tcbscans/Manga/c005", "Manga_c005_001.jpg", "Manga_5_1"),
        ("kaliscan", vec![("category", "kaliscan"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "1"), ("extension", "jpg")], "kaliscan/Manga/c005", "Manga_c005_001.jpg", "Manga_5_1"),
        ("komikcast", vec![("category", "komikcast"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "1"), ("extension", "jpg")], "komikcast/Manga/c005", "Manga_c005_001.jpg", "Manga_5_1"),
        ("hiperdex", vec![("category", "hiperdex"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "1"), ("extension", "jpg")], "hiperdex/Manga/c005", "Manga_c005_001.jpg", "Manga_5_1"),
        ("mangafox", vec![("category", "mangafox"), ("manga", "Manga"), ("volume", "2"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", "Title"), ("page", "3"), ("extension", "jpg")], "mangafox/Manga/v02 c012.5: Title", "Manga_c012.5_003.jpg", "Manga_12.5_3"),
        ("weebcentral", vec![("category", "weebcentral"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "1"), ("extension", "jpg")], "weebcentral/Manga/c005", "Manga_c005_001.jpg", "Manga_5_1"),
        ("readcomiconline", vec![("category", "readcomiconline"), ("comic", "Comic"), ("issue", "1"), ("issue_id", "123"), ("page", "2"), ("extension", "jpg")], "readcomiconline/Comic/001", "Comic_001_002.jpg", "123_2"),
        ("eporner", vec![("category", "eporner"), ("gallery_id", "123"), ("title", "Album"), ("num", "2"), ("extension", "jpg")], "eporner/123 Album", "eporner_123_002.jpg", "123_2"),
        ("adultempire", vec![("category", "adultempire"), ("gallery_id", "123"), ("title", "Album"), ("num", "2"), ("extension", "jpg")], "adultempire/123 Album", "adultempire_123_002.jpg", "123_2"),
        ("xvideos", vec![("category", "xvideos"), ("user", r#"{"name":"alice"}"#), ("gallery", r#"{"id":"123","title":"Album"}"#), ("num", "2"), ("extension", "jpg")], "xvideos/alice/123 Album", "xvideos_123_002.jpg", "123_2"),
        ("xhamster", vec![("category", "xhamster"), ("user", r#"{"name":"alice"}"#), ("gallery", r#"{"id":"123","title":"Album"}"#), ("id", "p1"), ("num", "2"), ("extension", "jpg")], "xhamster/alice/123 Album", "002_p1.jpg", "p1"),
        ("fikfap", vec![("category", "fikfap"), ("author", r#"{"username":"alice"}"#), ("postId", "123"), ("label", "Clip"), ("extension", "mp4")], "fikfap/alice", "123 Clip.mp4", "123"),
        ("fikfap", vec![("category", "fikfap"), ("hashtag", "dance"), ("author", r#"{"username":"alice"}"#), ("postId", "123"), ("label", "Clip"), ("extension", "mp4"), ("_directory_format", "{category}/{hashtag}")], "fikfap/dance", "123 Clip.mp4", "123"),
        ("motherless", vec![("category", "motherless"), ("id", "abc"), ("title", "Title"), ("extension", "jpg")], "motherless", "abc Title.jpg", "abc"),
        ("motherless", vec![("category", "motherless"), ("uploader", "alice"), ("gallery_id", "G1"), ("gallery_title", "Gallery"), ("id", "abc"), ("title", "Title"), ("extension", "jpg"), ("_directory_format", "{category}/{uploader}/{gallery_id} {gallery_title}"), ("_archive_format", "{gallery_id}_{id}")], "motherless/alice/G1 Gallery", "abc Title.jpg", "G1_abc"),
        ("warosu", vec![("category", "warosu"), ("board", "jp"), ("thread", "123"), ("title", "Title"), ("tim", "456"), ("filename", "img"), ("extension", "jpg")], "warosu/jp/123 - Title", "456 img.jpg", "jp_123_456"),
        ("vichan", vec![("category", "vichan"), ("board", "a"), ("thread", "123"), ("title", "Title"), ("time", "1700000000"), ("num", "0"), ("filename", "img"), ("tim", "456"), ("extension", "jpg")], "vichan/a/123 Title", "1700000000 img.jpg", "a_123_456"),
        ("vichan", vec![("category", "vichan"), ("board", "a"), ("thread", "123"), ("title", "Title"), ("time", "1700000000"), ("num", "1"), ("filename", "img"), ("tim", "456"), ("extension", "jpg")], "vichan/a/123 Title", "1700000000-1 img.jpg", "a_123_456"),
        ("jschan", vec![("category", "94chan"), ("board", "a"), ("threadId", "123"), ("postId", "456"), ("subject", "Subject"), ("num", "0"), ("filename", "img"), ("extension", "jpg")], "94chan/a/123 Subject", "456 img.jpg", "a_456_0"),
        ("lynxchan", vec![("category", "endchan"), ("boardUri", "a"), ("threadId", "123"), ("postId", "456"), ("subject", "Subject"), ("num", "1"), ("filename", "img"), ("extension", "jpg")], "endchan/a/123 Subject", "456-1 img.jpg", "a_456_1"),
        ("foolfuuka", vec![("category", "archivedmoe"), ("board", r#"{"shortname":"a"}"#), ("timestamp_ms", "1700000000000"), ("filename_media", "img"), ("num", "100"), ("timestamp", "1700000000"), ("extension", "jpg")], "archivedmoe", "1700000000000 img.jpg", "a_100_1700000000"),
        ("foolfuuka", vec![("category", "archivedmoe"), ("board", r#"{"shortname":"a"}"#), ("thread_num", "123"), ("title", "Title"), ("timestamp_ms", "1700000000000"), ("filename_media", "img"), ("num", "100"), ("timestamp", "1700000000"), ("extension", "jpg"), ("_directory_format", "{category}/{board[shortname]}/{thread_num} {title|comment[:50]}")], "archivedmoe/a/123 Title", "1700000000000 img.jpg", "a_100_1700000000"),
        ("szurubooru", vec![("category", "bcbnsfw"), ("id", "7"), ("version", "3"), ("checksumMD5", "deadbeef"), ("extension", "jpg")], "bcbnsfw", "7_3_deadbeef.jpg", "7_3"),
        ("szurubooru", vec![("category", "bcbnsfw"), ("search_tags", "wolf"), ("id", "7"), ("version", "3"), ("checksumMD5", "deadbeef"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}_{version}")], "bcbnsfw/wolf", "7_3_deadbeef.jpg", "t_wolf_7_3"),
        ("rule34us", vec![("category", "rule34us"), ("id", "7"), ("md5", "abc"), ("extension", "jpg")], "rule34us", "rule34us_7_abc.jpg", "7"),
        ("rule34vault", vec![("category", "rule34vault"), ("id", "7"), ("extension", "jpg")], "rule34vault", "rule34vault_7.jpg", "7"),
        ("rule34vault", vec![("category", "rule34vault"), ("playlist_id", "99"), ("id", "7"), ("extension", "jpg"), ("_directory_format", "{category}/{playlist_id}"), ("_archive_format", "p_{playlist_id}_{id}")], "rule34vault/99", "rule34vault_7.jpg", "p_99_7"),
        ("rule34vault", vec![("category", "rule34vault"), ("search_tags", "wolf"), ("id", "7"), ("extension", "jpg"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "rule34vault/wolf", "rule34vault_7.jpg", "t_wolf_7"),
        ("hentaihere", vec![("category", "hentaihere"), ("manga", "Manga"), ("volume", "0"), ("chapter", "1"), ("chapter_minor", ""), ("title", "Title"), ("page", "2"), ("chapter_id", "99"), ("extension", "jpg")], "hentaihere/Manga/c001: Title", "Manga_c001_002.jpg", "99_2"),
        ("weebdex", vec![("category", "weebdex"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "3"), ("chapter_id", "cid1"), ("version", "2"), ("extension", "jpg")], "weebdex/Manga/c005", "Manga_c005_003.jpg", "cid1_2_3"),
        ("rawkuma", vec![("category", "rawkuma"), ("manga", "Manga"), ("volume", "0"), ("chapter", "5"), ("chapter_minor", ""), ("title", ""), ("page", "2"), ("chapter_id", "99"), ("extension", "jpg")], "rawkuma/Manga/c005", "Manga_c005_002.jpg", "99_2"),
        ("mangareader", vec![("category", "mangareader"), ("manga", "Manga"), ("volume", "0"), ("chapter", "12"), ("chapter_minor", ".5"), ("title", ""), ("page", "3"), ("manga_id", "123"), ("chapter_id", "cid"), ("extension", "jpg")], "mangareader/Manga/c012.5", "Manga_c012.5_003.jpg", "123_cid_3"),
        ("hentai2read", vec![("category", "hentai2read"), ("manga", "Manga"), ("volume", "0"), ("chapter", "1"), ("chapter_minor", ""), ("title", "Title"), ("page", "2"), ("chapter_id", "99"), ("extension", "jpg")], "hentai2read/Manga/c001: Title", "Manga_c001_002.jpg", "99_2"),
        ("dandadan", vec![("category", "dandadan"), ("manga", "Dandadan"), ("volume", "0"), ("chapter", "3"), ("chapter_minor", ""), ("title", ""), ("page", "2"), ("extension", "jpg")], "dandadan/Dandadan/c003", "Dandadan_c003_002.jpg", "Dandadan_3_2"),
        ("myhentaigallery", vec![("category", "myhentaigallery"), ("gallery_id", "123"), ("artist", "Alice"), ("title", "Title"), ("num", "2"), ("extension", "jpg")], "myhentaigallery/123 [Alice] Title", "myhentaigallery_123_002.jpg", "123_2"),
        ("imhentai", vec![("category", "imhentai"), ("gallery_id", "123"), ("title", "Title"), ("num", "2"), ("extension", "jpg")], "imhentai/123 Title", "imhentai_123_002.jpg", "123_2"),
        ("kabeuchi", vec![("category", "kabeuchi"), ("twitter_user_id", "u1"), ("twitter_id", "t1"), ("id", "p1"), ("num", "2"), ("title", "Title"), ("extension", "jpg")], "kabeuchi/u1 t1", "p1_02_Title.jpg", "p1_2"),
        ("girlsreleased", vec![("category", "girlsreleased"), ("filename", "file"), ("extension", "jpg")], "girlsreleased", "file.jpg", ""),
        ("picazor", vec![("category", "picazor"), ("user", "alice"), ("id", "123"), ("num", "2"), ("extension", "jpg")], "picazor/alice", "123_002.jpg", "123_2"),
        ("furry34", vec![("category", "furry34"), ("id", "123"), ("extension", "mp4")], "furry34", "furry34_123.mp4", "123"),
        ("furry34", vec![("category", "furry34"), ("playlist_id", "99"), ("id", "123"), ("extension", "mp4"), ("_directory_format", "{category}/{playlist_id}"), ("_archive_format", "p_{playlist_id}_{id}")], "furry34/99", "furry34_123.mp4", "p_99_123"),
        ("furry34", vec![("category", "furry34"), ("search_tags", "wolf"), ("id", "123"), ("extension", "mp4"), ("_directory_format", "{category}/{search_tags}"), ("_archive_format", "t_{search_tags}_{id}")], "furry34/wolf", "furry34_123.mp4", "t_wolf_123"),
        ("pictoa", vec![("category", "pictoa"), ("album_id", "1"), ("album_title", "Album"), ("id", "img1"), ("extension", "jpg")], "pictoa/1 Album", "img1.jpg", "img1"),
        ("issuu", vec![("category", "issuu"), ("document", r#"{"username":"alice","date":"2024-05-06T00:00:00Z","title":"Mag","publicationId":"pub1"}"#), ("num", "2"), ("extension", "jpg")], "issuu/alice/2024-05-06 Mag", "002.jpg", "pub1_2"),
        ("wikiart", vec![("category", "wikiart"), ("id", "1"), ("title", "Sunrise"), ("extension", "jpg")], "wikiart", "1_Sunrise.jpg", "1"),
        ("wikiart", vec![("category", "wikiart"), ("id", "1"), ("title", "Sunrise"), ("artist", r#"{"artistName":"Monet"}"#), ("extension", "jpg"), ("_directory_format", "{category}/{artist[artistName]}")], "wikiart/Monet", "1_Sunrise.jpg", "1"),
        ("wikiart", vec![("category", "wikiart"), ("id", "1"), ("title", "Sunrise"), ("group", "impressionism"), ("type", "landscape"), ("extension", "jpg"), ("_directory_format", "{category}/Artworks by {group!c}/{type}")], "wikiart/Artworks by Impressionism/landscape", "1_Sunrise.jpg", "1"),
        ("seiga", vec![("category", "seiga"), ("image_id", "123"), ("extension", "jpg")], "seiga", "seiga_123.jpg", "123"),
        ("pillowfort", vec![("category", "pillowfort"), ("username", "alice"), ("post_id", "123"), ("title", "My Title"), ("num", "1"), ("id", "f1"), ("extension", "jpg")], "pillowfort/alice", "123 My Title 01.jpg", "f1"),
        ("vanillarock", vec![("category", "vanillarock"), ("path", "post"), ("num", "2"), ("filename", "photo"), ("extension", "jpg")], "vanillarock/post", "02.jpg", "photo"),
    ];
    for (category, pairs, want_dir, want_file, want_archive) in rows {
        let (dir_fmt, file_fmt, archive_fmt) = formats_for(category);
        let values = fields(&pairs);
        let dir_fmt = values.get("_directory_format").cloned().unwrap_or(dir_fmt);
        let file_fmt = values.get("_filename_format").cloned().unwrap_or(file_fmt);
        let archive_fmt = values.get("_archive_format").cloned().unwrap_or(archive_fmt);
        assert_eq!(template::render(&dir_fmt, &values), want_dir, "directory golden {category}");
        assert_eq!(template::render(&file_fmt, &values), want_file, "filename golden {category}");
        assert_eq!(template::render(&archive_fmt, &values), want_archive, "archive golden {category}");
    }
}
