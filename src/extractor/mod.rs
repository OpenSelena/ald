pub mod adultempire;
pub mod agnph;
pub mod ahottie;
pub mod allporncomic;
pub mod ao3;
pub mod arcalive;
pub mod architizer;
pub mod archive4;
pub mod arena;
pub mod artstation;
pub mod aryion;
pub mod audiochan;
pub mod bbc;
pub mod behance;
pub mod bellazon;
pub mod bilibili;
pub mod blogger;
pub mod bluesky;
pub mod boosty;
pub mod booth;
pub mod bunkr;
pub mod catbox;
pub mod cfake;
pub mod chan2;
pub mod chan2ch;
pub mod chan4;
pub mod chan4archives;
pub mod chan8;
pub mod chen2;
pub mod chevereto;
pub mod cien;
pub mod civitai;
pub mod comedywildlifephoto;
pub mod comick;
pub mod comicvine;
pub mod cyberdrop;
pub mod cyberfile;
pub mod danbooru;
pub mod dandadan;
pub mod dankefuerslesen;
pub mod desktopography;
pub mod deviantart;
pub mod directlink;
pub mod discord;
pub mod dynastyscans;
pub mod e621;
pub mod eightmuses;
pub mod eporner;
pub mod erome;
pub mod everia;
pub mod facebook;
pub mod fanbox;
pub mod fansly;
pub mod fantia;
pub mod fapachi;
pub mod fapello;
pub mod fikfap;
pub mod filester;
pub mod fitnakedgirls;
pub mod flickr;
pub mod foolfuuka;
pub mod foolslide;
pub mod foriio;
pub mod furaffinity;
pub mod furry34;
pub mod fuskator;
pub mod gelbooru;
pub mod gelbooru_v01;
pub mod generic;
pub mod girlsreleased;
pub mod girlswithmuscle;
pub mod gofile;
pub mod hatenablog;
pub mod hentai2read;
pub mod hentaicosplays;
pub mod hentaihere;
pub mod hiperdex;
pub mod hotleak;
pub mod imagebam;
pub mod imagechest;
pub mod imagefap;
pub mod imagehosts;
pub mod imagepond;
pub mod imageshack;
pub mod imgbb;
pub mod imgbox;
pub mod imgpile;
pub mod imgth;
pub mod imgur;
pub mod imhentai;
pub mod inkbunny;
pub mod instagram;
pub mod issuu;
pub mod itaku;
pub mod itchio;
pub mod iwara;
pub mod joyreactor;
pub mod jschan;
pub mod kabeuchi;
pub mod kaliscan;
pub mod keenspot;
pub mod kemono;
pub mod khinsider;
pub mod komikcast;
pub mod koofr;
pub mod leakgallery;
pub mod lensdump;
pub mod lexica;
pub mod lightroom;
pub mod listal;
pub mod livedoor;
pub mod lofter;
pub mod lolisafe;
pub mod luscious;
pub mod lynxchan;
pub mod madokami;
pub mod mangadex;
pub mod mangafire;
pub mod mangafox;
pub mod mangafreak;
pub mod mangahere;
pub mod manganelo;
pub mod mangapark;
pub mod mangaread;
pub mod mangareader;
pub mod mangataro;
pub mod mangatown;
pub mod mangoxo;
pub mod mastodon;
pub mod misskey;
pub mod mixdrop;
pub mod moebooru;
pub mod motherless;
pub mod myhentaigallery;
pub mod myportfolio;
pub mod naverblog;
pub mod naverchzzk;
pub mod naverwebtoon;
pub mod nekohouse;
pub mod newgrounds;
pub mod nijie;
pub mod nitter;
pub mod noop;
pub mod nozomi;
pub mod nsfwalbum;
pub mod nudostar;
pub mod oauth;
pub mod okporn;
pub mod paheal;
pub mod patreon;
pub mod pexels;
pub mod philomena;
pub mod pholder;
pub mod photo35;
pub mod photovogue;
pub mod picarto;
pub mod picazor;
pub mod pictoa;
pub mod piczel;
pub mod pillowfort;
pub mod pinterest;
pub mod pixeldrain;
pub mod pixiv;
pub mod pixnet;
pub mod plurk;
pub mod poipiku;
pub mod poringa;
pub mod pornhub;
pub mod pornpics;
pub mod pornstarstube;
pub mod postmill;
pub mod px500;
pub mod rawkuma;
pub mod readcomiconline;
pub mod realbooru;
pub mod recursive;
pub mod reddit;
pub mod redgifs;
pub mod rule34us;
pub mod rule34vault;
pub mod rule34xyz;
pub mod s3ndpics;
pub mod sankaku;
pub mod scatbooru;
pub mod scrolller;
pub mod seiga;
pub mod senmanga;
pub mod sexcom;
pub mod shimmie2;
pub mod shopify;
pub mod simplyhentai;
pub mod sizebooru;
pub mod skeb;
pub mod slideshare;
pub mod slickpic;
pub mod smugmug;
pub mod soundgasm;
pub mod speakerdeck;
pub mod steamgriddb;
pub mod subscribestar;
pub mod sxypix;
pub mod szurubooru;
pub mod tapas;
pub mod tcbscans;
pub mod telegraph;
pub mod tenor;
pub mod thefap;
pub mod thehentaiworld;
pub mod three_d_booru;
pub mod tiktok;
pub mod tmohentai;
pub mod toyhouse;
pub mod tumblr;
pub mod tumblrgallery;
pub mod tungsten;
pub mod turbo;
pub mod twibooru;
pub mod twitter;
pub mod unsplash;
pub mod uploadir;
pub mod urlgalleries;
pub mod urlshortener;
pub mod vanillarock;
pub mod vichan;
pub mod vipergirls;
pub mod vk;
pub mod vsco;
pub mod wallhaven;
pub mod wallpapercave;
pub mod warosu;
pub mod weasyl;
pub mod webmshare;
pub mod webtoons;
pub mod weebcentral;
pub mod weebdex;
pub mod weibo;
pub mod whyp;
pub mod wikiart;
pub mod wikifeet;
pub mod wikimedia;
pub mod xasiat;
pub mod xenforo;
pub mod xfolio;
pub mod xhamster;
pub mod xvideos;
pub mod yiffverse;
pub mod yourlesbians;
pub mod ytdl;
pub mod zerochan;

