pub mod ao3;
pub mod arcalive;
pub mod arena;
pub mod artstation;
pub mod aryion;
pub mod behance;
pub mod bilibili;
pub mod blogger;
pub mod bluesky;
pub mod boosty;
pub mod booth;
pub mod bunkr;
pub mod catbox;
pub mod chan4;
pub mod chan8;
pub mod chevereto;
pub mod cien;
pub mod civitai;
pub mod comick;
pub mod cyberdrop;
pub mod danbooru;
pub mod deviantart;
pub mod directlink;
pub mod dynastyscans;
pub mod e621;
pub mod eightmuses;
pub mod erome;
pub mod facebook;
pub mod fanbox;
pub mod fansly;
pub mod fantia;
pub mod flickr;
pub mod foolfuuka;
pub mod foriio;
pub mod furaffinity;
pub mod furry34;
pub mod gelbooru;
pub mod gelbooru_v01;
pub mod generic;
pub mod gofile;
pub mod hatenablog;
pub mod hentai2read;
pub mod hentaicosplays;
pub mod hentaihere;
pub mod hiperdex;
pub mod imagebam;
pub mod imagechest;
pub mod imagefap;
pub mod imagehosts;
pub mod imagepond;
pub mod imageshack;
pub mod imgbb;
pub mod imgbox;
pub mod imgpile;
pub mod imgur;
pub mod imhentai;
pub mod inkbunny;
pub mod instagram;
pub mod issuu;
pub mod itaku;
pub mod itchio;
pub mod iwara;
pub mod joyreactor;
pub mod kabeuchi;
pub mod kaliscan;
pub mod kemono;
pub mod khinsider;
pub mod komikcast;
pub mod lensdump;
pub mod lexica;
pub mod livedoor;
pub mod lofter;
pub mod lolisafe;
pub mod luscious;
pub mod mangafire;
pub mod mangafox;
pub mod mangafreak;
pub mod mangahere;
pub mod mangadex;
pub mod manganelo;
pub mod mangapark;
pub mod mangaread;
pub mod mangareader;
pub mod mangataro;
pub mod mangatown;
pub mod mastodon;
pub mod misskey;
pub mod moebooru;
pub mod myhentaigallery;
pub mod naverblog;
pub mod naverwebtoon;
pub mod newgrounds;
pub mod nijie;
pub mod nitter;
pub mod nozomi;
pub mod paheal;
pub mod patreon;
pub mod pexels;
pub mod philomena;
pub mod photo35;
pub mod picarto;
pub mod piczel;
pub mod pillowfort;
pub mod pinterest;
pub mod pixeldrain;
pub mod pixiv;
pub mod pixnet;
pub mod plurk;
pub mod poipiku;
pub mod px500;
pub mod rawkuma;
pub mod readcomiconline;
pub mod realbooru;
pub mod reddit;
pub mod redgifs;
pub mod rule34us;
pub mod rule34vault;
pub mod rule34xyz;
pub mod sankaku;
pub mod scatbooru;
pub mod scrolller;
pub mod seiga;
pub mod senmanga;
pub mod shimmie2;
pub mod simplyhentai;
pub mod sizebooru;
pub mod skeb;
pub mod slideshare;
pub mod smugmug;
pub mod speakerdeck;
pub mod steamgriddb;
pub mod subscribestar;
pub mod sxypix;
pub mod szurubooru;
pub mod tapas;
pub mod tcbscans;
pub mod telegraph;
pub mod tenor;
pub mod thehentaiworld;
pub mod three_d_booru;
pub mod tiktok;
pub mod tmohentai;
pub mod toyhouse;
pub mod tumblr;
pub mod twibooru;
pub mod twitter;
pub mod unsplash;
pub mod vichan;
pub mod vk;
pub mod vsco;
pub mod wallhaven;
pub mod wallpapercave;
pub mod warosu;
pub mod weasyl;
pub mod webtoons;
pub mod weebcentral;
pub mod weebdex;
pub mod weibo;
pub mod wikiart;
pub mod wikimedia;
pub mod xenforo;
pub mod xfolio;
pub mod ytdl;
pub mod zerochan;

