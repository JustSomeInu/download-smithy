//! Picture and title of a link within a moment, shown while yt-dlp still looks up
//! the formats, which can take many seconds. Only a hint: whatever goes wrong here
//! is silent, and yt-dlp's answer replaces it.

use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use tauri::Url;

use crate::links;
use crate::options::{self, DownloadOptions};
use crate::sites;

/// The head of a page is in its first part.
const PAGE_LIMIT: u64 = 1 << 20;
const BROWSER: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:140.0) Gecko/20100101 Firefox/140.0";

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Look {
    pub title: Option<String>,
    pub thumbnail: Option<String>,
}

/// Where the picture of a link comes from.
#[derive(Debug, PartialEq)]
enum Source {
    /// Its address follows from the link.
    Known(String),
    /// A small JSON answer the site has for links; with a picture that is known already.
    Embed(String, Option<String>),
    /// What the page itself names for previews.
    Page(String),
}

fn source(url: &str, playlist: bool) -> Option<Source> {
    let ask = |site: &str, link: &str, picture: Option<String>| {
        let url = Url::parse_with_params(site, [("format", "json"), ("url", link)]).ok()?;
        Some(Source::Embed(url.into(), picture))
    };
    let key = links::link_key(url, playlist);
    if let Some(list) = key.strip_prefix("youtube:list:") {
        return ask("https://www.youtube.com/oembed", &format!("https://www.youtube.com/playlist?list={list}"), None);
    }
    if let Some(id) = key.strip_prefix("youtube:") {
        let picture = format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg");
        return ask("https://www.youtube.com/oembed", &format!("https://www.youtube.com/watch?v={id}"), Some(picture));
    }
    let site = sites::name(url);
    if site == "Twitch" {
        let parsed = Url::parse(url).ok()?;
        let parts: Vec<&str> = parsed.path_segments()?.filter(|p| !p.is_empty()).collect();
        // A channel's own page is its stream.
        if let ([_], Some(page)) = (parts.as_slice(), sites::page(url)) {
            return Some(Source::Known(format!("https://static-cdn.jtvnw.net/previews-ttv/live_user_{}-640x360.jpg", page.id)));
        }
    }
    match site.as_str() {
        "Vimeo" => ask("https://vimeo.com/api/oembed.json", url, None),
        "TikTok" => ask("https://www.tiktok.com/oembed", url, None),
        "SoundCloud" => ask("https://soundcloud.com/oembed", url, None),
        "Dailymotion" => ask("https://www.dailymotion.com/services/oembed", url, None),
        _ => Some(Source::Page(url.to_string())),
    }
}

/// `None` if there is nothing to show, or if the request would go around a proxy or
/// other settings that only yt-dlp follows.
pub fn look(o: &DownloadOptions) -> Option<Look> {
    if o.advanced() && !(o.adv.proxy.is_empty() && o.adv.extra_flags.trim().is_empty()) {
        return None;
    }
    let url = options::validate_url(&o.url).ok()?;
    let found = match source(&url, o.takes_lists())? {
        Source::Known(picture) => Look { title: None, thumbnail: Some(picture) },
        Source::Embed(url, picture) => {
            let answer = get(&url).and_then(|(_, text)| serde_json::from_str::<Value>(&text).ok()).unwrap_or_default();
            let text = |key: &str| answer[key].as_str().map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
            Look { title: text("title"), thumbnail: picture.or_else(|| text("thumbnail_url")).filter(|p| is_web(p)) }
        }
        Source::Page(url) => {
            let (base, text) = get(&url)?;
            read_page(&text, &base)
        }
    };
    found.thumbnail.is_some().then_some(found)
}

fn is_web(url: &str) -> bool {
    url.starts_with("https://") || url.starts_with("http://")
}

/// Final address and text of a page, or of the first part of it.
fn get(url: &str) -> Option<(String, String)> {
    use ureq::ResponseExt;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).build().into();
    let answer = agent.get(url).header("User-Agent", BROWSER).header("Accept-Language", "en,*;q=0.5").call().ok()?;
    let kind = answer.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_lowercase();
    // The link may be the video file itself.
    if !(kind.contains("html") || kind.contains("json")) {
        return None;
    }
    let base = answer.get_uri().to_string();
    let mut bytes = Vec::new();
    answer.into_body().into_reader().take(PAGE_LIMIT).read_to_end(&mut bytes).ok()?;
    Some((base, String::from_utf8_lossy(&bytes).into_owned()))
}

