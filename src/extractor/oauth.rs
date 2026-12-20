use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::BTreeMap;
use url::form_urlencoded::Serializer;
use url::Url;

use crate::extractor::{Ctx, Extraction, Extractor};
use crate::oauth::{
    cache_get, cache_set, open_browser, parse_pasted_params, pkce_s256, post_form_json,
    prompt_stdin, random_token, recv_localhost_callback, save_oauth1_tokens, OAuth1Creds,
    REDIRECT_URI_HTTPS, REDIRECT_URI_LOCALHOST,
};
use crate::oauth::oauth1_authorization_header;

pub const PIXIV_DEFAULT_CLIENT_ID: &str = "MOBrBDS8blbauoSck0ZfDbtuzpyT";
pub const PIXIV_DEFAULT_CLIENT_SECRET: &str = "lsACyCD94FhDUtGTXi3QzcFE2uU1hqtDaKeqrdwj";
pub const PIXIV_ANDROID_USER_AGENT: &str = "PixivAndroidApp/5.0.234 (Android 11; Pixel 5)";

pub const REDDIT_DEFAULT_CLIENT_ID: &str = "6N9uN0krSDE-ig";
pub const DEVIANTART_DEFAULT_CLIENT_ID: &str = "5388";
pub const DEVIANTART_DEFAULT_CLIENT_SECRET: &str = "76b08c69cfb27f26d6161f9ab6d061a1";

pub const SMUGMUG_DEFAULT_API_KEY: &str = "RCVHDGjcbc4Fhzq4qzqLdZmvwmwB6LM2";
pub const SMUGMUG_DEFAULT_API_SECRET: &str =
    "jGrdndvJqhTx8XSNs7TFTSSthhZHq92ddMpbpDpkDVNM7TDgnvLFMtfB5Mg5kH73";

pub const TUMBLR_DEFAULT_API_KEY: &str = "O3hU2tMi5e4Qs5t3vezEi6L0qRORJ5y9oUpSGsrWu8iA3UCc3B";
pub const TUMBLR_DEFAULT_API_SECRET: &str = "sFdsK3PDdP2QpYMRAoq0oDnw0sFS24XigXmdfnaeNZpJpqAn03";