use anyhow::{Context, Result};
use async_trait::async_trait;
use serde_json::Value;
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

impl Ctx<'_> {
    pub fn cache_get(&self, key: &str) -> Option<String> {
        crate::cache::Cache::open(self.config.cache_file.as_deref())
            .ok()?
            .get(key)
            .ok()?
    }

    pub fn cache_set(&self, key: &str, value: &str, ttl_secs: Option<i64>) {
        if let Ok(cache) = crate::cache::Cache::open(self.config.cache_file.as_deref()) {
            let _ = cache.set(key, value, ttl_secs);
        }
    }
}

#[async_trait]
pub trait Extractor: Send + Sync {
    fn name(&self) -> &'static str;
    fn category(&self) -> &'static str;
    fn matches(&self, url: &Url) -> bool;
    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction>;

    /// Streams extracted items incrementally when supported; falls back to `extract`.
    async fn extract_stream(
        &self,
        ctx: &Ctx<'_>,
        url: Url,
        tx: tokio::sync::mpsc::UnboundedSender<MediaItem>,
    ) -> Result<Vec<String>> {
        let ext = self.extract(ctx, url).await?;
        for item in ext.items {
            if tx.send(item).is_err() {
                break;
            }
        }
        Ok(ext.queue)
    }

    fn directory_format(&self) -> &'static str {
        "{category}"
    }

    fn filename_format(&self) -> &'static str {
        "{filename}.{extension}"
    }

    fn archive_format(&self) -> &'static str {
        "{category}_{id}"
    }

    /// Whether requests get `<origin>/` as a default `Referer` header.
    /// Mirrors gallery-dl's `Extractor.referer = False` opt-out.
    fn referer_enabled(&self) -> bool {
        true
    }
}

