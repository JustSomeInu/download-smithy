//! What the app knows about the sites whose accounts can be followed: how their
//! account pages are written, how yt-dlp lists them, and how it reports being
//! blocked. Checked against yt-dlp 2026.12.12; other sites still work with any
//! link yt-dlp can list.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::Url;

/// An account's page, in the one spelling the app uses for it.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub site: &'static str,
    /// The name or number in the address.
    pub id: String,
    /// Equal for every spelling of the same account.
    pub key: String,
    pub url: String,
    /// yt-dlp asks the site for the newest first.
    pub newest_first: bool,
    /// How many entries a check looks at: one to four requests.
    pub limit: usize,
}

/// Who published a video, if that account can be followed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub site: String,
    pub name: String,
    pub url: String,
    pub key: String,
}

const LABELS: [(&str, &str); 23] = [
    ("youtube.com", "YouTube"),
    ("youtu.be", "YouTube"),
    ("bilibili.com", "Bilibili"),
    ("b23.tv", "Bilibili"),
    ("tiktok.com", "TikTok"),
    ("twitch.tv", "Twitch"),
    ("vimeo.com", "Vimeo"),
    ("soundcloud.com", "SoundCloud"),
    ("nicovideo.jp", "Niconico"),
    ("dailymotion.com", "Dailymotion"),
    ("rumble.com", "Rumble"),
    ("bandcamp.com", "Bandcamp"),
    ("mixcloud.com", "Mixcloud"),
    ("odysee.com", "Odysee"),
    ("lbry.tv", "Odysee"),
    ("bitchute.com", "BitChute"),
    ("instagram.com", "Instagram"),
    ("x.com", "X"),
    ("twitter.com", "X"),
    ("facebook.com", "Facebook"),
    ("fb.watch", "Facebook"),
    ("threads.net", "Threads"),
    ("threads.com", "Threads"),
];

static LANGUAGE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z]{2}(?:-[A-Za-z]+)?$").unwrap());

/// Host in lower case without the prefixes of mobile and regional front ends.
fn host(url: &Url) -> String {
    let host = url.host_str().unwrap_or("").to_lowercase();
    let short = ["www.", "m.", "mobile.", "sp.", "go.", "old."].iter().find_map(|p| host.strip_prefix(p));
    short.map(str::to_string).unwrap_or(host)
}

fn label(host: &str) -> Option<&'static str> {
    let on = |site: &str| host.strip_suffix(site).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'));
    LABELS.iter().find(|(site, _)| on(site)).map(|(_, label)| *label)
}

/// The site of a link, as the user knows it.
pub fn name(url: &str) -> String {
    let Ok(url) = Url::parse(url) else { return String::new() };
    let host = host(&url);
    label(&host).map(str::to_string).unwrap_or(host)
}