const MASTODON_KNOWN_APPS: &[(&str, &str, &str)] = &[
    (
        "mastodon.social",
        "dBSHdpsnOUZgxOnjKSQrWEPakO3ctM7HmsyoOd4FcRo",
        "DdrODTHs_XoeOsNVXnILTMabtdpWrWOAtrmw91wU1zI",
    ),
    (
        "pawoo.net",
        "978a25f843ec01e53d09be2c290cd75c782bc3b7fdbd7ea4164b9f3c3780c8ff",
        "9208e3d4a7997032cf4f1b0e12e5df388428ef1fadb446dcfeb4f5ed6872d97b",
    ),
    (
        "baraag.net",
        "czxx2qilLElYHQ_sm-lO8yXuGwOHxLX9RYYaD0-nq1o",
        "haMaFdMBgK_-BIxufakmI2gFgkYjqmgXGEO2tB-R2xY",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
enum Provider {
    Flickr,
    Smugmug,
    Tumblr,
    Deviantart,
    Reddit,
    Pixiv,
    Mastodon { instance: String },
}

pub struct OAuthExtractor;

fn parse_provider(url: &Url) -> Option<Provider> {
    if !url.scheme().eq_ignore_ascii_case("oauth") {
        return None;
    }
    let (_, raw_target) = url.as_str().split_once(':')?;
    let target = raw_target.trim();
    if target.eq_ignore_ascii_case("flickr") {
        Some(Provider::Flickr)
    } else if target.eq_ignore_ascii_case("smugmug") {
        Some(Provider::Smugmug)
    } else if target.eq_ignore_ascii_case("tumblr") {
        Some(Provider::Tumblr)
    } else if target.eq_ignore_ascii_case("deviantart") {
        Some(Provider::Deviantart)
    } else if target.eq_ignore_ascii_case("reddit") {
        Some(Provider::Reddit)
    } else if target.eq_ignore_ascii_case("pixiv") {
        Some(Provider::Pixiv)
    } else if let Some(rest) = target
        .strip_prefix("mastodon:")
        .or_else(|| target.strip_prefix("MASTODON:"))
    {
        let stripped = rest
            .trim()
            .strip_prefix("https://")
            .or_else(|| rest.trim().strip_prefix("http://"))
            .unwrap_or(rest.trim());
        let host = stripped
            .split(['/', '?', '#'])
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if host.is_empty() {
            None
        } else {
            Some(Provider::Mastodon { instance: host })
        }
    } else {
        None
    }
}

fn oauth_cfg_str<'c>(ctx: &'c Ctx<'_>, provider: &str, key: &str) -> Option<&'c str> {
    ctx.config
        .extractor_value(provider, key)
        .or_else(|| ctx.config.extractor_value("oauth", key))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
}

fn oauth_cfg_bool(ctx: &Ctx<'_>, key: &str, default: bool) -> bool {
    ctx.config
        .extractor_value("oauth", key)
        .and_then(Value::as_bool)
        .unwrap_or(default)
}

fn callback_host_port<'c>(ctx: &'c Ctx<'_>) -> (&'c str, u16) {
    let host = ctx
        .config
        .extractor_value("oauth", "host")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("localhost");
    let port = ctx
        .config
        .extractor_value("oauth", "port")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(6414);
    (host, port)
}

async fn open_and_receive(
    ctx: &Ctx<'_>,
    authorize_url: &str,
    default_key: &str,
) -> Result<BTreeMap<String, String>> {
    let use_browser = oauth_cfg_bool(ctx, "browser", true);
    if use_browser && open_browser(authorize_url) {
        eprintln!("Opening authorization URL in your browser:");
    } else {
        eprintln!("Please open this URL in your browser:");
    }
    println!("\n{authorize_url}\n");

    let (host, port) = callback_host_port(ctx);
    let bind_host = if host == "localhost" { "127.0.0.1" } else { host };
    eprintln!("Waiting for OAuth callback on http://{host}:{port}/ ...");
    match recv_localhost_callback(bind_host, port).await {
        Ok(params) => Ok(params),
        Err(err) => {
            if ctx.config.no_input {
                return Err(anyhow!(
                    "OAuth callback unavailable ({err}) and --no-input prevents interactive prompts"
                ));
            }
            eprintln!("Local callback server unavailable ({err}).");
            let pasted = prompt_stdin(
                "Paste the redirected URL (or verification code/token) and press Enter: ",
            )
            .await?;
            Ok(parse_pasted_params(&pasted, default_key))
        }
    }
}

fn build_url_with_query(base: &str, pairs: &[(&str, &str)]) -> String {
    let mut serializer = Serializer::new(String::new());
    for (k, v) in pairs {
        serializer.append_pair(k, v);
    }
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}{}", serializer.finish())
}

fn print_token_result(category: &str, pairs: &[(&str, &str)], cached: bool) {
    println!();
    if pairs.len() == 1 {
        let (name, val) = pairs[0];
        println!("Your '{name}' is:\n\n{val}\n");
        if cached {
            println!("Cached locally and will be used automatically by ald.");
        }
        println!("You can also configure 'extractor.{category}.{name}' in ~/.config/ald/config.json.");
    } else {
        let names = pairs
            .iter()
            .map(|(n, _)| format!("'{n}'"))
            .collect::<Vec<_>>()
            .join(" and ");
        let vals = pairs
            .iter()
            .map(|(_, v)| *v)
            .collect::<Vec<_>>()
            .join("\n");
        println!("Your {names} values are:\n\n{vals}\n");
        if cached {
            println!("Cached locally and will be used automatically by ald.");
        }
        let keys = pairs
            .iter()
            .map(|(n, _)| format!("'extractor.{category}.{n}'"))
            .collect::<Vec<_>>()
            .join(" and ");
        println!("You can also configure {keys} in ~/.config/ald/config.json.");
    }
}

