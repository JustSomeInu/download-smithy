//! The copied-link offer. When it is switched on, the clipboard is read once
//! each time the window gains focus, to look for one link that plausibly leads
//! to a video. Its contents are not kept, logged or sent anywhere: only the
//! link goes to the frontend, and only its hash is remembered, in memory.

use std::collections::HashSet;
use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use tauri::{AppHandle, Url};

use crate::links;

const MAX_LINK: usize = 2048;

/// Sites whose links, other than the home page, nearly always lead to media.
const VIDEO_SITES: [&str; 22] = [
    "youtu.be", "vimeo.com", "dailymotion.com", "dai.ly", "twitch.tv", "tiktok.com", "bilibili.com", "b23.tv",
    "nicovideo.jp", "rumble.com", "odysee.com", "bitchute.com", "streamable.com", "kick.com", "ted.com", "loom.com",
    "arte.tv", "ardmediathek.de", "zdf.de", "soundcloud.com", "bandcamp.com", "mixcloud.com",
];

/// Path parts (and query names) that say "video" on any other site.
const VIDEO_WORDS: [&str; 24] = [
    "video", "videos", "watch", "clip", "clips", "embed", "shorts", "reel", "reels", "episode", "episodes", "live",
    "livestream", "stream", "vod", "vods", "movie", "movies", "film", "films", "player", "play", "trailer", "v",
];

const MEDIA_FILES: [&str; 11] =
    [".mp4", ".mkv", ".webm", ".mov", ".m4v", ".mp3", ".m4a", ".opus", ".flac", ".m3u8", ".mpd"];

fn is_site(host: &str, site: &str) -> bool {
    host.strip_suffix(site).is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Whether a link plausibly leads to a video. Only the address is looked at, so
/// this errs on the side of not offering; such a link can still be pasted.
fn plausible(url: &Url) -> bool {
    let Some(host) = url.domain().map(str::to_lowercase).filter(|h| h.contains('.')) else { return false };
    if !url.username().is_empty() || url.password().is_some() {
        return false; // never show a login on screen
    }
    let path = url.path().to_lowercase();
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let first = parts.first().copied().unwrap_or("");
    if is_site(&host, "youtube.com") || is_site(&host, "youtube-nocookie.com") {
        // Its other pages are settings, searches and the like.
        return links::link_key(url.as_str(), true).starts_with("youtube:")
            || first.starts_with('@')
            || ["channel", "c", "user", "clip"].contains(&first) && parts.len() > 1;
    }
    if VIDEO_SITES.iter().any(|site| is_site(&host, site)) {
        return !parts.is_empty();
    }
    if (is_site(&host, "x.com") || is_site(&host, "twitter.com")) && parts.contains(&"status") {
        return true;
    }
    MEDIA_FILES.iter().any(|ext| path.ends_with(ext))
        || parts.iter().any(|p| VIDEO_WORDS.contains(p))
        || url.query_pairs().any(|(name, _)| VIDEO_WORDS.contains(&name.to_lowercase().as_str()))
}

/// The video link in some copied text, if the text is nothing but that link.
fn video_link(text: &str) -> Option<String> {
    let text = text.trim();
    if text.len() > MAX_LINK || text.contains(|c: char| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let url = Url::parse(text).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    plausible(&url).then(|| text.to_string())
}

#[derive(Default)]
pub struct CopiedLinks {
    /// The window gained focus and the clipboard was not looked at since.
    fresh: AtomicBool,
    offered: Mutex<HashSet<u64>>,
    hasher: RandomState,
}

impl CopiedLinks {
    pub fn focus_changed(&self, focused: bool) {
        self.fresh.store(focused, Ordering::SeqCst);
    }

    /// Whether to read the clipboard now: once per focus, and never while the
    /// option is off. Switching it on takes effect with the next focus.
    pub fn may_read(&self, enabled: bool) -> bool {
        self.fresh.swap(false, Ordering::SeqCst) && enabled
    }

    /// The link to offer for this clipboard text, if it was not offered before.
    pub fn offer(&self, text: &str) -> Option<String> {
        let link = video_link(text)?;
        let hash = self.hasher.hash_one(links::link_key(&link, false));
        let new = self.offered.lock().unwrap_or_else(|e| e.into_inner()).insert(hash);
        new.then_some(link)
    }
}

/// The clipboard's text. GTK is part of the app on Linux anyway, and works on
/// Wayland too; it wants to be asked on the main thread.
#[cfg(target_os = "linux")]
pub async fn read(app: &AppHandle) -> Option<String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).request_text(move |_, text| {
            let _ = tx.send(text.map(str::to_string));
        });
    })
    .ok()?;
    // The app that owns the clipboard may be hanging.
    tokio::time::timeout(std::time::Duration::from_secs(2), rx).await.ok()?.ok()?
}