fn registry() -> &'static Vec<Box<dyn Extractor>> {
    static REGISTRY: OnceLock<Vec<Box<dyn Extractor>>> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        vec![
            Box::new(noop::NoopExtractor),
            Box::new(oauth::OAuthExtractor),
            Box::new(recursive::RecursiveExtractor),
            Box::new(bluesky::BlueskyExtractor::default()),
            Box::new(e621::E621Extractor),
            Box::new(danbooru::DanbooruExtractor),
            Box::new(gelbooru::GelbooruExtractor),
            Box::new(gelbooru::GelbooruComExtractor),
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
            Box::new(sankaku::SankakucomplexExtractor),
            Box::new(sankaku::SankakuExtractor),
            Box::new(pixiv::PixivNovelExtractor),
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
            Box::new(chan2ch::Chan2chExtractor),
            Box::new(chan2::Chan2Extractor),
            Box::new(chen2::Chen2Extractor),
            Box::new(archive4::Archive4Extractor),
            Box::new(chan4archives::Chan4archivesExtractor),
            Box::new(jschan::JschanExtractor),
            Box::new(lynxchan::LynxchanExtractor),
            Box::new(audiochan::AudiochanExtractor),
            Box::new(bellazon::BellazonExtractor),
            Box::new(postmill::PostmillExtractor),
            Box::new(architizer::ArchitizerExtractor),
            Box::new(bbc::BbcExtractor),
            Box::new(comedywildlifephoto::ComedywildlifephotoExtractor),
            Box::new(desktopography::DesktopographyExtractor),
            Box::new(discord::DiscordExtractor),
            Box::new(koofr::KoofrExtractor),
            Box::new(lightroom::LightroomExtractor),
            Box::new(listal::ListalExtractor),
            Box::new(myportfolio::MyportfolioExtractor),
            Box::new(naverchzzk::NaverchzzkExtractor),
            Box::new(photovogue::PhotovogueExtractor),
            Box::new(shopify::ShopifyExtractor),
            Box::new(slickpic::SlickpicExtractor),
            Box::new(tungsten::TungstenExtractor),
            Box::new(vanillarock::VanillarockExtractor),
            Box::new(whyp::WhypExtractor),
            Box::new(cyberfile::CyberfileExtractor),
            Box::new(filester::FilesterExtractor),
            Box::new(mixdrop::MixdropExtractor),
            Box::new(uploadir::UploadirExtractor),
            Box::new(allporncomic::AllporncomicExtractor),
            Box::new(comicvine::ComicvineExtractor),
            Box::new(dandadan::DandadanExtractor),
            Box::new(dankefuerslesen::DankefuerslesenExtractor),
            Box::new(foolslide::FoolslideExtractor),
            Box::new(keenspot::KeenspotExtractor),
            Box::new(madokami::MadokamiExtractor),
            Box::new(pholder::PholderExtractor),
            Box::new(soundgasm::SoundgasmExtractor),
            Box::new(webmshare::WebmshareExtractor),
            Box::new(adultempire::AdultempireExtractor),
            Box::new(agnph::AgnphExtractor),
            Box::new(ahottie::AhottieExtractor),
            Box::new(cfake::CfakeExtractor),
            Box::new(eporner::EpornerExtractor),
            Box::new(everia::EveriaExtractor),
            Box::new(fapachi::FapachiExtractor),
            Box::new(fapello::FapelloExtractor),
            Box::new(fikfap::FikfapExtractor),
            Box::new(fitnakedgirls::FitnakedgirlsExtractor),
            Box::new(fuskator::FuskatorExtractor),
            Box::new(girlsreleased::GirlsreleasedExtractor),
            Box::new(girlswithmuscle::GirlswithmuscleExtractor),
            Box::new(hotleak::HotleakExtractor),
            Box::new(imgth::ImgthExtractor),
            Box::new(leakgallery::LeakgalleryExtractor),
            Box::new(mangoxo::MangoxoExtractor),
            Box::new(motherless::MotherlessExtractor),
            Box::new(nekohouse::NekohouseExtractor),
            Box::new(nsfwalbum::NsfwalbumExtractor),
            Box::new(okporn::OkpornExtractor),
            Box::new(picazor::PicazorExtractor),
            Box::new(pictoa::PictoaExtractor),
            Box::new(poringa::PoringaExtractor),
            Box::new(pornhub::PornhubExtractor),
            Box::new(pornpics::PornpicsExtractor),
            Box::new(pornstarstube::PornstarstubeExtractor),
            Box::new(s3ndpics::S3ndpicsExtractor),
            Box::new(sexcom::SexcomExtractor),
            Box::new(thefap::ThefapExtractor),
            Box::new(tumblrgallery::TumblrgalleryExtractor),
            Box::new(urlgalleries::UrlgalleriesExtractor),
            Box::new(vipergirls::VipergirlsExtractor),
            Box::new(wikifeet::WikifeetExtractor),
            Box::new(xasiat::XasiatExtractor),
            Box::new(xhamster::XhamsterExtractor),
            Box::new(xvideos::XvideosExtractor),
            Box::new(yiffverse::YiffverseExtractor),
            Box::new(yourlesbians::YourlesbiansExtractor),
            Box::new(urlshortener::UrlshortenerExtractor),
            Box::new(nudostar::NudostarExtractor),
            Box::new(turbo::TurboExtractor),
            Box::new(lolisafe::LolisafeExtractor),
            Box::new(directlink::DirectlinkExtractor),
            Box::new(ytdl::YtdlExtractor),
            Box::new(generic::GenericExtractor),
        ]
    })
}

