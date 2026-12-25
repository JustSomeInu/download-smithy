//! Stable identities for videos and links, so the history and the
//! subscriptions recognise a video whichever way its address is written.

use tauri::Url;

/// Query parameters that only track where a link was shared.
const TRACKING: [&str; 5] = ["fbclid", "gclid", "igshid", "si", "feature"];

/// Where yt-dlp hides data for its own later use at the end of an entry's URL.
const SMUGGLED: &str = "#__youtubedl_smuggle=";

/// `youtube:dQw4w9WgXcQ` from yt-dlp's extractor key and video ID. The generic
/// extractor takes its IDs from file names ("video"), which prove nothing.
pub fn video_key(extractor: &str, id: &str) -> Option<String> {
    let known = |s: &str| !s.is_empty() && s != "NA";
    (known(extractor) && known(id) && !extractor.eq_ignore_ascii_case("generic"))
        .then(|| format!("{}:{id}", extractor.to_lowercase()))
}

/// The URL without yt-dlp's smuggled data, and the feed's own ID for the entry
/// (an RSS guid) if that is what was in there.
pub fn unsmuggle(url: &str) -> (&str, Option<String>) {
    let Some((plain, data)) = url.split_once(SMUGGLED) else { return (url, None) };
    let guid = Url::parse(&format!("data:?d={data}"))
        .ok()
        .and_then(|u| u.query_pairs().next().map(|(_, v)| v.into_owned()))
        .and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok())
        .and_then(|v| v["force_videoid"].as_str().map(str::to_string));
    (plain, guid)
}

fn youtube_key(url: &Url, host: &str, playlist: bool) -> Option<String> {
    let param = |name: &str| url.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    let mut path = url.path_segments()?;
    let id = match host {
        "youtu.be" => path.next().map(str::to_string),
        "youtube.com" | "youtube-nocookie.com" => {
            if let Some(list) = param("list").filter(|_| playlist) {
                return Some(format!("youtube:list:{list}"));
            }
            match path.next() {
                Some("shorts" | "live" | "embed" | "v") => path.next().map(str::to_string),
                Some("watch") => param("v"),
                _ => None,
            }
        }
        _ => None,
    }?;
    (id.len() == 11).then(|| format!("youtube:{id}"))
}

/// One key for all spellings of a link. `playlist` says whether a YouTube link
/// with both a video and a list stands for the list.
pub fn link_key(raw: &str, playlist: bool) -> String {
    let raw = unsmuggle(raw.trim()).0;
    let Ok(url) = Url::parse(raw) else { return format!("url:{raw}") };
    let host = url.host_str().unwrap_or("").to_lowercase();
    let host = ["www.", "m.", "music."].iter().find_map(|p| host.strip_prefix(p)).unwrap_or(&host);
    if let Some(key) = youtube_key(&url, host, playlist) {
        return key;
    }
    let mut key = format!("url:{host}");
    if let Some(port) = url.port() {
        key.push_str(&format!(":{port}"));
    }
    key.push_str(url.path().trim_end_matches('/'));
    let kept = url.query_pairs().filter(|(k, _)| !TRACKING.contains(&k.as_ref()) && !k.starts_with("utm_"));
    for (i, (k, v)) in kept.enumerate() {
        key.push_str(&format!("{}{k}={v}", if i == 0 { '?' } else { '&' }));
    }
    if let Some(fragment) = url.fragment().filter(|f| !f.is_empty()) {
        key.push_str(&format!("#{fragment}"));
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn youtube_spellings_agree() {
        for url in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://m.youtube.com/watch?list=PL1&v=dQw4w9WgXcQ&t=43s",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
            "https://www.youtube.com/shorts/dQw4w9WgXcQ",
            "http://music.youtube.com/watch?v=dQw4w9WgXcQ",
        ] {
            assert_eq!(link_key(url, false), "youtube:dQw4w9WgXcQ", "{url}");
        }
        assert_eq!(video_key("Youtube", "dQw4w9WgXcQ").unwrap(), "youtube:dQw4w9WgXcQ");
        assert_eq!(link_key("https://www.youtube.com/watch?v=dQw4w9WgXcQ&list=PL1", true), "youtube:list:PL1");
    }

    #[test]
    fn other_links() {
        assert_eq!(
            link_key("https://www.Example.com/a/?utm_source=x&id=5&fbclid=1", false),
            link_key("http://example.com/a?id=5", false)
        );
        assert_ne!(link_key("https://example.com/a?id=5", false), link_key("https://example.com/a?id=6", false));
        assert_ne!(link_key("http://h:1/a", false), link_key("http://h:2/a", false));
        assert_ne!(link_key("https://example.com/A", false), link_key("https://example.com/a", false));
        assert_eq!(video_key("Generic", "video"), None, "IDs from file names are not unique");
        assert_eq!(video_key("NA", "x"), None);
    }

    #[test]
    fn smuggled_guid() {
        let url = "http://h/v3.mp4#__youtubedl_smuggle=%7B%22force_videoid%22%3A+%22g+3%26%22%7D";
        assert_eq!(unsmuggle(url), ("http://h/v3.mp4", Some("g 3&".into())));
        assert_eq!(unsmuggle("http://h/v3.mp4#x"), ("http://h/v3.mp4#x", None));
        assert_eq!(link_key(url, false), "url:h/v3.mp4");
    }
}