/// Picture and title a page names for previews (`og:` and `twitter:` tags).
fn read_page(html: &str, base: &str) -> Look {
    static META: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<meta\s(?:[^>"']|"[^"]*"|'[^']*')*>"#).unwrap());
    static PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)\b(property|name|content)\s*=\s*(?:"([^"]*)"|'([^']*)')"#).unwrap());
    let tags: Vec<(String, String)> = META
        .find_iter(html)
        .filter_map(|tag| {
            let (mut name, mut content) = (None, None);
            for part in PART.captures_iter(tag.as_str()) {
                let value = part.get(2).or(part.get(3)).map_or("", |v| v.as_str());
                let place = if part[1].eq_ignore_ascii_case("content") { &mut content } else { &mut name };
                place.get_or_insert_with(|| plain(value));
            }
            Some((name?.to_lowercase(), content.filter(|c| !c.is_empty())?))
        })
        .collect();
    let first = |names: &[&str]| names.iter().find_map(|n| tags.iter().find(|(name, _)| name == n)).map(|(_, content)| content.clone());
    let picture = first(&["og:image:secure_url", "og:image", "og:image:url", "twitter:image", "twitter:image:src"]);
    Look {
        title: first(&["og:title", "twitter:title"]),
        thumbnail: picture.and_then(|p| Some(Url::parse(base).ok()?.join(&p).ok()?.to_string())).filter(|p| is_web(p)),
    }
}

/// Text of an attribute, without the few entities that occur in titles and addresses.
fn plain(text: &str) -> String {
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(?:#(\d{1,7})|#[xX]([0-9a-fA-F]{1,6})|(amp|quot|apos|lt|gt|nbsp));").unwrap());
    let text = ENTITY.replace_all(text, |c: &regex::Captures| {
        let number = c.get(1).and_then(|n| n.as_str().parse().ok()).or_else(|| u32::from_str_radix(c.get(2)?.as_str(), 16).ok());
        let named = c.get(3).map(|n| match n.as_str() {
            "amp" => '&',
            "quot" => '"',
            "apos" => '\'',
            "lt" => '<',
            "gt" => '>',
            _ => ' ',
        });
        named.or_else(|| char::from_u32(number?)).map_or_else(|| c[0].to_string(), String::from)
    });
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};

    #[test]
    fn known_sites_need_no_page() {
        for link in ["https://youtu.be/dQw4w9WgXcQ?si=x", "https://www.youtube.com/live/dQw4w9WgXcQ", "https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL1"] {
            let Some(Source::Embed(ask, Some(picture))) = source(link, false) else { panic!("{link}") };
            assert_eq!(picture, "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg");
            assert_eq!(ask, "https://www.youtube.com/oembed?format=json&url=https%3A%2F%2Fwww.youtube.com%2Fwatch%3Fv%3DdQw4w9WgXcQ");
        }
        assert!(matches!(source("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL1", true), Some(Source::Embed(ask, None)) if ask.ends_with("playlist%3Flist%3DPL1")));
        let stream = Source::Known("https://static-cdn.jtvnw.net/previews-ttv/live_user_somebody-640x360.jpg".into());
        assert_eq!(source("https://www.twitch.tv/SomeBody", false), Some(stream));
        for page in ["https://www.twitch.tv/videos/123", "https://www.twitch.tv/somebody/videos", "https://kick.com/somebody", "https://www.youtube.com/@somebody/live"] {
            assert_eq!(source(page, false), Some(Source::Page(page.into())));
        }
        assert!(matches!(source("https://vimeo.com/123", false), Some(Source::Embed(ask, None)) if ask.starts_with("https://vimeo.com/api/oembed.json?")));
    }

    #[test]
    fn pages_name_their_picture() {
        let html = r#"<head><meta charset=utf-8><meta property="og:title" content="Tom &amp; Jerry&#39;s > &#x2764;">
            <META content='/p/a.jpg?x=1&amp;y=2' name='twitter:image'><meta name="description" content="no"></head>"#;
        let look = read_page(html, "https://example.com/v/1");
        assert_eq!(look.title.as_deref(), Some("Tom & Jerry's > ❤"));
        assert_eq!(look.thumbnail.as_deref(), Some("https://example.com/p/a.jpg?x=1&y=2"));
        assert_eq!(read_page(r#"<meta property="og:image" content="data:image/png;base64,x">"#, "https://example.com"), Look::default());
        assert_eq!(read_page("<title>x</title>", "https://example.com"), Look::default());
    }

    fn serve(kind: &'static str, body: &'static str) -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/watch", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            for out in listener.incoming() {
                let mut out = out.unwrap();
                BufReader::new(out.try_clone().unwrap()).lines().map_while(Result::ok).take_while(|l| !l.is_empty()).for_each(drop);
                let _ = write!(out, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        url
    }

    #[test]
    fn looks_only_where_it_may() {
        let url = serve("text/html; charset=utf-8", r#"<meta property="og:image" content="cover.jpg"><meta property="og:title" content="Live">"#);
        let mut o = DownloadOptions { url: url.clone(), ..Default::default() };
        let look_at = Look { title: Some("Live".into()), thumbnail: Some(url.replace("watch", "cover.jpg")) };
        assert_eq!(look(&o), Some(look_at.clone()));
        o.adv.proxy = "http://127.0.0.1:1".into();
        assert_eq!(look(&o), Some(look_at), "the proxy is a setting of the advanced view");
        o.mode = options::Mode::Advanced;
        assert_eq!(look(&o), None, "never around the proxy");
        assert_eq!(look(&DownloadOptions { url: serve("video/mp4", "x"), ..Default::default() }), None);
        assert_eq!(look(&DownloadOptions { url: "http://127.0.0.1:1/".into(), ..Default::default() }), None);
    }
}