const FALLBACK_EXTRACTORS: &[&str] = &["directlink", "ytdl", "generic"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolveOptions {
    pub generic_enabled: bool,
    pub ytdl_enabled: bool,
}

impl Default for ResolveOptions {
    fn default() -> Self {
        Self {
            generic_enabled: true,
            ytdl_enabled: true,
        }
    }
}

impl ResolveOptions {
    pub fn from_config(config: &RuntimeConfig) -> Self {
        Self {
            generic_enabled: config.extractor_bool("generic", "enabled", false),
            ytdl_enabled: config.extractor_bool("ytdl", "enabled", false),
        }
    }
}

fn fallback_enabled(category: &str, options: ResolveOptions) -> bool {
    match category {
        "ytdl" => options.ytdl_enabled,
        "generic" => options.generic_enabled,
        _ => true,
    }
}

fn find_with_options(url: &Url, options: ResolveOptions) -> Option<&'static dyn Extractor> {
    for extractor in registry().iter().map(|extractor| extractor.as_ref()) {
        if FALLBACK_EXTRACTORS.contains(&extractor.category()) {
            continue;
        }
        if extractor.matches(url) {
            return Some(extractor);
        }
    }
    for category in FALLBACK_EXTRACTORS {
        if !fallback_enabled(category, options) {
            continue;
        }
        if let Some(extractor) = registry()
            .iter()
            .map(|extractor| extractor.as_ref())
            .find(|extractor| extractor.category() == *category && extractor.matches(url))
        {
            return Some(extractor);
        }
    }
    None
}

/// Resolve a parsed URL using the shared precedence:
/// platform-specific extractors first, then directlink, ytdl, and generic fallback.
pub fn find(url: &Url) -> Option<&'static dyn Extractor> {
    find_with_options(url, ResolveOptions::default())
}

#[derive(Clone)]
pub struct ResolvedInput {
    pub extractor: &'static dyn Extractor,
    pub category: &'static str,
    /// URL passed to extractor execution.
    pub url: Url,
    /// Input URL after stripping a category prefix or normalizing a missing scheme.
    pub normalized_url: Url,
}

fn normalize_input(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("noop")
        || trimmed.eq_ignore_ascii_case("nop")
        || trimmed.eq_ignore_ascii_case("noop:")
        || trimmed.eq_ignore_ascii_case("nop:")
    {
        "noop://".to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_registered_category(category: &str) -> bool {
    registry().iter().any(|extractor| extractor.category() == category)
}

fn find_in_category(category: &str, url: &Url) -> Option<&'static dyn Extractor> {
    let mut fallback = None;
    for extractor in registry().iter().map(|extractor| extractor.as_ref()) {
        if extractor.category() != category {
            continue;
        }
        if fallback.is_none() {
            fallback = Some(extractor);
        }
        if extractor.matches(url) {
            return Some(extractor);
        }
    }
    fallback
}

fn looks_like_url_target(target: &str) -> bool {
    let trimmed = target.trim();
    trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("//")
        || trimmed.starts_with("localhost")
        || trimmed.contains('.')
}

fn parse_prefixed_target(target: &str) -> Result<Url> {
    let trimmed = target.trim();
    let candidate = if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.to_string()
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https:{rest}")
    } else if let Ok(url) = Url::parse(trimmed) {
        if url.has_host() {
            trimmed.to_string()
        } else {
            format!("https://{trimmed}")
        }
    } else {
        format!("https://{trimmed}")
    };
    Url::parse(&candidate).map_err(Into::into)
}

fn resolved(
    extractor: &'static dyn Extractor,
    url: Url,
    normalized_url: Url,
) -> ResolvedInput {
    ResolvedInput {
        category: extractor.category(),
        extractor,
        url,
        normalized_url,
    }
}