struct OAuth1Flow<'a> {
    category: &'a str,
    consumer_key: &'a str,
    consumer_secret: &'a str,
    request_token_url: &'a str,
    authorize_url: &'a str,
    access_token_url: &'a str,
    redirect_uri: &'a str,
}

struct OAuth2Flow<'a> {
    category: &'a str,
    client_id: &'a str,
    client_secret: &'a str,
    auth_url: &'a str,
    token_url: &'a str,
    redirect_uri: &'a str,
    scope: &'a str,
    token_field: &'a str,
    cache_key: &'a str,
    user_agent: Option<&'a str>,
}

async fn run_oauth1(ctx: &Ctx<'_>, flow: OAuth1Flow<'_>) -> Result<()> {
    let auth_header = oauth1_authorization_header(
        "GET",
        flow.request_token_url,
        &[],
        &[("oauth_callback", flow.redirect_uri)],
        &OAuth1Creds {
            consumer_key: flow.consumer_key,
            consumer_secret: flow.consumer_secret,
            token: None,
            token_secret: None,
        },
    )?;

    let req_resp = ctx
        .client
        .get_text(
            flow.request_token_url,
            &[("Authorization", auth_header.as_str())],
        )
        .await?;
    let req_params = url::form_urlencoded::parse(req_resp.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect::<BTreeMap<_, _>>();
    let category = flow.category;
    let req_token = req_params
        .get("oauth_token")
        .ok_or_else(|| anyhow!("oauth:{category}: missing oauth_token in request_token response"))?;
    let req_secret = req_params.get("oauth_token_secret").ok_or_else(|| {
        anyhow!("oauth:{category}: missing oauth_token_secret in request_token response")
    })?;

    let auth_full = build_url_with_query(
        flow.authorize_url,
        &[("oauth_token", req_token), ("perms", "read")],
    );
    let callback_params = open_and_receive(ctx, &auth_full, "oauth_verifier").await?;
    let verifier = callback_params
        .get("oauth_verifier")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("oauth:{category}: missing oauth_verifier in callback"))?;
    let cb_token = callback_params
        .get("oauth_token")
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(req_token);

    let access_header = oauth1_authorization_header(
        "GET",
        flow.access_token_url,
        &[],
        &[("oauth_verifier", verifier)],
        &OAuth1Creds {
            consumer_key: flow.consumer_key,
            consumer_secret: flow.consumer_secret,
            token: Some(cb_token),
            token_secret: Some(req_secret),
        },
    )?;
    let access_resp = ctx
        .client
        .get_text(
            flow.access_token_url,
            &[("Authorization", access_header.as_str())],
        )
        .await?;
    let access_params = url::form_urlencoded::parse(access_resp.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect::<BTreeMap<_, _>>();
    let token = access_params
        .get("oauth_token")
        .ok_or_else(|| anyhow!("oauth:{category}: missing oauth_token in access_token response"))?;
    let token_secret = access_params.get("oauth_token_secret").ok_or_else(|| {
        anyhow!("oauth:{category}: missing oauth_token_secret in access_token response")
    })?;

    let do_cache = oauth_cfg_bool(ctx, "cache", true);
    if do_cache {
        save_oauth1_tokens(category, flow.consumer_key, token, token_secret)?;
    }
    print_token_result(
        category,
        &[
            ("access-token", token.as_str()),
            ("access-token-secret", token_secret.as_str()),
        ],
        do_cache,
    );
    Ok(())
}

async fn run_oauth2(ctx: &Ctx<'_>, flow: OAuth2Flow<'_>) -> Result<()> {
    let category = flow.category;
    let state = format!("ald_{category}_{}", random_token(8));
    let full_auth = build_url_with_query(
        flow.auth_url,
        &[
            ("client_id", flow.client_id),
            ("response_type", "code"),
            ("state", &state),
            ("redirect_uri", flow.redirect_uri),
            ("duration", "permanent"),
            ("scope", flow.scope),
        ],
    );
    let callback = open_and_receive(ctx, &full_auth, "code").await?;
    if let Some(got_state) = callback.get("state") {
        if got_state != &state {
            return Err(anyhow!(
                "oauth:{category}: state mismatch (expected {state}, got {got_state})"
            ));
        }
    }
    if let Some(err) = callback.get("error") {
        let desc = callback
            .get("error_description")
            .map(String::as_str)
            .unwrap_or("");
        return Err(anyhow!("oauth:{category}: authorization error {err} {desc}"));
    }
    let code = callback
        .get("code")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("oauth:{category}: missing authorization code"))?;

    let (status, data) = post_form_json(
        ctx.client,
        flow.token_url,
        &[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", flow.redirect_uri),
        ],
        Some((flow.client_id, flow.client_secret)),
        flow.user_agent,
    )
    .await?;
    if status >= 400 || data.get("error").is_some() {
        return Err(anyhow!("oauth:{category}: token exchange failed: {data}"));
    }

    let token_field = flow.token_field;
    let token = data
        .get(token_field)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("oauth:{category}: missing '{token_field}' in response: {data}"))?;

    let do_cache = oauth_cfg_bool(ctx, "cache", true);
    if do_cache {
        cache_set(flow.cache_key, Value::String(token.to_string()))?;
    }
    let cfg_name = token_field.replace('_', "-");
    print_token_result(category, &[(&cfg_name, token)], do_cache);
    Ok(())
}