/// The account a link is the page of. None for videos, playlists, other parts
/// of an account, and sites not listed here. YouTube is only known by channel
/// ID; `subscriptions.rs` handles its other spellings.
pub fn page(url: &str) -> Option<Page> {
    let url = Url::parse(url.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    let host = host(&url);
    let mut parts: Vec<&str> = url.path_segments()?.filter(|p| !p.is_empty()).collect();
    if host.ends_with("bilibili.com") && parts.first().is_some_and(|p| LANGUAGE.is_match(p)) {
        parts.remove(0); // /en/, /ja/, /zh-Hant/
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let query = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let site = label(&host)?;
    let make = |id: &str, url: String, newest_first: bool, limit: usize| {
        let key = format!("{}:{}", site.to_lowercase(), id.to_lowercase());
        Some(Page { site, id: id.to_string(), key, url, newest_first, limit })
    };
    match (host.as_str(), parts.as_slice()) {
        ("youtube.com", ["channel", id]) | ("youtube.com", ["channel", id, "videos" | "featured"]) => {
            let url = format!("https://www.youtube.com/channel/{id}/videos");
            Some(Page { site, id: id.to_string(), key: format!("youtube:{id}"), url, newest_first: true, limit: 60 })
        }
        ("space.bilibili.com", [id] | [id, "video" | "dynamic" | "upload" | "home"] | [id, "upload", "video"])
        | ("bilibili.com", ["space", id] | ["space", id, "video" | "dynamic"])
            if digits(id) =>
        {
            make(id, format!("https://space.bilibili.com/{id}/video"), true, 60)
        }
        ("tiktok.com", [user]) if user.len() > 1 && user.starts_with('@') => {
            make(&user[1..], format!("https://www.tiktok.com/{user}"), true, 45)
        }
        ("twitch.tv", [user] | [user, "videos" | "about" | "schedule" | "home" | "profile"])
            if !["videos", "directory", "p", "settings", "downloads", "search", "collections", "jobs", "turbo", "store"]
                .contains(user) =>
        {
            let user = user.to_lowercase();
            let videos = format!("https://www.twitch.tv/{user}/videos");
            match query("filter").as_deref() {
                _ if query("sort").is_some_and(|s| s != "time") => None,
                None | Some("all") => make(&user, videos, true, 60),
                Some(f @ ("archives" | "highlights" | "uploads" | "past_premieres")) => {
                    let page = make(&user, format!("{videos}?filter={f}"), true, 60)?;
                    Some(Page { key: format!("{}/{f}", page.key), ..page })
                }
                Some(_) => None, // clips and collections
            }
        }
        ("vimeo.com", [user] | [user, "videos"])
            if !digits(user)
                && !["channels", "groups", "categories", "ondemand", "album", "showcase", "watch", "watchlater", "features"]
                    .contains(user)
                && !["upload", "search", "event", "manage", "home", "blog", "log_in", "join", "solutions"].contains(user) =>
        {
            make(user, format!("https://vimeo.com/{user}/videos"), false, 60)
        }
        ("soundcloud.com", [user] | [user, "tracks"])
            if !["you", "discover", "stream", "search", "upload", "charts", "pages", "feed", "settings", "messages", "tags"]
                .contains(user) =>
        {
            // The plain page also lists reposts and whole sets.
            make(user, format!("https://soundcloud.com/{user}/tracks"), false, 200)
        }
        ("nicovideo.jp", ["user", id] | ["user", id, "video"]) if digits(id) => {
            make(id, format!("https://www.nicovideo.jp/user/{id}/video"), true, 100)
        }
        ("dailymotion.com", rest) => {
            let rest = if rest.first().is_some_and(|p| p.len() == 2) { &rest[1..] } else { rest };
            let rest = if rest.first() == Some(&"user") { &rest[1..] } else { rest };
            let [user] = rest else { return None };
            let other = ["embed", "swf", "video", "playlist", "search", "crawler", "signin", "library", "feed", "partner"];
            (!other.contains(user)).then(|| make(user, format!("https://www.dailymotion.com/{user}"), false, 100))?
        }
        ("rumble.com", [kind @ ("c" | "user"), id] | [kind @ ("c" | "user"), id, "videos"]) => {
            make(&format!("{kind}/{id}"), format!("https://rumble.com/{kind}/{id}"), false, 50)
        }
        (artist, [] | ["music"]) if artist.ends_with(".bandcamp.com") && artist != "daily.bandcamp.com" => {
            make(artist.trim_end_matches(".bandcamp.com"), format!("https://{artist}/music"), false, 200)
        }
        ("mixcloud.com", [user] | [user, "uploads"])
            if !["discover", "upload", "genres", "live", "search", "dashboard", "settings", "select", "pro"].contains(user) =>
        {
            make(user, format!("https://www.mixcloud.com/{user}/uploads/"), false, 200)
        }
        ("odysee.com" | "lbry.tv", [user]) if user.len() > 1 && user.starts_with('@') => {
            make(user, format!("https://odysee.com/{user}"), true, 60)
        }
        ("bitchute.com", ["channel", id]) => make(id, format!("https://www.bitchute.com/channel/{id}/"), false, 50),
        _ => None,
    }
}

/// The account behind a video, from yt-dlp's info for it.
pub fn account(info: &Value) -> Option<Account> {
    let text = |key: &str| info[key].as_str().map(str::trim).filter(|s| !s.is_empty() && *s != "NA");
    let id = text("uploader_id").unwrap_or("");
    // These give the account's ID, but no link to it.
    let by_id = match text("extractor_key").unwrap_or("") {
        "BiliBili" => page(&format!("https://space.bilibili.com/{id}")),
        "TwitchVod" | "TwitchStream" => page(&format!("https://www.twitch.tv/{id}")),
        "Niconico" => page(&format!("https://www.nicovideo.jp/user/{id}")),
        "Dailymotion" => page(&format!("https://www.dailymotion.com/{id}")),
        _ => None,
    };
    let page = by_id.or_else(|| ["uploader_url", "channel_url"].iter().find_map(|key| page(text(key)?)))?;
    Some(Account {
        site: page.site.to_string(),
        name: text("channel").or(text("uploader")).unwrap_or(&page.id).to_string(),
        url: page.url,
        key: page.key,
    })
}

/// Sites on which yt-dlp can download posts, but not list an account's.
pub fn cannot_follow(url: &str) -> Option<&'static str> {
    let url = Url::parse(url).ok()?;
    label(&host(&url)).filter(|l| ["Instagram", "X", "Facebook", "Threads"].contains(l))
}

// --------------------------------------------------------------------------
// Lists inside lists
// --------------------------------------------------------------------------

/// Whether an extractor (its key, in any case) is for lists, going by its name.
/// Not proof: see `is_single` for the other half.
pub fn is_container(extractor: &str) -> bool {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:tab|list|set|albums?|channel|user|season|collections?|search(?:url)?|artist|profile)$").unwrap()
    });
    NAME.is_match(extractor) && !extractor.eq_ignore_ascii_case("eroprofile")
}