/// Resolve a raw input string to an extractor, category, extractor URL, and normalized URL.
///
/// Category-prefixed inputs (`<category>:<url>`) force the registered extractor
/// category while preserving special scheme-based extractors such as `oauth:`.
pub fn resolve_input(raw: &str) -> Result<Option<ResolvedInput>> {
    resolve_input_with_options(raw, ResolveOptions::default())
}

/// Resolve raw input while honoring `extractor.generic.enabled` and
/// `extractor.ytdl.enabled` fallback routing options from configuration.
pub fn resolve_input_with_config(
    raw: &str,
    config: &RuntimeConfig,
) -> Result<Option<ResolvedInput>> {
    resolve_input_with_options(raw, ResolveOptions::from_config(config))
}

pub fn resolve_input_with_options(
    raw: &str,
    options: ResolveOptions,
) -> Result<Option<ResolvedInput>> {
    let trimmed = raw.trim();
    let normalized = normalize_input(raw);
    let direct_parse = Url::parse(&normalized);
    let direct_match = direct_parse
        .as_ref()
        .ok()
        .and_then(|url| find_with_options(url, options).map(|extractor| (extractor, url.clone())));

    let prefix_parts = trimmed.split_once(':').and_then(|(prefix, target)| {
        if prefix.is_empty() || target.is_empty() {
            return None;
        }
        let category = if prefix.eq_ignore_ascii_case("g") {
            Some("generic")
        } else if is_registered_category(prefix) {
            Some(prefix)
        } else {
            None
        }?;
        Some((category, target))
    });
    let prefixed_target = prefix_parts.and_then(|(_, target)| {
        looks_like_url_target(target)
            .then(|| parse_prefixed_target(target).ok())
            .flatten()
    });

    if let Some((extractor, url)) = &direct_match {
        let same_as_prefix = prefix_parts
            .map(|(prefix, _)| prefix == extractor.category())
            .unwrap_or(true);
        if same_as_prefix {
            let normalized_url = prefixed_target.clone().unwrap_or_else(|| url.clone());
            return Ok(Some(resolved(*extractor, url.clone(), normalized_url)));
        }
    }

    if let Some((prefix, target)) = prefix_parts {
        if looks_like_url_target(target) {
            match parse_prefixed_target(target) {
                Ok(target_url) => {
                    if let Some(extractor) = find_in_category(prefix, &target_url) {
                        return Ok(Some(resolved(
                            extractor,
                            target_url.clone(),
                            target_url,
                        )));
                    }
                }
                Err(err) => {
                    if direct_match.is_none() {
                        return Err(err).with_context(|| format!("invalid URL: {raw}"));
                    }
                }
            }
        }
    }

    if let Some((extractor, url)) = direct_match {
        return Ok(Some(resolved(extractor, url.clone(), url)));
    }

    match direct_parse {
        Ok(_) => Ok(None),
        Err(err) => Err(err).with_context(|| format!("invalid URL: {raw}")),
    }
}

pub fn list() -> Vec<(&'static str, &'static str)> {
    registry().iter().map(|e| (e.category(), e.name())).collect()
}

/// Smallest finite upper bound among the configured ranges, if any.
///
/// Listing extractors use this to stop paging once enough items are queued
/// for the requested range. Without it they materialise every page before
/// the range filter in `app` ever runs, which turns `--range 1-3` on a
/// hundred-page listing into a full crawl.
pub fn range_cap(ctx: &Ctx<'_>) -> Option<usize> {
    let caps = [&ctx.config.range, &ctx.config.post_range, &ctx.config.chapter_range]
        .into_iter()
        .flatten()
        .filter_map(|s| crate::filter::RangeMatcher::parse(s).ok())
        .map(|m| m.upper)
        .filter(|&u| u > 0 && u < usize::MAX);
    caps.min()
}