async fn run_pixiv(ctx: &Ctx<'_>) -> Result<()> {
    let client_id = oauth_cfg_str(ctx, "pixiv", "client-id").unwrap_or(PIXIV_DEFAULT_CLIENT_ID);
    let client_secret =
        oauth_cfg_str(ctx, "pixiv", "client-secret").unwrap_or(PIXIV_DEFAULT_CLIENT_SECRET);
    let (verifier, challenge) = pkce_s256();
    let login_url = build_url_with_query(
        "https://app-api.pixiv.net/web/v1/login",
        &[
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("client", "pixiv-android"),
        ],
    );

    if oauth_cfg_bool(ctx, "browser", true) && open_browser(&login_url) {
        eprintln!("Opening Pixiv login URL in your browser:");
    } else {
        eprintln!("Please open this URL in your browser:");
    }
    println!("\n{login_url}\n");
    eprintln!(
        "1) Open your browser's Developer Tools (F12) and switch to the Network tab\n\
         2) Log in to Pixiv\n\
         3) Select the last network entry ('callback?state=...')\n\
         4) Copy its 'code' query parameter (or the full callback URL) and paste it below\n\
         (This code expires ~30 seconds after logging in.)\n"
    );

    if ctx.config.no_input {
        return Err(anyhow!(
            "oauth:pixiv: cannot prompt for authorization code when --no-input is enabled"
        ));
    }

    let pasted = prompt_stdin("code: ").await?;
    let parsed = parse_pasted_params(&pasted, "code");
    let code = parsed
        .get("code")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("oauth:pixiv: no authorization code entered"))?;

    let (status, data) = post_form_json(
        ctx.client,
        "https://oauth.secure.pixiv.net/auth/token",
        &[
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("code", code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("grant_type", "authorization_code"),
            ("include_policy", "true"),
            (
                "redirect_uri",
                "https://app-api.pixiv.net/web/v1/users/auth/pixiv/callback",
            ),
        ],
        None,
        Some(PIXIV_ANDROID_USER_AGENT),
    )
    .await?;

    if status >= 400 || data.get("error").is_some() {
        return Err(anyhow!("oauth:pixiv: token exchange failed: {data}"));
    }

    let token = data
        .get("refresh_token")
        .or_else(|| data.pointer("/response/refresh_token"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("oauth:pixiv: missing refresh_token in response: {data}"))?;

    let do_cache = oauth_cfg_bool(ctx, "cache", true);
    if do_cache {
        cache_set("pixiv:refresh-token", Value::String(token.to_string()))?;
        if let Some(user) = oauth_cfg_str(ctx, "pixiv", "username") {
            cache_set(
                &format!("pixiv:{user}:refresh-token"),
                Value::String(token.to_string()),
            )?;
        }
    }
    print_token_result("pixiv", &[("refresh-token", token)], do_cache);
    Ok(())
}

async fn resolve_mastodon_app(
    ctx: &Ctx<'_>,
    instance: &str,
    redirect_uri: &str,
) -> Result<(String, String)> {
    if let (Some(id), Some(secret)) = (
        oauth_cfg_str(ctx, "mastodon", "client-id"),
        oauth_cfg_str(ctx, "mastodon", "client-secret"),
    ) {
        return Ok((id.to_string(), secret.to_string()));
    }
    for (host, id, secret) in MASTODON_KNOWN_APPS {
        if *host == instance {
            return Ok(((*id).to_string(), (*secret).to_string()));
        }
    }
    let cache_key = format!("mastodon:{instance}:app");
    if let Some(entry) = cache_get(&cache_key) {
        if let (Some(id), Some(secret)) = (
            entry.get("client-id").and_then(Value::as_str),
            entry.get("client-secret").and_then(Value::as_str),
        ) {
            return Ok((id.to_string(), secret.to_string()));
        }
    }

    eprintln!("Registering OAuth application for Mastodon instance '{instance}'...");
    let client_name = format!("ald:{}", random_token(8));
    let (status, data) = post_form_json(
        ctx.client,
        &format!("https://{instance}/api/v1/apps"),
        &[
            ("client_name", client_name.as_str()),
            ("redirect_uris", redirect_uri),
            ("scopes", "read"),
        ],
        None,
        None,
    )
    .await
    .with_context(|| format!("failed to register Mastodon app on {instance}"))?;

    if status >= 400 {
        return Err(anyhow!("Mastodon app registration failed: {data}"));
    }
    let client_id = data
        .get("client_id")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing client_id in Mastodon registration response: {data}"))?;
    let client_secret = data
        .get("client_secret")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("missing client_secret in Mastodon registration response: {data}"))?;

    if oauth_cfg_bool(ctx, "cache", true) {
        let _ = cache_set(
            &cache_key,
            serde_json::json!({
                "client-id": client_id,
                "client-secret": client_secret,
            }),
        );
    }
    Ok((client_id.to_string(), client_secret.to_string()))
}