/// A list by its address, where yt-dlp does not name the extractor.
pub fn is_container_link(url: &str) -> bool {
    let Ok(url) = Url::parse(url) else { return false };
    match label(&host(&url)) {
        Some("Bandcamp") => url.path().starts_with("/album/"),
        Some("SoundCloud") => url.path().contains("/sets/"),
        _ => false,
    }
}

/// Extractors known to give one video for one link. A download from any other
/// is told to refuse lists, whatever the extractor's name suggests.
pub fn is_single(extractor: &str) -> bool {
    [
        "youtube", "bilibili", "tiktok", "twitchvod", "vimeo", "soundcloud", "niconico", "dailymotion", "rumble", "mixcloud",
        "lbry", "bitchute", "bandcamp",
    ]
    .iter()
    .any(|e| extractor.eq_ignore_ascii_case(e))
}

// --------------------------------------------------------------------------
// Blocked requests
// --------------------------------------------------------------------------

/// Whether a yt-dlp error means that the site turns away this computer's
/// requests, so that more of them would only make it worse.
pub fn is_blocked(error: &str) -> bool {
    static BLOCKED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)blocked by server|rejected by server|rate.?limit|too many requests|HTTP Error (?:412|429)\b",
            r"|Request failed \(-(?:352|401|412|509|799)\)|not a bot|IP address is blocked",
        ))
        .unwrap()
    });
    BLOCKED.is_match(error)
}

/// Whether a newer yt-dlp may fix this error: the site has changed. yt-dlp ends
/// errors it did not expect by asking for a report from its latest version, and
/// not those about the video, the link or the connection. A refused video file
/// (403) has the same cause most of the time.
pub fn may_be_outdated(error: &str) -> bool {
    let unexpected = error.contains("Confirm you are on the latest version using");
    let refused = error.contains("unable to download video data: HTTP Error 403");
    (unexpected || refused) && !is_blocked(error)
}

/// Whether macOS kept yt-dlp from reading Safari's cookies. yt-dlp names only the file.
pub fn safari_is_closed(error: &str) -> bool {
    error.contains("not permitted") && error.contains("Cookies.binarycookies")
}