/// Upper bound for queued child entries from `--child-range` /
/// `--post-range` / `--chapter-range`, if any. Queue listings use this to
/// stop paging once enough children are queued for the requested range.
pub fn queue_cap(ctx: &Ctx<'_>) -> Option<usize> {
    let caps = [&ctx.config.post_range, &ctx.config.chapter_range]
        .into_iter()
        .flatten()
        .filter_map(|s| crate::filter::RangeMatcher::parse(s).ok())
        .map(|m| m.upper)
        .filter(|&u| u > 0 && u < usize::MAX);
    caps.min()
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
        let scheme = root.split("://").next().filter(|s| *s == "http" || *s == "https").unwrap_or("https");
        format!("{scheme}://{stripped}")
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

/// Convert epoch seconds to an ISO-8601 UTC timestamp.
pub(crate) fn epoch_to_iso(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (hour, minute, second) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Parse a numeric or string timestamp value into an ISO-8601 UTC string.
pub(crate) fn timestamp_to_iso(value: &Value) -> String {
    match value {
        Value::Number(number) => {
            if let Some(secs) = number.as_i64() {
                let secs = if secs.abs() >= 1_000_000_000_000 {
                    secs / 1000
                } else {
                    secs
                };
                epoch_to_iso(secs)
            } else if let Some(secs) = number.as_f64() {
                let secs = if secs.abs() >= 1_000_000_000_000.0 {
                    secs / 1000.0
                } else {
                    secs
                };
                epoch_to_iso(secs as i64)
            } else {
                String::new()
            }
        }
        Value::String(text) => {
            if let Ok(secs) = text.trim().parse::<i64>() {
                let secs = if secs.abs() >= 1_000_000_000_000 {
                    secs / 1000
                } else {
                    secs
                };
                epoch_to_iso(secs)
            } else {
                text.clone()
            }
        }
        _ => String::new(),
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
    fn resolves_special_and_shortener_extractors() {
        assert_eq!(
            find(&Url::parse("noop://").unwrap()).unwrap().category(),
            "noop"
        );
        assert_eq!(
            find(&Url::parse("oauth:pixiv").unwrap()).unwrap().category(),
            "oauth"
        );
        assert_eq!(
            find(&Url::parse("r:https://example.com/list").unwrap())
                .unwrap()
                .category(),
            "recursive"
        );
        assert_eq!(
            find(&Url::parse("https://bit.ly/abc123").unwrap())
                .unwrap()
                .category(),
            "urlshortener"
        );
        assert_eq!(
            find(&Url::parse("https://t.co/xyz789").unwrap())
                .unwrap()
                .category(),
            "urlshortener"
        );
    }

    #[test]
    fn resolves_nudostar_and_turbo_before_fallbacks() {
        assert_eq!(
            find(&Url::parse("https://nudostar.tv/models/alice/").unwrap())
                .unwrap()
                .category(),
            "nudostar"
        );
        assert_eq!(
            find(&Url::parse("https://nudostar.com/forum/threads/topic.99/").unwrap())
                .unwrap()
                .category(),
            "xenforo"
        );
        assert_eq!(
            find(&Url::parse("https://turbo.cr/a/abc123").unwrap())
                .unwrap()
                .category(),
            "turbo"
        );
        assert_eq!(
            find(&Url::parse("https://saint2.su/embed/clip9").unwrap())
                .unwrap()
                .category(),
            "turbo"
        );
        assert_eq!(
            find(&Url::parse("https://gelbooru.com/index.php?page=post&s=view&id=12345").unwrap())
                .unwrap()
                .category(),
            "gelbooru"
        );
        assert_eq!(
            find(&Url::parse("https://www.pixiv.net/novel/show.php?id=999").unwrap())
                .unwrap()
                .category(),
            "pixiv-novel"
        );
        assert_eq!(
            find(&Url::parse("https://news.sankakucomplex.com/2024/01/02/sample-post/").unwrap())
                .unwrap()
                .category(),
            "sankakucomplex"
        );
        assert_eq!(
            find(&Url::parse("https://sankaku.app/?tags=original").unwrap())
                .unwrap()
                .category(),
            "sankaku"
        );
    }

    #[test]
    fn joins_relative_urls() {
        assert_eq!(join_url("https://x.org", "https://y.org/a.jpg"), "https://y.org/a.jpg");
        assert_eq!(join_url("https://x.org", "//y.org/a.jpg"), "https://y.org/a.jpg");
        assert_eq!(join_url("http://x.org", "//y.org/a.jpg"), "http://y.org/a.jpg");
        assert_eq!(join_url("https://x.org/", "/a.jpg"), "https://x.org/a.jpg");
        assert_eq!(join_url("https://x.org", "a.jpg"), "https://x.org/a.jpg");
    }
}