#[cfg(not(target_os = "linux"))]
pub async fn read(_app: &AppHandle) -> Option<String> {
    let text = || arboard::Clipboard::new().and_then(|mut c| c.get_text()).ok();
    tauri::async_runtime::spawn_blocking(text).await.ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_single_video_link_counts() {
        for link in [
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ?si=abc",
            "https://www.youtube.com/playlist?list=PL1",
            "https://www.youtube.com/@chan/videos",
            "https://www.youtube.com/channel/UC123",
            "https://vimeo.com/76979871",
            "https://m.twitch.tv/videos/123",
            "https://x.com/someone/status/123",
            "https://www.instagram.com/reel/abc/",
            "https://news.example.co.uk/video/some-title-123",
            "https://example.com/view.php?v=abc",
            "https://cdn.example.com/a/b.MP4?token=1",
        ] {
            assert_eq!(video_link(&format!(" {link}\r\n")).as_deref(), Some(link));
        }
        for text in [
            "",
            "hello",
            "correct horse battery staple",
            "https://www.youtube.com/",
            "https://www.youtube.com/feed/subscriptions",
            "https://vimeo.com",
            "https://notvimeo.com/1",
            "https://github.com/yt-dlp/yt-dlp/issues/1",
            "https://docs.google.com/document/d/abc/edit",
            "https://bank.example.com/account?id=1",
            "https://user:secret@example.com/video/1",
            "http://localhost/video/1",
            "http://192.168.0.1/video/1",
            "file:///home/me/video/a.mp4",
            "javascript:alert(1)//video/",
            "ftp://example.com/video/a.mp4",
            "see https://youtu.be/dQw4w9WgXcQ",
            "https://youtu.be/dQw4w9WgXcQ\nhttps://youtu.be/dQw4w9WgXcA",
        ] {
            assert_eq!(video_link(text), None, "{text}");
        }
        assert_eq!(video_link(&format!("https://vimeo.com/{}", "1".repeat(3000))), None);
    }

    #[test]
    fn a_link_is_offered_once() {
        let links = CopiedLinks::default();
        assert!(links.offer("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_some());
        assert!(links.offer("https://youtu.be/dQw4w9WgXcQ?si=x").is_none(), "the same video");
        assert!(links.offer("https://youtu.be/dQw4w9WgXcA").is_some());
        assert!(links.offer("https://www.youtube.com/watch?v=dQw4w9WgXcQ").is_none(), "also not after another link");
    }

    #[test]
    fn the_clipboard_is_read_once_per_focus_and_only_when_enabled() {
        let links = CopiedLinks::default();
        assert!(!links.may_read(true), "never focused");
        links.focus_changed(true);
        assert!(!links.may_read(false), "switched off");
        assert!(!links.may_read(true), "switched on later: waits for the next focus");
        links.focus_changed(true);
        assert!(links.may_read(true));
        assert!(!links.may_read(true), "once");
        links.focus_changed(true);
        links.focus_changed(false);
        assert!(!links.may_read(true), "in the background");
    }
}