/// What helps after a block.
pub fn block_help(site: &str, cookies: bool) -> String {
    if cookies {
        format!("{site} is turning requests away. Wait an hour or more before checking again.")
    } else {
        format!(
            "{site} is turning requests away. Waiting an hour or more helps, and so do browser cookies: choose your browser \
             under Browser cookies in the Download tab. If you follow the account already, then copy those settings with Edit."
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn url(link: &str) -> Option<String> {
        page(link).map(|p| p.url)
    }

    #[test]
    fn spellings_of_account_pages() {
        for (canonical, spellings) in [
            (
                "https://space.bilibili.com/3985676/video",
                &[
                    "https://space.bilibili.com/3985676",
                    "http://space.bilibili.com/3985676/?spm_id_from=333.337.search-card.all.click",
                    "https://space.bilibili.com/3985676/dynamic",
                    "https://space.bilibili.com/3985676/video?tid=0&pn=2&keyword=&order=click",
                    "https://space.bilibili.com/3985676/upload/video",
                    "https://m.bilibili.com/space/3985676?share_medium=android",
                    "https://space.bilibili.com/en/3985676",
                    "https://SPACE.bilibili.com/3985676#/video",
                ] as &[&str],
            ),
            ("https://www.tiktok.com/@some.one", &["https://m.tiktok.com/@some.one?lang=de", "https://www.tiktok.com/@some.one/"]),
            ("https://www.twitch.tv/chan/videos", &["https://m.twitch.tv/Chan", "https://twitch.tv/chan/about", "https://www.twitch.tv/chan/videos?filter=all&sort=time"]),
            ("https://www.twitch.tv/chan/videos?filter=uploads", &["https://www.twitch.tv/chan/videos?filter=uploads&sort=time"]),
            ("https://vimeo.com/user123/videos", &["https://vimeo.com/user123"]),
            ("https://soundcloud.com/dj/tracks", &["https://m.soundcloud.com/dj", "https://soundcloud.com/dj/tracks?x=1"]),
            ("https://www.nicovideo.jp/user/1050860/video", &["https://sp.nicovideo.jp/user/1050860", "https://www.nicovideo.jp/user/1050860/video?ref=x"]),
            ("https://www.dailymotion.com/someone", &["https://www.dailymotion.com/user/someone", "https://dailymotion.com/fr/someone"]),
            ("https://rumble.com/c/Name", &["https://rumble.com/c/Name/videos?e9s=src", "https://www.rumble.com/c/Name"]),
            ("https://artist.bandcamp.com/music", &["https://artist.bandcamp.com", "https://artist.bandcamp.com/music?x"]),
            ("https://www.mixcloud.com/dj/uploads/", &["https://m.mixcloud.com/dj/"]),
            ("https://odysee.com/@Name:5", &["https://odysee.com/@Name:5?order=new", "https://lbry.tv/@Name:5"]),
            ("https://www.bitchute.com/channel/name/", &["https://old.bitchute.com/channel/name"]),
            ("https://www.youtube.com/channel/UCabc/videos", &["https://www.youtube.com/channel/UCabc"]),
        ] {
            let page = page(canonical).unwrap_or_else(|| panic!("{canonical}"));
            assert_eq!(page.url, canonical);
            for s in spellings {
                assert_eq!(url(s).as_deref(), Some(canonical), "{s}");
            }
        }
    }

    #[test]
    fn everything_else_is_no_account_page() {
        for link in [
            "https://www.bilibili.com/video/BV13x41117TL",
            "https://space.bilibili.com/2142762/lists/3662502?type=season",
            "https://space.bilibili.com/84912/favlist?fid=1",
            "https://space.bilibili.com/313580179/upload/audio",
            "https://space.bilibili.com/",
            "https://b23.tv/abc",
            "https://www.tiktok.com/@a/video/1",
            "https://www.twitch.tv/videos/1",
            "https://www.twitch.tv/directory",
            "https://www.twitch.tv/chan/videos?filter=clips",
            "https://www.twitch.tv/chan/clip/Abc",
            "https://vimeo.com/76979871",
            "https://vimeo.com/channels/staffpicks",
            "https://soundcloud.com/dj/song",
            "https://soundcloud.com/dj/sets",
            "https://www.dailymotion.com/video/x1",
            "https://rumble.com/vabc-title.html",
            "https://artist.bandcamp.com/album/x",
            "https://www.mixcloud.com/dj/set/",
            "https://odysee.com/@Name:5/video:1",
            "https://example.com/@Name",
            "https://notbandcamp.com/",
        ] {
            assert_eq!(url(link), None, "{link}");
        }
    }

    #[test]
    fn accounts_of_videos() {
        let of = |info: Value| account(&info).map(|a| (a.name, a.url));
        let is = |name: &str, url: &str| Some((name.to_string(), url.to_string()));
        assert_eq!(
            of(json!({ "extractor_key": "BiliBili", "uploader": "阿滴英文", "uploader_id": "65880958" })),
            is("阿滴英文", "https://space.bilibili.com/65880958/video")
        );
        assert_eq!(
            of(json!({ "extractor_key": "Youtube", "channel": "Chan", "uploader": "Chan", "uploader_url": "https://www.youtube.com/@Chan",
                       "channel_url": "https://www.youtube.com/channel/UC1" })),
            is("Chan", "https://www.youtube.com/channel/UC1/videos")
        );
        assert_eq!(
            of(json!({ "extractor_key": "TikTok", "channel": "Some One", "uploader": "some1", "uploader_url": "https://www.tiktok.com/@some1",
                       "channel_url": "https://www.tiktok.com/@MS4wLjAB" })),
            is("Some One", "https://www.tiktok.com/@some1")
        );
        assert_eq!(
            of(json!({ "extractor_key": "TwitchVod", "uploader": "Chan", "uploader_id": "chan" })),
            is("Chan", "https://www.twitch.tv/chan/videos")
        );
        assert_eq!(
            of(json!({ "extractor_key": "LBRY", "channel": "Name", "channel_url": "https://lbry.tv/@Name:1c8ad" })),
            is("Name", "https://odysee.com/@Name:1c8ad")
        );
        assert_eq!(of(json!({ "extractor_key": "Generic", "uploader": "x" })), None);
        assert_eq!(of(json!({ "extractor_key": "BiliBili", "uploader": "x", "uploader_id": null })), None);
        assert_eq!(of(json!({ "extractor_key": "Niconico", "uploader": "x", "uploader_id": "ch123" })), None);
    }

    #[test]
    fn lists_and_single_videos() {
        for name in ["BilibiliCollectionList", "BilibiliSeriesList", "YoutubeTab", "SoundcloudSet", "SoundcloudPlaylist", "TikTokCollection", "BandcampAlbum", "NRKTVSeason", "bilibilicollectionlist"] {
            assert!(is_container(name) && !is_single(name), "{name}");
        }
        for name in ["BiliBili", "Youtube", "TwitchVod", "TwitchClips", "XVideos", "Generic", ""] {
            assert!(!is_container(name), "{name}");
        }
        assert!(is_container_link("https://artist.bandcamp.com/album/x"));
        assert!(is_container_link("https://soundcloud.com/dj/sets/x"));
        assert!(!is_container_link("https://artist.bandcamp.com/track/x"));
    }

    #[test]
    fn blocks() {
        for error in [
            "[BilibiliSpaceVideo] 1: Request is blocked by server (412), please wait and try later.",
            "[BilibiliSpaceVideo] 1: Request is blocked by server (401), please wait and try later.",
            "[BilibiliSpaceVideo] 1: Request is rejected by server (352)",
            "[BilibiliSpaceVideo] 1: Request failed (-799): 请求过于频繁，请稍后再试",
            "[BiliBili] x: You have exceeded the rate limit. Try again later",
            "[soundcloud:user] x: Unable to download JSON metadata: HTTP Error 429: Too Many Requests",
            "[youtube] x: Sign in to confirm you’re not a bot.",
        ] {
            assert!(is_blocked(error), "{error}");
        }
        for error in ["[youtube:tab] @gone: HTTP Error 404: Not Found", "Request failed (-404): 啥都木有", "Timed out"] {
            assert!(!is_blocked(error), "{error}");
        }
    }

    #[test]
    fn errors_a_newer_ytdlp_may_fix() {
        const REPORT: &str = "please report this issue on  https://github.com/yt-dlp/yt-dlp/issues?q= , filling out the \
                              appropriate issue template. Confirm you are on the latest version using  yt-dlp -U";
        for error in [
            &format!("[BiliBili] BV3: Unable to extract initial state; {REPORT}"),
            &format!("[vimeo] 1: An extractor error has occurred. (caused by KeyError('x')); {REPORT}"),
            "unable to download video data: HTTP Error 403: Forbidden",
        ] {
            assert!(may_be_outdated(error), "{error}");
        }
        for error in [
            "[youtube] x: Private video. Sign in if you've been granted access to this video",
            "[youtube] x: Video unavailable",
            "[generic] Unable to download webpage: HTTP Error 404: Not Found",
            "[generic] Unable to download webpage: [Errno -2] Name or service not known",
            "Unsupported URL: https://example.com/",
            "Downloaded, but not converted: no space left on device",
            &format!("[x] 1: Request is blocked by server (412); {REPORT}"),
        ] {
            assert!(!may_be_outdated(error), "{error}");
        }
    }

    #[test]
    fn cookies_of_safari() {
        assert!(safari_is_closed(
            "[Errno 1] Operation not permitted: '/Users/x/Library/Containers/com.apple.Safari/Data/Library/Cookies/Cookies.binarycookies'"
        ));
        assert!(!safari_is_closed("[Errno 1] Operation not permitted: '/Users/x/Downloads/a.mp4'"));
        assert!(!safari_is_closed("could not find safari cookies database"));
    }

    #[test]
    fn names() {
        assert_eq!(name("https://space.bilibili.com/1"), "Bilibili");
        assert_eq!(name("https://www.example.com/feed"), "example.com");
        assert_eq!(cannot_follow("https://www.instagram.com/someone/"), Some("Instagram"));
        assert_eq!(cannot_follow("https://example.com/x.com"), None);
    }
}