use anyhow::Result;
use async_trait::async_trait;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use url::Url;

use crate::config::RuntimeConfig;
use crate::http::Client;

#[derive(Debug, Clone)]
pub struct MediaItem {
    pub url: String,
    pub fields: BTreeMap<String, String>,
    pub referer: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Extraction {
    pub items: Vec<MediaItem>,
    /// URLs discovered while extracting (galleries, follow links, external
    /// sources). Processed after the current URL, de-duplicated by the app.
    pub queue: Vec<String>,
}

pub struct Ctx<'a> {
    pub client: &'a Client,
    pub config: &'a RuntimeConfig,
}

#[async_trait]
pub trait Extractor: Send + Sync {
    fn name(&self) -> &'static str;
    fn category(&self) -> &'static str;
    fn matches(&self, url: &Url) -> bool;
    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction>;

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }
}

fn registry() -> &'static Vec<Box<dyn Extractor>> {
    static REGISTRY: OnceLock<Vec<Box<dyn Extractor>>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        vec![
            Box::new(bluesky::BlueskyExtractor::default()),
            Box::new(e621::E621Extractor),
            Box::new(danbooru::DanbooruExtractor),
            Box::new(gelbooru::GelbooruExtractor),
            Box::new(scatbooru::ScatbooruExtractor),
            Box::new(gelbooru_v01::GelbooruV01Extractor),
            Box::new(three_d_booru::ThreeDBooruExtractor),
            Box::new(moebooru::MoebooruExtractor),
            Box::new(szurubooru::SzurubooruExtractor),
            Box::new(reddit::RedditExtractor),
            Box::new(tumblr::TumblrExtractor),
            Box::new(mangadex::MangadexExtractor),
            Box::new(xenforo::XenforoExtractor),
            Box::new(imagehosts::ImagehostExtractor),
            Box::new(realbooru::RealbooruExtractor),
            Box::new(chevereto::CheveretoExtractor),
            Box::new(sankaku::SankakuExtractor),
            Box::new(pixiv::PixivExtractor),
            Box::new(dynastyscans::DynastyscansExtractor),
            Box::new(comick::ComickExtractor),
            Box::new(bunkr::BunkrExtractor),
            Box::new(catbox::CatboxExtractor),
            Box::new(sizebooru::SizebooruExtractor),
            Box::new(twibooru::TwibooruExtractor),
            Box::new(misskey::MisskeyExtractor),
            Box::new(mastodon::MastodonExtractor),
            Box::new(manganelo::ManganeloExtractor),
            Box::new(twitter::TwitterExtractor),
            Box::new(instagram::InstagramExtractor),
            Box::new(tiktok::TiktokExtractor),
            Box::new(deviantart::DeviantartExtractor),
            Box::new(patreon::PatreonExtractor),
            Box::new(facebook::FacebookExtractor),
            Box::new(mangafire::MangafireExtractor),
            Box::new(mangafox::MangafoxExtractor),
            Box::new(mangahere::MangahereExtractor),
            Box::new(mangapark::MangaparkExtractor),
            Box::new(weebcentral::WeebcentralExtractor),
            Box::new(webtoons::WebtoonsExtractor),
            Box::new(fansly::FanslyExtractor),
            Box::new(kemono::KemonoExtractor),
            Box::new(fanbox::FanboxExtractor),
            Box::new(imgur::ImgurExtractor),
            Box::new(redgifs::RedgifsExtractor),
            Box::new(wallhaven::WallhavenExtractor),
            Box::new(artstation::ArtstationExtractor),
            Box::new(pixeldrain::PixeldrainExtractor),
            Box::new(chan4::Chan4Extractor),
            Box::new(erome::EromeExtractor),
            Box::new(skeb::SkebExtractor),
            Box::new(zerochan::ZerochanExtractor),
            Box::new(gofile::GofileExtractor),
            Box::new(fantia::FantiaExtractor),
            Box::new(subscribestar::SubscribestarExtractor),
            Box::new(newgrounds::NewgroundsExtractor),
            Box::new(pinterest::PinterestExtractor),
            Box::new(civitai::CivitaiExtractor),
            Box::new(unsplash::UnsplashExtractor),
            Box::new(pexels::PexelsExtractor),
            Box::new(inkbunny::InkbunnyExtractor),
            Box::new(tapas::TapasExtractor),
            Box::new(furaffinity::FuraffinityExtractor),
            Box::new(toyhouse::ToyhouseExtractor),
            Box::new(wikimedia::WikimediaExtractor),
            Box::new(boosty::BoostyExtractor),
            Box::new(cyberdrop::CyberdropExtractor),
            Box::new(rule34vault::Rule34vaultExtractor),
            Box::new(flickr::FlickrExtractor),
            Box::new(behance::BehanceExtractor),
            Box::new(px500::Px500Extractor),
            Box::new(vsco::VscoExtractor),
            Box::new(pillowfort::PillowfortExtractor),
            Box::new(weasyl::WeasylExtractor),
            Box::new(iwara::IwaraExtractor),
            Box::new(rule34xyz::Rule34xyzExtractor),
            Box::new(imhentai::ImhentaiExtractor),
            Box::new(mangareader::MangareaderExtractor),
            Box::new(imagechest::ImagechestExtractor),
            Box::new(imagefap::ImagefapExtractor),
            Box::new(paheal::PahealExtractor),
            Box::new(rule34us::Rule34usExtractor),
            Box::new(hentai2read::Hentai2readExtractor),
            Box::new(hentaihere::HentaihereExtractor),
            Box::new(komikcast::KomikcastExtractor),
            Box::new(mangatown::MangatownExtractor),
            Box::new(tmohentai::TmohentaiExtractor),
            Box::new(imagebam::ImagebamExtractor),
            Box::new(sxypix::SxypixExtractor),
            Box::new(imageshack::ImageshackExtractor),
            Box::new(imagepond::ImagepondExtractor),
            Box::new(senmanga::SenmangaExtractor),
            Box::new(mangaread::MangareadExtractor),
            Box::new(mangafreak::MangafreakExtractor),
            Box::new(hentaicosplays::HentaicosplaysExtractor),
            Box::new(myhentaigallery::MyhentaigalleryExtractor),
            Box::new(pixnet::PixnetExtractor),
            Box::new(smugmug::SmugmugExtractor),
            Box::new(aryion::AryionExtractor),
            Box::new(simplyhentai::SimplyhentaiExtractor),
            Box::new(thehentaiworld::ThehentaiworldExtractor),
            Box::new(mangataro::MangataroExtractor),
            Box::new(eightmuses::EightmusesExtractor),
            Box::new(imgbox::ImgboxExtractor),
            Box::new(imgbb::ImgbbExtractor),
            Box::new(luscious::LusciousExtractor),
            Box::new(nozomi::NozomiExtractor),
            Box::new(booth::BoothExtractor),
            Box::new(itaku::ItakuExtractor),
            Box::new(imgpile::ImgpileExtractor),
            Box::new(foriio::ForiioExtractor),
            Box::new(poipiku::PoipikuExtractor),
            Box::new(scrolller::ScrolllerExtractor),
            Box::new(weebdex::WeebdexExtractor),
            Box::new(tcbscans::TcbscansExtractor),
            Box::new(khinsider::KhinsiderExtractor),
            Box::new(seiga::SeigaExtractor),
            Box::new(xfolio::XfolioExtractor),
            Box::new(furry34::Furry34Extractor),
            Box::new(lexica::LexicaExtractor),
            Box::new(itchio::ItchioExtractor),
            Box::new(steamgriddb::SteamgriddbExtractor),
            Box::new(rawkuma::RawkumaExtractor),
            Box::new(kaliscan::KaliscanExtractor),
            Box::new(hiperdex::HiperdexExtractor),
            Box::new(bilibili::BilibiliExtractor),
            Box::new(cien::CienExtractor),
            Box::new(joyreactor::JoyreactorExtractor),
            Box::new(kabeuchi::KabeuchiExtractor),
            Box::new(arcalive::ArcaliveExtractor),
            Box::new(foolfuuka::FoolfuukaExtractor),
            Box::new(chan8::Chan8Extractor),
            Box::new(photo35::Photo35Extractor),
            Box::new(hatenablog::HatenablogExtractor),
            Box::new(philomena::PhilomenaExtractor),
            Box::new(shimmie2::Shimmie2Extractor),
            Box::new(readcomiconline::ReadcomiconlineExtractor),
            Box::new(vichan::VichanExtractor),
            Box::new(warosu::WarosuExtractor),
            Box::new(wikiart::WikiartExtractor),
            Box::new(wallpapercave::WallpapercaveExtractor),
            Box::new(telegraph::TelegraphExtractor),
            Box::new(tenor::TenorExtractor),
            Box::new(picarto::PicartoExtractor),
            Box::new(piczel::PiczelExtractor),
            Box::new(lensdump::LensdumpExtractor),
            Box::new(issuu::IssuuExtractor),
            Box::new(vk::VkExtractor),
            Box::new(weibo::WeiboExtractor),
            Box::new(plurk::PlurkExtractor),
            Box::new(lofter::LofterExtractor),
            Box::new(ao3::Ao3Extractor),
            Box::new(arena::ArenaExtractor),
            Box::new(blogger::BloggerExtractor),
            Box::new(livedoor::LivedoorExtractor),
            Box::new(naverblog::NaverBlogExtractor),
            Box::new(naverwebtoon::NaverWebtoonExtractor),
            Box::new(nijie::NijieExtractor),
            Box::new(nitter::NitterExtractor),
            Box::new(slideshare::SlideshareExtractor),
            Box::new(speakerdeck::SpeakerdeckExtractor),
            Box::new(lolisafe::LolisafeExtractor),
            Box::new(directlink::DirectlinkExtractor),
            Box::new(ytdl::YtdlExtractor),
            Box::new(generic::GenericExtractor),
        ]
    })
}