#[async_trait]
impl Extractor for OAuthExtractor {
    fn name(&self) -> &'static str {
        "Interactive OAuth token setup"
    }

    fn category(&self) -> &'static str {
        "oauth"
    }

    fn matches(&self, url: &Url) -> bool {
        parse_provider(url).is_some()
    }

    fn archive_format(&self) -> &'static str {
        ""
    }

    async fn extract(&self, ctx: &Ctx<'_>, url: Url) -> Result<Extraction> {
        let provider = parse_provider(&url)
            .ok_or_else(|| anyhow!("unsupported oauth URL: {url}"))?;
        let redirect_local = oauth_cfg_str(ctx, "oauth", "redirect-uri").unwrap_or(REDIRECT_URI_LOCALHOST);
        let redirect_https = oauth_cfg_str(ctx, "oauth", "redirect-uri").unwrap_or(REDIRECT_URI_HTTPS);

        match provider {
            Provider::Flickr => {
                let key = oauth_cfg_str(ctx, "flickr", "api-key").ok_or_else(|| {
                    anyhow!("oauth:flickr requires 'extractor.flickr.api-key' to be configured")
                })?;
                let secret = oauth_cfg_str(ctx, "flickr", "api-secret").ok_or_else(|| {
                    anyhow!("oauth:flickr requires 'extractor.flickr.api-secret' to be configured")
                })?;
                run_oauth1(
                    ctx,
                    OAuth1Flow {
                        category: "flickr",
                        consumer_key: key,
                        consumer_secret: secret,
                        request_token_url: "https://www.flickr.com/services/oauth/request_token",
                        authorize_url: "https://www.flickr.com/services/oauth/authorize",
                        access_token_url: "https://www.flickr.com/services/oauth/access_token",
                        redirect_uri: redirect_https,
                    },
                )
                .await?;
            }
            Provider::Smugmug => {
                let key = oauth_cfg_str(ctx, "smugmug", "api-key").unwrap_or(SMUGMUG_DEFAULT_API_KEY);
                let secret =
                    oauth_cfg_str(ctx, "smugmug", "api-secret").unwrap_or(SMUGMUG_DEFAULT_API_SECRET);
                run_oauth1(
                    ctx,
                    OAuth1Flow {
                        category: "smugmug",
                        consumer_key: key,
                        consumer_secret: secret,
                        request_token_url: "https://api.smugmug.com/services/oauth/1.0a/getRequestToken",
                        authorize_url: "https://api.smugmug.com/services/oauth/1.0a/authorize",
                        access_token_url: "https://api.smugmug.com/services/oauth/1.0a/getAccessToken",
                        redirect_uri: redirect_local,
                    },
                )
                .await?;
            }
            Provider::Tumblr => {
                let key = oauth_cfg_str(ctx, "tumblr", "api-key").unwrap_or(TUMBLR_DEFAULT_API_KEY);
                let secret =
                    oauth_cfg_str(ctx, "tumblr", "api-secret").unwrap_or(TUMBLR_DEFAULT_API_SECRET);
                run_oauth1(
                    ctx,
                    OAuth1Flow {
                        category: "tumblr",
                        consumer_key: key,
                        consumer_secret: secret,
                        request_token_url: "https://www.tumblr.com/oauth/request_token",
                        authorize_url: "https://www.tumblr.com/oauth/authorize",
                        access_token_url: "https://www.tumblr.com/oauth/access_token",
                        redirect_uri: redirect_local,
                    },
                )
                .await?;
            }
            Provider::Deviantart => {
                let custom_id = oauth_cfg_str(ctx, "deviantart", "client-id");
                let client_id = custom_id.unwrap_or(DEVIANTART_DEFAULT_CLIENT_ID);
                let client_secret = oauth_cfg_str(ctx, "deviantart", "client-secret")
                    .or_else(|| {
                        if client_id == DEVIANTART_DEFAULT_CLIENT_ID {
                            Some(DEVIANTART_DEFAULT_CLIENT_SECRET)
                        } else {
                            None
                        }
                    })
                    .unwrap_or("");
                let cache_key = format!("deviantart:refresh-token:#{client_id}");
                run_oauth2(
                    ctx,
                    OAuth2Flow {
                        category: "deviantart",
                        client_id,
                        client_secret,
                        auth_url: "https://www.deviantart.com/oauth2/authorize",
                        token_url: "https://www.deviantart.com/oauth2/token",
                        redirect_uri: redirect_https,
                        scope: "browse user.manage",
                        token_field: "refresh_token",
                        cache_key: &cache_key,
                        user_agent: None,
                    },
                )
                .await?;
            }
            Provider::Reddit => {
                let client_id =
                    oauth_cfg_str(ctx, "reddit", "client-id").unwrap_or(REDDIT_DEFAULT_CLIENT_ID);
                let cache_key = format!("reddit:refresh-token:#{client_id}");
                let ua = format!("ald/{} (by /u/igect)", env!("CARGO_PKG_VERSION"));
                run_oauth2(
                    ctx,
                    OAuth2Flow {
                        category: "reddit",
                        client_id,
                        client_secret: "",
                        auth_url: "https://www.reddit.com/api/v1/authorize",
                        token_url: "https://www.reddit.com/api/v1/access_token",
                        redirect_uri: redirect_local,
                        scope: "read history",
                        token_field: "refresh_token",
                        cache_key: &cache_key,
                        user_agent: Some(&ua),
                    },
                )
                .await?;
            }
            Provider::Pixiv => {
                run_pixiv(ctx).await?;
            }
            Provider::Mastodon { instance } => {
                let (client_id, client_secret) =
                    resolve_mastodon_app(ctx, &instance, redirect_local).await?;
                let auth_url = format!("https://{instance}/oauth/authorize");
                let token_url = format!("https://{instance}/oauth/token");
                let cache_key = format!("mastodon:{instance}:access-token");
                run_oauth2(
                    ctx,
                    OAuth2Flow {
                        category: "mastodon",
                        client_id: &client_id,
                        client_secret: &client_secret,
                        auth_url: &auth_url,
                        token_url: &token_url,
                        redirect_uri: redirect_local,
                        scope: "read",
                        token_field: "access_token",
                        cache_key: &cache_key,
                        user_agent: None,
                    },
                )
                .await?;
            }
        }

        Ok(Extraction::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_oauth_targets() {
        let ext = OAuthExtractor;
        let cases = [
            ("oauth:pixiv", Some(Provider::Pixiv)),
            ("oauth:reddit", Some(Provider::Reddit)),
            ("oauth:flickr", Some(Provider::Flickr)),
            ("oauth:tumblr", Some(Provider::Tumblr)),
            ("oauth:smugmug", Some(Provider::Smugmug)),
            ("oauth:deviantart", Some(Provider::Deviantart)),
            (
                "oauth:mastodon:mastodon.social",
                Some(Provider::Mastodon {
                    instance: "mastodon.social".into(),
                }),
            ),
            (
                "oauth:mastodon:https://Pawoo.net/@foo",
                Some(Provider::Mastodon {
                    instance: "pawoo.net".into(),
                }),
            ),
        ];
        for (raw, expected) in cases {
            let url = Url::parse(raw).unwrap();
            assert_eq!(ext.matches(&url), expected.is_some(), "url={raw}");
            assert_eq!(parse_provider(&url), expected, "url={raw}");
        }

        assert!(!ext.matches(&Url::parse("oauth:unknown").unwrap()));
        assert!(!ext.matches(&Url::parse("https://pixiv.net").unwrap()));
    }

    #[test]
    fn builds_query_urls() {
        let u = build_url_with_query(
            "https://example.com/auth",
            &[("scope", "read history"), ("state", "a+b")],
        );
        assert_eq!(
            u,
            "https://example.com/auth?scope=read+history&state=a%2Bb"
        );
    }

    #[test]
    fn reads_documented_oauth_config_options() {
        use clap::Parser;
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "ald-oauth-config-{}-{nanos}.json",
            std::process::id()
        ));
        std::fs::write(
            &path,
            r#"{"extractor":{"oauth":{"browser":false,"cache":false,"host":"127.0.0.1","port":7333,"api-key":"oauth-key"},"flickr":{"api-key":"flickr-key","api-secret":"flickr-secret"},"pixiv":{"username":"alice","client-id":"cid","client-secret":"csec"}}}"#,
        )
        .unwrap();
        let config = crate::config::RuntimeConfig::from_cli(
            &crate::cli::Cli::parse_from([
                "ald",
                "--ignore-config",
                "--no-input",
                "--config",
                path.to_str().unwrap(),
            ]),
        )
        .unwrap();
        let _ = std::fs::remove_file(&path);
        let client = crate::http::Client::new(None, None, 0, None).unwrap();
        let ctx = Ctx {
            client: &client,
            config: &config,
        };
        assert_eq!(callback_host_port(&ctx), ("127.0.0.1", 7333));
        assert!(!oauth_cfg_bool(&ctx, "browser", true));
        assert!(!oauth_cfg_bool(&ctx, "cache", true));
        assert_eq!(oauth_cfg_str(&ctx, "oauth", "api-key"), Some("oauth-key"));
        assert_eq!(oauth_cfg_str(&ctx, "flickr", "api-key"), Some("flickr-key"));
        assert_eq!(oauth_cfg_str(&ctx, "flickr", "api-secret"), Some("flickr-secret"));
        assert_eq!(oauth_cfg_str(&ctx, "pixiv", "username"), Some("alice"));
        assert_eq!(oauth_cfg_str(&ctx, "pixiv", "client-id"), Some("cid"));
        assert_eq!(oauth_cfg_str(&ctx, "pixiv", "client-secret"), Some("csec"));
    }
}