pub fn find(url: &Url) -> Option<&'static dyn Extractor> {
    registry().iter().map(|e| e.as_ref()).find(|e| e.matches(url))
}

pub fn list() -> Vec<(&'static str, &'static str)> {
    registry().iter().map(|e| (e.category(), e.name())).collect()
}

pub fn extension_from_url(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;
    let segment = parsed.path_segments()?.next_back()?;
    let (_, ext) = segment.rsplit_once('.')?;
    if ext.is_empty() || ext.len() > 10 {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

/// Join a possibly-relative URL against a root.
pub fn join_url(root: &str, url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") {
        url.to_string()
    } else if let Some(stripped) = url.strip_prefix("//") {
        format!("https://{stripped}")
    } else if let Some(stripped) = url.strip_prefix('/') {
        format!("{}/{stripped}", root.trim_end_matches('/'))
    } else {
        format!("{}/{}", root.trim_end_matches('/'), url)
    }
}

/// Extract the substring between the first occurrence of `begin` and the following `end`.
pub fn between<'a>(text: &'a str, begin: &str, end: &str) -> &'a str {
    let Some(start) = text.find(begin).map(|p| p + begin.len()) else {
        return "";
    };
    let rest = &text[start..];
    match rest.find(end) {
        Some(stop) => &rest[..stop],
        None => "",
    }
}

/// Decode common HTML character entities.
pub fn unescape_html(input: &str) -> String {
    input
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&apos;", "'")
        .replace("&#x2F;", "/")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_extension_from_url() {
        assert_eq!(
            extension_from_url("https://example.com/a/b/file.JPG?x=1").as_deref(),
            Some("jpg")
        );
        assert_eq!(extension_from_url("https://example.com/a/b/file"), None);
    }

    #[test]
    fn directlink_beats_generic_fallback() {
        let url = Url::parse("https://example.com/image.png").unwrap();
        let found = find(&url).unwrap();
        assert_eq!(found.category(), "directlink");
    }

    #[test]
    fn joins_relative_urls() {
        assert_eq!(join_url("https://x.org", "https://y.org/a.jpg"), "https://y.org/a.jpg");
        assert_eq!(join_url("https://x.org", "//y.org/a.jpg"), "https://y.org/a.jpg");
        assert_eq!(join_url("https://x.org/", "/a.jpg"), "https://x.org/a.jpg");
        assert_eq!(join_url("https://x.org", "a.jpg"), "https://x.org/a.jpg");
    }
}
