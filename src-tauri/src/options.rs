//! Download options, validation and the yt-dlp command builder.

use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::Url;

use crate::binaries::Binaries;
use crate::convert::Target;
use crate::error::{ApiError, ApiResult};
use crate::paths;

pub const SIMPLE_TEMPLATE: &str = "%(title).200B [%(id)s].%(ext)s";
/// The folder for `channel_folders`; sites without channels name the uploader.
/// yt-dlp replaces a "/" in the name, `CHANNEL_NAME` takes care of the rest.
const CHANNEL_FOLDER: &str = "%(gui_channel|Other).100B";
/// `--parse-metadata`: the name without dots and spaces at its ends, so that a
/// channel called ".." cannot leave the output folder. Nothing left: "Other".
const CHANNEL_NAME: &str = r"%(channel,uploader|)s:^[\s.]*(?P<gui_channel>[^\s.](?:.*[^\s.])?)[\s.]*$";
pub const DEFAULT_TEMPLATE: &str = "%(title)s [%(id)s].%(ext)s";
pub const DEFAULT_SUB_LANGS: &str = "en.*";

/// Music: an album is a folder in the artist's folder; single songs are in the
/// artist's folder. A name that ends in "_id" may be empty in yt-dlp.
const MUSIC_TEMPLATE: &str = "%(gui_artist_id|Unknown artist).100B/%(gui_album_id|).100B/%(meta_track&{:0>2} - |)s%(meta_title,title).150B.%(ext)s";
/// Music: `--parse-metadata` for what sites leave out. "meta_…" goes into the file.
/// A rule that does not match changes nothing. "&/" marks a field that is there.
const MUSIC_FIELDS: [&str; 11] = [
    // "Artist - Title", unless the site names the artist.
    r"%(artist&/|)s%(title)s:^(?!\d+\s+[-–—])(?P<gui_by>[^/].*?)\s+[-–—]\s+(?P<gui_song>.+)$",
    r"%(artist,creator,gui_by,uploader,channel,playlist_uploader|)s:^\s*(?P<meta_artist>.+?)(?: - Topic)?\s*$",
    r"%(track,gui_song,title)s:(?P<meta_title>.+)",
    r"%(album,playlist_title|)s:^\s*(?:Album - )?(?P<meta_album>.+?)\s*$",
    // A playlist without album names belongs together, so its owner is the album artist.
    r"%(album&/|)s%(playlist_uploader,playlist_channel|)s:^(?P<gui_owner>[^/].*?)(?: - Topic)?\s*$",
    r"%(album_artist,gui_owner,artists.0,meta_artist|)s:(?P<meta_album_artist>.+)",
    r"%(track_number|)s:^0*(?P<meta_track>[1-9]\d*)$",
    // The place in the playlist, unless it is a mix of several albums.
    r"%(track_number&-|)s%(album|)s/%(playlist_title)s/%(playlist_index|)s:^(?P<gui_al>[^-].*|)/.*(?P=gui_al).*/0*(?P<meta_track>[1-9]\d*)$",
    r"%(release_year,release_date,upload_date|)s:^(?P<meta_date>\d{4})",
    // Folder names without dots and spaces at their ends, as in CHANNEL_NAME.
    r"%(meta_album_artist|)s:^[\s.]*(?P<gui_artist_id>[^\s.](?:.*[^\s.])?)[\s.]*$",
    r"%(meta_album|)s:^[\s.]*(?P<gui_album_id>[^\s.](?:.*[^\s.])?)[\s.]*$",
];
/// Covers are cut to a square while they are converted. yt-dlp skips a picture that
/// has the wanted format already, so jpg becomes png.
const COVER_FORMAT: &str = "jpg>png/jpg";
const COVER_CROP: &str = r"ThumbnailsConvertor+ffmpeg_o:-vf 'crop=min(iw\,ih):min(iw\,ih)'";

/// Extra-flag options that run arbitrary commands or load code. Blocked even
/// though we never use a shell: they would let a stray request execute programs.
const BLOCKED_FLAGS: [&str; 4] = ["--exec", "--exec-before-download", "--netrc-cmd", "--plugin-dirs"];

/// A string-valued enum that (de)serializes as its exact config/UI value.
macro_rules! string_enum {
    ($name:ident, default = $def:ident, { $($var:ident => $s:literal),+ $(,)? }) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
        pub enum $name { $( #[serde(rename = $s)] $var ),+ }

        impl Default for $name {
            fn default() -> Self { $name::$def }
        }

        impl $name {
            #[allow(dead_code)]
            pub const ALL: &'static [$name] = &[$( $name::$var ),+];
            #[allow(dead_code)]
            pub fn as_str(self) -> &'static str {
                match self { $( $name::$var => $s ),+ }
            }
        }
    };
}

string_enum!(Preset, default = Best, {
    Best => "best", P1080 => "1080p", P720 => "720p", P480 => "480p", Audio => "audio",
    // The sound with cover and details, sorted by artist and album.
    Music => "music",
});
string_enum!(Language, default = Auto, { Auto => "auto", En => "en", De => "de" });
string_enum!(View, default = Download, { Download => "download", Subs => "subs", History => "history" });
string_enum!(Container, default = Mp4, { Auto => "auto", Mp4 => "mp4", Mkv => "mkv", Webm => "webm" });
string_enum!(VideoCodec, default = Auto, { Auto => "auto", H264 => "h264", H265 => "h265", Vp9 => "vp9", Av1 => "av1" });
string_enum!(AudioCodec, default = Auto, { Auto => "auto", Aac => "aac", Opus => "opus", Mp3 => "mp3", Flac => "flac" });
string_enum!(AudioFormat, default = Mp3, {
    Mp3 => "mp3", M4a => "m4a", Opus => "opus", Flac => "flac", Best => "best",
});
string_enum!(SponsorCategory, default = Sponsor, {
    Sponsor => "sponsor", Selfpromo => "selfpromo", Intro => "intro", Outro => "outro", Interaction => "interaction",
});
string_enum!(CookieBrowser, default = None, {
    None => "none", Firefox => "firefox", Chrome => "chrome", Brave => "brave", Safari => "safari", Edge => "edge",
});
string_enum!(Mode, default = Simple, { Simple => "simple", Advanced => "advanced" });
// Optional YouTube player client override (Advanced Mode). "auto" passes nothing
// and lets yt-dlp choose; forcing a client is only a workaround for edge cases.
string_enum!(PlayerClient, default = Auto, {
    Auto => "auto", DefaultClient => "default", Web => "web", Mweb => "mweb", Tv => "tv", Ios => "ios",
});

impl Preset {
    pub fn label(self) -> &'static str {
        match self {
            Preset::Best => "Best",
            Preset::P1080 => "1080p",
            Preset::P720 => "720p",
            Preset::P480 => "480p",
            Preset::Audio => "Audio Only",
            Preset::Music => "Music",
        }
    }

    pub fn is_audio(self) -> bool {
        matches!(self, Preset::Audio | Preset::Music)
    }

    pub fn format(self) -> &'static str {
        match self {
            Preset::Best => "bv*+ba/b",
            Preset::P1080 => "bv*[height<=1080]+ba/b[height<=1080]/b",
            Preset::P720 => "bv*[height<=720]+ba/b[height<=720]/b",
            Preset::P480 => "bv*[height<=480]+ba/b[height<=480]/b",
            Preset::Audio | Preset::Music => "ba/b",
        }
    }
}

// --------------------------------------------------------------------------
// Settings
// --------------------------------------------------------------------------

fn single_line(field: &str, value: &str, max_len: usize) -> ApiResult<String> {
    let value = value.trim();
    if value.contains(['\n', '\r', '\0']) {
        return Err(ApiError::field(field, "must be a single line"));
    }
    if value.chars().count() > max_len {
        return Err(ApiError::field(field, format!("must be at most {max_len} characters")));
    }
    Ok(value.to_string())
}

/// Advanced Mode settings that persist in config.json (same field names as before).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AdvancedSettings {
    pub container: Container,
    pub audio_format: AudioFormat,
    /// Of the sound in a video.
    pub audio_codec: AudioCodec,
    pub embed_metadata: bool,
    pub embed_thumbnail: bool,
    pub embed_chapters: bool,
    pub embed_subs: bool,
    pub sub_langs: String,
    pub sponsorblock_remove: Vec<SponsorCategory>,
    pub playlist: bool,
    pub output_template: String,
    pub cookies_profile: String,
    pub cookies_file: String,
    pub youtube_player_client: PlayerClient,
    /// Download speed, e.g. "2M" or "500K"; empty is no limit.
    pub limit_rate: String,
    /// "http://host:port", also https and socks; empty is a direct connection.
    pub proxy: String,
    pub extra_flags: String,
}

impl Default for AdvancedSettings {
    fn default() -> Self {
        Self {
            container: Container::Mp4,
            audio_format: AudioFormat::Mp3,
            audio_codec: AudioCodec::Auto,
            embed_metadata: false,
            embed_thumbnail: false,
            embed_chapters: false,
            embed_subs: false,
            sub_langs: DEFAULT_SUB_LANGS.into(),
            sponsorblock_remove: Vec::new(),
            playlist: false,
            output_template: DEFAULT_TEMPLATE.into(),
            cookies_profile: String::new(),
            cookies_file: String::new(),
            youtube_player_client: PlayerClient::Auto,
            limit_rate: String::new(),
            proxy: String::new(),
            extra_flags: String::new(),
        }
    }
}

impl AdvancedSettings {
    /// Normalize (trim, dedupe) and validate in place.
    pub fn validate(&mut self) -> ApiResult<()> {
        self.sub_langs = single_line("sub_langs", &self.sub_langs, 200)?;
        if self.sub_langs.chars().any(char::is_whitespace) {
            return Err(ApiError::field("sub_langs", "must not contain spaces (use commas, e.g. en.*,de)"));
        }
        // Stable order, deduplicated.
        self.sponsorblock_remove = SponsorCategory::ALL
            .iter()
            .copied()
            .filter(|c| self.sponsorblock_remove.contains(c))
            .collect();
        self.output_template = single_line("output_template", &self.output_template, 500)?;
        self.cookies_profile = single_line("cookies_profile", &self.cookies_profile, 300)?;
        self.cookies_file = single_line("cookies_file", &self.cookies_file, 1000)?;
        self.limit_rate = parse_rate(&single_line("speed_limit", &self.limit_rate, 40)?)?;
        self.proxy = parse_proxy(&single_line("proxy", &self.proxy, 500)?)?;
        self.extra_flags = single_line("extra_flags", &self.extra_flags, 2000)?;
        Ok(())
    }
}

/// "2 MB/s", "1,5m" or "500K" the way yt-dlp reads it. A bare small number would
/// mean bytes per second, which nobody wants.
fn parse_rate(raw: &str) -> ApiResult<String> {
    static RATE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^([0-9]+(?:[.,][0-9]+)?)\s*([KMG]?)(?:i?B)?(?:/s)?$").unwrap());
    if raw.is_empty() {
        return Ok(String::new());
    }
    let bad = || ApiError::field("speed_limit", "use a number with K or M, e.g. 500K or 2M");
    let c = RATE.captures(raw).ok_or_else(bad)?;
    let number = c[1].replace(',', ".");
    let unit = c[2].to_uppercase();
    let factor = match unit.as_str() {
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        _ => 1.0,
    };
    if number.parse::<f64>().map_err(|_| bad())? * factor < 1024.0 {
        return Err(bad());
    }
    Ok(format!("{number}{unit}"))
}

/// A proxy address with its scheme; "host:port" is an HTTP proxy.
fn parse_proxy(raw: &str) -> ApiResult<String> {
    if raw.is_empty() {
        return Ok(String::new());
    }
    let bad = || ApiError::field("proxy", "use an address such as http://host:8080 or socks5://host:1080");
    let full = if raw.contains("://") { raw.to_string() } else { format!("http://{raw}") };
    if full.chars().any(char::is_whitespace) {
        return Err(bad());
    }
    let url = Url::parse(&full).map_err(|_| bad())?;
    let known = matches!(url.scheme(), "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h");
    let bare = matches!(url.path(), "" | "/") && url.query().is_none() && url.fragment().is_none();
    if !known || !bare || url.host_str().is_none_or(str::is_empty) {
        return Err(bad());
    }
    Ok(full.trim_end_matches('/').to_string())
}

/// Everything needed to build one yt-dlp invocation.
///
/// Advanced fields are ignored unless mode == advanced, so Simple Mode keeps
/// its fixed behaviour (mp4 merge, mp3 audio, single video).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadOptions {
    pub url: String,
    pub output_dir: String,
    /// Sort files into a folder per channel below `output_dir`.
    pub channel_folders: bool,
    pub preset: Preset,
    /// The finished video has this codec, converted if need be.
    pub video_codec: VideoCodec,
    pub mode: Mode,
    pub cookies_browser: CookieBrowser,
    pub format_id: String,
    pub playlist_items: String,
    /// Download only this part of the video: "90", "1:30" or "1:02:03.5".
    /// An empty start is the beginning, an empty end the end of the video.
    pub clip_start: String,
    pub clip_end: String,
    /// Re-encode around the cuts so the clip starts exactly at `clip_start`.
    pub clip_exact: bool,
    /// Refuse to download anything if the link turns out to be a list.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub single_only: bool,
    #[serde(flatten)]
    pub adv: AdvancedSettings,
}

impl DownloadOptions {
    pub fn advanced(&self) -> bool {
        self.mode == Mode::Advanced
    }

    pub fn is_playlist(&self) -> bool {
        self.advanced() && self.adv.playlist
    }

    /// Whether the link of an album or playlist means all of its songs. A video's
    /// link that also names a list still means the one video.
    pub fn takes_lists(&self) -> bool {
        self.is_playlist() || (self.preset == Preset::Music && !self.single_only)
    }

    pub fn validate(&mut self) -> ApiResult<()> {
        self.url = single_line("url", &self.url, 4000)?;
        self.output_dir = single_line("output_dir", &self.output_dir, 4000)?;
        self.format_id = single_line("format_id", &self.format_id, 200)?;
        if self.format_id.chars().any(char::is_whitespace) {
            return Err(ApiError::field("format_id", "must not contain spaces"));
        }
        self.playlist_items = single_line("playlist_items", &self.playlist_items, 20_000)?.replace(' ', "");
        if !self.playlist_items.chars().all(|c| c.is_ascii_digit() || ",:-".contains(c)) {
            return Err(ApiError::field("playlist_items", "use numbers, ranges and commas, e.g. \"1-5,8\""));
        }
        self.clip_start = single_line("clip_start", &self.clip_start, 20)?;
        self.clip_end = single_line("clip_end", &self.clip_end, 20)?;
        self.adv.validate()?;
        // ffmpeg downloads clips and would go around a SOCKS proxy.
        if self.clip()?.is_some() && self.proxy().starts_with("socks") {
            return Err(ApiError::field("proxy", "clips need an HTTP proxy, SOCKS does not work for them"));
        }
        Ok(())
    }

    /// Flags of the user that choose formats themselves, and win.
    fn formats_by_flags(&self) -> bool {
        let long = ["--format", "--format-sort", "--recode-video", "--remux-video", "--merge-output-format"];
        let flags = shlex::split(&self.adv.extra_flags).unwrap_or_default();
        self.advanced()
            && flags.iter().any(|flag| {
                let name = flag.split('=').next().unwrap_or("");
                // yt-dlp takes shortened names, and "-fbest" in one.
                let short = !flag.starts_with("--") && (flag.starts_with("-f") || flag.starts_with("-S"));
                short || (name.len() > 6 && long.iter().any(|l| l.starts_with(name)))
            })
    }

    /// The codecs the finished file must have; None if nothing is chosen.
    pub fn target(&self) -> Option<Target> {
        let (audio, container) = match self.advanced() {
            true => (self.adv.audio_codec, self.adv.container),
            false => (AudioCodec::Auto, Container::Mp4),
        };
        let chosen = self.video_codec != VideoCodec::Auto || audio != AudioCodec::Auto;
        (chosen && !self.preset.is_audio() && !self.formats_by_flags())
            .then(|| Target::new(self.video_codec, audio, container))
    }

    /// The proxy in use; empty for none. The extra flags win, as in yt-dlp.
    fn proxy(&self) -> String {
        if !self.advanced() {
            return String::new();
        }
        let flags = shlex::split(&self.adv.extra_flags).unwrap_or_default();
        flag_values(&flags, &["--proxy"]).pop().unwrap_or_else(|| self.adv.proxy.clone())
    }

    /// What must not show up in logs, messages or the command preview.
    pub fn secrets(&self) -> Secrets {
        let mut found = Vec::new();
        if self.advanced() {
            let flags = shlex::split(&self.adv.extra_flags).unwrap_or_default();
            let passwords = ["--password", "-p", "--video-password", "--ap-password", "--twofactor", "-2"];
            found.extend(flag_values(&flags, &passwords));
            let mut proxies = flag_values(&flags, &["--proxy"]);
            proxies.push(self.adv.proxy.clone());
            for proxy in proxies {
                let host = proxy.split_once("://").map_or(proxy.as_str(), |(_, rest)| rest);
                let Some((login, _)) = host.rsplit_once('@') else { continue };
                found.push(format!("{login}@"));
                let password = login.split_once(':').map_or(login, |(_, p)| p);
                // Libraries may print it decoded; short ones would hit ordinary words.
                let decoded = percent_decode(password);
                found.extend([password.to_string(), decoded].into_iter().filter(|p| p.chars().count() > 3));
            }
        }
        found.retain(|s| !s.is_empty());
        found.sort_by_key(|s| std::cmp::Reverse(s.len()));
        found.dedup();
        Secrets(found)
    }

    /// The part of the video to download; None is all of it.
    pub fn clip(&self) -> ApiResult<Option<Clip>> {
        let start = parse_time("clip_start", &self.clip_start)?.unwrap_or(0.0);
        let end = parse_time("clip_end", &self.clip_end)?;
        if end.is_some_and(|end| end <= start) {
            return Err(ApiError::field("clip_end", "must be after the start"));
        }
        Ok((start > 0.0 || end.is_some()).then_some(Clip { start, end }))
    }
}

/// The values of these flags, given as "--flag value" or "--flag=value".
fn flag_values(flags: &[String], names: &[&str]) -> Vec<String> {
    let mut found = Vec::new();
    for (i, flag) in flags.iter().enumerate() {
        if names.contains(&flag.as_str()) {
            found.extend(flags.get(i + 1).cloned());
        } else if let Some((name, value)) = flag.split_once('=') {
            found.extend(names.contains(&name).then(|| value.to_string()));
        }
    }
    found
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Passwords of one download.
#[derive(Debug, Clone, Default)]
pub struct Secrets(Vec<String>);

impl Secrets {
    pub fn hide(&self, text: &str) -> String {
        self.0.iter().fold(text.to_string(), |t, s| t.replace(s.as_str(), if s.ends_with('@') { "***@" } else { "***" }))
    }
}

// --------------------------------------------------------------------------
// Clips
// --------------------------------------------------------------------------

/// A time range in seconds; no end means "to the end of the video".
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clip {
    pub start: f64,
    pub end: Option<f64>,
}

/// Parse "90", "1:30", "1:02:03" or "1:02:03.5" into seconds; empty is None.
fn parse_time(field: &str, raw: &str) -> ApiResult<Option<f64>> {
    static TIME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:(?:([0-9]+):)?([0-9]{1,2}):)?([0-9]+(?:\.[0-9]{1,3})?)$").unwrap());
    let raw = raw.trim();
    if raw.is_empty() {
        return Ok(None);
    }
    let bad = || ApiError::field(field, "use seconds or a time such as 1:30 or 1:02:03");
    let c = TIME.captures(raw).ok_or_else(bad)?;
    let part = |i: usize| c.get(i).map(|m| m.as_str().parse::<f64>().unwrap_or(0.0));
    let (hours, minutes, seconds) = (part(1), part(2), part(3).unwrap_or(0.0));
    if (hours.is_some() && minutes >= Some(60.0)) || (minutes.is_some() && seconds >= 60.0) {
        return Err(bad());
    }
    Ok(Some(hours.unwrap_or(0.0) * 3600.0 + minutes.unwrap_or(0.0) * 60.0 + seconds))
}

/// Hours, minutes and seconds, the latter with any fraction ("3.5").
fn hms(time: f64) -> (u64, u64, String) {
    let ms = (time * 1000.0).round() as u64;
    let (secs, frac) = (ms / 1000, ms % 1000);
    let mut s = format!("{:02}", secs % 60);
    if frac != 0 {
        s.push_str(format!(".{frac:03}").trim_end_matches('0'));
    }
    (secs / 3600, secs / 60 % 60, s)
}

impl Clip {
    fn text(&self, time: fn(f64) -> String, end: &str) -> String {
        format!("{}-{}", time(self.start), self.end.map_or(end.to_string(), time))
    }

    /// "1:30-2:45", as shown in the queue and understood by yt-dlp.
    fn label(&self, end: &str) -> String {
        self.text(
            |t| match hms(t) {
                (0, m, s) => format!("{m}:{s}"),
                (h, m, s) => format!("{h}:{m:02}:{s}"),
            },
            end,
        )
    }

    /// The same without colons, which Windows does not allow in file names.
    fn file_label(&self) -> String {
        self.text(
            |t| match hms(t) {
                (0, m, s) => format!("{m}m{s}s"),
                (h, m, s) => format!("{h}h{m:02}m{s}s"),
            },
            "end",
        )
    }

    /// Name clips after their range: under the video's own name yt-dlp would
    /// take an earlier full download (or another clip) for this one and skip it.
    fn template(&self, template: &str, exact: bool) -> String {
        if template.contains("%(section_") {
            return template.to_string();
        }
        let exact = if exact { " exact" } else { "" };
        with_note(template, &format!("clip {}{exact}", self.file_label()))
    }
}

/// "name.%(ext)s" → "name (note).%(ext)s".
fn with_note(template: &str, note: &str) -> String {
    match template.rfind(".%(ext)s") {
        Some(at) => format!("{} ({note}){}", &template[..at], &template[at..]),
        None => template.to_string(),
    }
}

/// Put the files into a folder per channel, unless the user's own template
/// already does or leaves the output folder.
fn in_channel_folder(template: &str) -> String {
    let folders = template.rfind(['/', '\\']).map_or("", |at| &template[..at]);
    let sorted = folders.contains("%(channel") || folders.contains("%(uploader");
    let elsewhere = template.starts_with(['/', '\\', '~', '$']) || template.as_bytes().get(1) == Some(&b':');
    if sorted || elsewhere { template.to_string() } else { format!("{CHANNEL_FOLDER}/{template}") }
}

/// `DownloadOptions` plus the title/thumbnail the UI already fetched.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct EnqueueRequest {
    #[serde(flatten)]
    pub opts: DownloadOptions,
    pub title: Option<String>,
    pub thumbnail: Option<String>,
}

impl EnqueueRequest {
    pub fn validate(&mut self) -> ApiResult<()> {
        for (field, value, max) in [("title", &self.title, 1000), ("thumbnail", &self.thumbnail, 4000)] {
            if value.as_ref().is_some_and(|v| v.chars().count() > max) {
                return Err(ApiError::field(field, format!("must be at most {max} characters")));
            }
        }
        self.opts.validate()
    }
}

// --------------------------------------------------------------------------
// URLs and paths
// --------------------------------------------------------------------------

// Bilibili's localized paths (/en/video/BV..., /ja/video/..., /zh-Hant/bangumi/...)
// are not matched by yt-dlp's Bilibili extractor, which then falls back to the
// generic HTML extractor and fails; nor is the mobile site. Rewrite them to the
// canonical path.
static BILIBILI_LOCALIZED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)^https?://(?:(?:www\.)?bilibili\.com/[a-z]{2}(?:-[A-Za-z]+)?|m\.bilibili\.com(?:/[a-z]{2}(?:-[A-Za-z]+)?)?)/(video|bangumi)/(.*)$").unwrap()
});

/// Rewrite URLs yt-dlp would mis-handle into their canonical form.
pub fn normalize_url(url: &str) -> String {
    let url = url.trim();
    match BILIBILI_LOCALIZED.captures(url) {
        Some(c) => format!("https://www.bilibili.com/{}/{}", c[1].to_lowercase(), &c[2]),
        None => url.to_string(),
    }
}

pub fn validate_url(url: &str) -> ApiResult<String> {
    let url = url.trim();
    let lower = url.to_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return Err(ApiError::new("URL must start with http:// or https://"));
    }
    if url.chars().any(char::is_whitespace) {
        return Err(ApiError::new("URL must not contain whitespace"));
    }
    Ok(normalize_url(url))
}

static VAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    if cfg!(windows) {
        Regex::new(r"\$(\w+)|\$\{([^}]*)\}|%([^%]+)%").unwrap()
    } else {
        Regex::new(r"\$(\w+)|\$\{([^}]*)\}").unwrap()
    }
});

/// `~` and `$VAR` / `${VAR}` (and `%VAR%` on Windows) expansion; unknown
/// variables are left as they are. Redundant separators are dropped.
pub fn expand(raw: &str) -> PathBuf {
    let raw = raw.trim();
    let expanded = VAR_RE.replace_all(raw, |c: &regex::Captures| {
        let name = c.get(1).or(c.get(2)).or(c.get(3)).map_or("", |m| m.as_str());
        std::env::var(name).unwrap_or_else(|_| c[0].to_string())
    });
    let path = if expanded == "~" {
        paths::home_dir()
    } else if let Some(rest) = expanded.strip_prefix("~/").or_else(|| {
        if cfg!(windows) { expanded.strip_prefix("~\\") } else { None }
    }) {
        paths::home_dir().join(rest)
    } else {
        PathBuf::from(expanded.as_ref())
    };
    path.components().filter(|c| *c != Component::CurDir).collect()
}

fn is_writable_dir(path: &Path) -> bool {
    let probe = path.join(format!(".ytdlp-gui-write-test-{}", uuid::Uuid::new_v4().simple()));
    match std::fs::File::create(&probe) {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn resolve_output_dir(raw: &str) -> ApiResult<PathBuf> {
    if raw.trim().is_empty() {
        return Err(ApiError::new("Output folder is required"));
    }
    let path = expand(raw);
    if !path.is_absolute() {
        return Err(ApiError::new("Output folder must be an absolute path (or start with ~)"));
    }
    std::fs::create_dir_all(&path).map_err(|e| ApiError::new(format!("Cannot create output folder: {e}")))?;
    if !is_writable_dir(&path) {
        return Err(ApiError::new("Output folder is not writable"));
    }
    Ok(path)
}

// --------------------------------------------------------------------------
// Command building
// --------------------------------------------------------------------------

/// Split user flags like a POSIX shell would, without ever invoking one.
pub fn parse_extra_flags(raw: &str) -> ApiResult<Vec<String>> {
    if raw.trim().is_empty() {
        return Ok(Vec::new());
    }
    let tokens = shlex::split(raw).ok_or_else(|| ApiError::new("Extra CLI flags: No closing quotation"))?;
    for tok in &tokens {
        if tok == "--" {
            return Err(ApiError::new("Extra CLI flags: \"--\" is not allowed"));
        }
        let name = tok.split('=').next().unwrap_or("").to_lowercase();
        // Also catches unambiguous abbreviations such as --exe.
        if name.starts_with("--") && name.len() > 3 && BLOCKED_FLAGS.iter().any(|b| b.starts_with(&name)) {
            return Err(ApiError::new(format!("Extra CLI flags: {name} is blocked (it runs external commands)")));
        }
    }
    Ok(tokens)
}

impl DownloadOptions {
    /// Whether yt-dlp is given cookies (browser or cookies.txt).
    pub fn uses_cookies(&self) -> bool {
        cookies_browser_arg(self).is_some() || (self.advanced() && !self.adv.cookies_file.trim().is_empty())
    }
}

/// Whether Safari's cookies can be read. macOS keeps them closed to most apps, and
/// yt-dlp would then give up on every link. Looks where yt-dlp does.
pub fn safari_readable(home: &Path) -> bool {
    let files = ["Library/Cookies", "Library/Containers/com.apple.Safari/Data/Library/Cookies"]
        .map(|dir| home.join(dir).join("Cookies.binarycookies"));
    files.iter().find(|f| f.is_file()).is_some_and(|f| std::fs::File::open(f).is_ok())
}

/// The browser whose cookies yt-dlp gets. Without Safari's it goes on without any:
/// most videos need none.
fn cookies_browser_arg(o: &DownloadOptions) -> Option<String> {
    if o.cookies_browser == CookieBrowser::None {
        return None;
    }
    let browser = o.cookies_browser.as_str();
    let mut profile = if o.advanced() { o.adv.cookies_profile.trim() } else { "" };
    // For Safari, the profile is the path of a cookie file: the user's explicit choice.
    if o.cookies_browser == CookieBrowser::Safari
        && profile.is_empty()
        && !dirs::home_dir().is_some_and(|home| safari_readable(&home))
    {
        return None;
    }
    // Accept both "Profile 1" and "chrome:Profile 1".
    let prefix = format!("{browser}:");
    if profile.len() >= prefix.len() && profile[..prefix.len()].eq_ignore_ascii_case(&prefix) {
        profile = &profile[prefix.len()..];
    }
    // yt-dlp only looks in the browser's standard location. On Linux, point it
    // at a Flatpak/Snap/Beta install instead when that is where the data is.
    // A path given as the profile is the user's explicit choice: leave it.
    let is_path = profile.contains('/') || profile.contains('\\') || profile.starts_with('~');
    if !is_path {
        if let Some(dir) = paths::browser_data_dir_override(browser) {
            let dir = if profile.is_empty() { dir } else { dir.join(profile) };
            return Some(format!("{browser}:{}", dir.display()));
        }
    }
    Some(if profile.is_empty() { browser.to_string() } else { format!("{browser}:{profile}") })
}

fn cookies_file_arg(o: &DownloadOptions, check: bool) -> ApiResult<Option<String>> {
    if !o.advanced() || o.adv.cookies_file.trim().is_empty() {
        return Ok(None);
    }
    let path = expand(&o.adv.cookies_file);
    if check && !path.is_file() {
        return Err(ApiError::new(format!("Cookies file not found: {}", path.display())));
    }
    Ok(Some(path.to_string_lossy().into_owned()))
}

/// Cookies, proxy and client: what every request to a site needs.
pub fn auth_args(o: &DownloadOptions, check: bool) -> ApiResult<Vec<String>> {
    let mut args = Vec::new();
    if let Some(file) = cookies_file_arg(o, check)? {
        args.extend(["--cookies".to_string(), file]);
    }
    if let Some(browser) = cookies_browser_arg(o) {
        args.extend(["--cookies-from-browser".to_string(), browser]);
    }
    if o.advanced() && !o.adv.proxy.is_empty() {
        args.extend(["--proxy".to_string(), o.adv.proxy.clone()]);
    }
    // Only when explicitly chosen: player_client=web trips a yt-dlp bug
    // (UnboundLocalError: new_player_ytcfg) and current yt-dlp already picks a
    // client that works with authenticated requests.
    if o.advanced() && o.adv.youtube_player_client != PlayerClient::Auto {
        args.extend([
            "--extractor-args".to_string(),
            format!("youtube:player_client={}", o.adv.youtube_player_client.as_str()),
        ]);
    }
    Ok(args)
}

/// The options the UI controls: everything between `yt-dlp` and `-- URL`.
pub fn build_user_args(o: &DownloadOptions, output_dir: &str, check: bool, bins: &Binaries) -> ApiResult<Vec<String>> {
    let adv = o.advanced();
    let a = &o.adv;
    let clip = o.clip()?;
    let mut args = bins.tool_args();
    let s = |v: &str| v.to_string();

    let music = o.preset == Preset::Music;
    args.push(s(if o.is_playlist() { "--yes-playlist" } else { "--no-playlist" }));
    if o.takes_lists() && !o.playlist_items.is_empty() {
        args.extend([s("--playlist-items"), o.playlist_items.clone()]);
    }

    let template = if music {
        args.extend(MUSIC_FIELDS.iter().flat_map(|rule| [s("--parse-metadata"), s(rule)]));
        MUSIC_TEMPLATE
    } else if !adv {
        SIMPLE_TEMPLATE
    } else if a.output_template.is_empty() {
        DEFAULT_TEMPLATE
    } else {
        &a.output_template
    };
    let mut template = clip.map_or_else(|| s(template), |c| c.template(template, o.clip_exact));
    let target = o.target();
    if let Some(target) = &target {
        template = with_note(&template, &target.label());
    }
    if o.channel_folders && !music {
        let sorted = in_channel_folder(&template);
        if sorted != template {
            args.extend([s("--parse-metadata"), s(CHANNEL_NAME)]);
            template = sorted;
        }
    }
    args.extend([s("-P"), s(output_dir), s("-o"), template]);

    let fmt = if adv && !o.format_id.is_empty() { o.format_id.as_str() } else { o.preset.format() };
    args.extend([s("-f"), s(fmt)]);
    if let Some(target) = &target {
        args.extend([s("-S"), target.sort()]);
    }

    if let Some(clip) = clip {
        args.extend([s("--download-sections"), format!("*{}", clip.label("inf"))]);
        if o.clip_exact {
            args.push(s("--force-keyframes-at-cuts"));
        }
    }

    let audio_only = o.preset.is_audio();
    if audio_only {
        let format = a.audio_format.as_str();
        args.extend([s("-x"), s("--audio-format"), s(format), s("--audio-quality"), s("0")]);
    } else {
        let container = if adv { a.container } else { Container::Mp4 };
        let own = (container != Container::Auto).then_some(container.as_str());
        if let Some(format) = target.map_or(own, |t| t.merge_format()) {
            args.extend([s("--merge-output-format"), s(format)]);
        }
    }

    if music {
        args.extend([s("--embed-metadata"), s("--embed-thumbnail")]);
        if !(adv && a.embed_chapters) || clip.is_some() {
            args.push(s("--no-embed-chapters"));
        }
        args.extend([s("--convert-thumbnails"), s(COVER_FORMAT), s("--ppa"), s(COVER_CROP)]);
    }
    if adv {
        if a.embed_metadata && !music {
            args.push(s("--embed-metadata"));
            if clip.is_some() {
                args.push(s("--no-embed-chapters")); // --embed-metadata implies them
            }
        }
        if a.embed_thumbnail && !music {
            args.push(s("--embed-thumbnail"));
        }
        // yt-dlp does not shift chapters, subtitles or SponsorBlock segments to
        // a clip's start: they would land (or cut) in the wrong places.
        if a.embed_chapters && clip.is_none() {
            args.push(s("--embed-chapters"));
        }
        if a.embed_subs && !audio_only && clip.is_none() {
            let langs = if a.sub_langs.is_empty() { DEFAULT_SUB_LANGS } else { &a.sub_langs };
            args.extend([s("--write-subs"), s("--write-auto-subs"), s("--embed-subs"), s("--sub-langs"), s(langs)]);
        }
        if !a.sponsorblock_remove.is_empty() && clip.is_none() {
            let cats: Vec<&str> = a.sponsorblock_remove.iter().map(|c| c.as_str()).collect();
            args.extend([s("--sponsorblock-remove"), cats.join(",")]);
        }
        if !a.limit_rate.is_empty() {
            args.extend([s("--limit-rate"), a.limit_rate.clone()]);
        }
    }

    args.extend(auth_args(o, check)?);
    if adv {
        args.extend(parse_extra_flags(&a.extra_flags)?);
    }
    Ok(args)
}

/// Machine-readable progress line. Raw numeric fields; missing ones print "NA".
/// The title goes last because it may itself contain "|".
pub const PROGRESS_PREFIX: &str = "__PROG__";
pub const FILEPATH_PREFIX: &str = "__FILE__";
pub const TITLE_PREFIX: &str = "__TITLE__";
/// Which video the following files belong to: extractor key and ID.
pub const VIDEO_PREFIX: &str = "__VIDEO__";
/// Who published it, as JSON.
pub const ACCOUNT_PREFIX: &str = "__ACCOUNT__";

fn progress_template() -> String {
    let fields = [
        "%(progress.status)s",
        "%(progress.downloaded_bytes)s",
        "%(progress.total_bytes)s",
        "%(progress.total_bytes_estimate)s",
        "%(progress.speed)s",
        "%(progress.eta)s",
        "%(info.format_id)s",
        "%(info.playlist_index)s",
        "%(info.n_entries)s",
        "%(info.title)s",
    ];
    format!("download:{PROGRESS_PREFIX}|{}", fields.join("|"))
}

/// Flags the GUI needs to follow progress. Placed after user flags so they win.
fn gui_flags() -> Vec<String> {
    vec![
        "--newline".into(),
        "--no-colors".into(),
        "--progress".into(),
        "--progress-template".into(),
        progress_template(),
        "--progress-delta".into(),
        "0.25".into(), // throttle progress lines to ~4/s
        "--print".into(),
        format!("video:{ACCOUNT_PREFIX}%(.{{extractor_key,uploader,uploader_id,uploader_url,channel,channel_url}})j"),
        "--print".into(),
        format!("video:{TITLE_PREFIX}%(title)s"), // title even when the file already exists
        "--print".into(),
        format!("video:{VIDEO_PREFIX}%(extractor_key)s %(id)s"),
        "--print".into(),
        format!("after_move:{FILEPATH_PREFIX}%(filepath)s"),
        "--no-quiet".into(), // --print implies --quiet; keep normal status lines
    ]
}

pub fn build_download_cmd(o: &DownloadOptions, output_dir: &Path, bins: &Binaries) -> ApiResult<Vec<String>> {
    let url = validate_url(&o.url)?;
    let mut cmd = vec![bins.ytdlp_program().to_string_lossy().into_owned()];
    cmd.extend(build_user_args(o, &output_dir.to_string_lossy(), true, bins)?);
    cmd.extend(gui_flags());
    if o.single_only {
        cmd.extend(["--playlist-items".to_string(), "0".to_string()]); // no effect on a single video
    }
    cmd.extend(["--".to_string(), url]);
    Ok(cmd)
}

/// Python's shlex.quote: POSIX-shell-safe single quoting.
pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    let safe = s.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\"'\"'"))
    }
}

/// The command as a user would type it (GUI progress flags omitted).
pub fn preview_command(o: &DownloadOptions, bins: &Binaries) -> ApiResult<Value> {
    let out = o.output_dir.trim();
    let output_dir = if out.is_empty() { "<OUTPUT_DIR>".to_string() } else { expand(out).to_string_lossy().into_owned() };
    let args = build_user_args(o, &output_dir, false, bins)?;
    let url = normalize_url(&o.url);
    let url = if url.is_empty() { "<URL>".to_string() } else { url };
    let mut warnings = Vec::new();
    if o.advanced() {
        let a = &o.adv;
        if !a.cookies_file.trim().is_empty() && !expand(&a.cookies_file).is_file() {
            warnings.push("Cookies file not found");
        }
        if a.embed_thumbnail && o.target().map_or(a.container, |t| t.container) == Container::Webm && !o.preset.is_audio() {
            warnings.push("Thumbnails cannot be embedded in webm");
        }
        if !o.format_id.is_empty() && o.preset.is_audio() {
            warnings.push("Manual format overrides the Audio Only selection; audio is still extracted");
        }
        if o.clip()?.is_some() && (a.embed_chapters || a.embed_subs || !a.sponsorblock_remove.is_empty()) {
            warnings.push("Chapters, subtitles and SponsorBlock are skipped for clips: their times refer to the full video");
        }
    }
    if !o.preset.is_audio() && o.advanced() {
        match o.target() {
            Some(t) if o.adv.container != Container::Auto && t.container != o.adv.container => warnings.push(match t.container {
                Container::Mp4 => "The chosen container cannot hold this codec, so the file becomes mp4",
                Container::Webm => "The chosen container cannot hold this codec, so the file becomes webm",
                _ => "The chosen container cannot hold these codecs, so the file becomes mkv",
            }),
            None if o.video_codec != VideoCodec::Auto || o.adv.audio_codec != AudioCodec::Auto => {
                warnings.push("The extra flags choose the format, so the chosen codec is not applied");
            }
            _ => {}
        }
    }
    if o.advanced() && !o.adv.limit_rate.is_empty() && o.clip()?.is_some() {
        warnings.push("The speed limit does not apply to clips: ffmpeg downloads them");
    }
    let secrets = o.secrets();
    let mut argv = vec!["yt-dlp".to_string()];
    argv.extend(args.iter().map(|a| secrets.hide(a)));
    argv.extend(["--".to_string(), url]);
    let command = argv.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
    Ok(json!({ "command": command, "argv": argv, "warnings": warnings }))
}

/// Short label for the queue list, e.g. "1080p · mkv · playlist".
pub fn describe(o: &DownloadOptions) -> String {
    let adv = o.advanced();
    let a = &o.adv;
    let mut parts = vec![if adv && !o.format_id.is_empty() {
        format!("format {}", o.format_id)
    } else {
        o.preset.label().to_string()
    }];
    if o.preset.is_audio() {
        parts.push(match a.audio_format {
            AudioFormat::Best => "original".into(),
            other => other.as_str().to_string(),
        });
    } else {
        let target = o.target();
        let container = target.map_or(if adv { a.container } else { Container::Mp4 }, |t| t.container);
        parts.push(container.as_str().to_string());
        parts.extend(target.map(|t| t.label()));
    }
    let clip = o.clip().ok().flatten();
    if let Some(clip) = clip {
        parts.push(format!("clip {}", clip.label("end")));
    }
    if adv && a.playlist {
        parts.push(format!("playlist {}", o.playlist_items).trim().to_string());
    }
    if adv && !a.sponsorblock_remove.is_empty() && clip.is_none() {
        parts.push("sponsorblock".into());
    }
    if adv && a.embed_subs && !o.preset.is_audio() && clip.is_none() {
        parts.push(format!("subs {}", a.sub_langs));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_is_sorted_and_labelled() {
        let mut o = DownloadOptions { preset: Preset::Music, channel_folders: true, ..Default::default() };
        let args = |o: &DownloadOptions| build_user_args(o, "/out", false, &Binaries::default()).unwrap();
        let has = |args: &[String], pair: [&str; 2]| args.windows(2).any(|w| w == pair);
        let simple = args(&o);
        assert!(has(&simple, ["-o", MUSIC_TEMPLATE]) && has(&simple, ["--audio-format", "mp3"]) && has(&simple, ["-f", "ba/b"]));
        assert!(has(&simple, ["--convert-thumbnails", COVER_FORMAT]) && has(&simple, ["--ppa", COVER_CROP]));
        for flag in ["-x", "--no-playlist", "--embed-metadata", "--embed-thumbnail", "--no-embed-chapters"] {
            assert_eq!(simple.iter().filter(|a| *a == flag).count(), 1, "{flag}");
        }
        assert_eq!(simple.iter().filter(|a| *a == "--parse-metadata").count(), MUSIC_FIELDS.len(), "no channel folder");
        assert!(o.takes_lists() && !o.is_playlist() && o.target().is_none());

        // Ticked songs of an album, and the settings of Advanced.
        o.playlist_items = "1,3".into();
        assert!(has(&args(&o), ["--playlist-items", "1,3"]));
        o.mode = Mode::Advanced;
        o.adv = AdvancedSettings { embed_metadata: true, embed_thumbnail: true, embed_chapters: true, audio_format: AudioFormat::Opus, ..o.adv };
        let advanced = args(&o);
        for flag in ["--embed-metadata", "--embed-thumbnail", "--embed-chapters"] {
            assert_eq!(advanced.iter().filter(|a| *a == flag).count(), 1, "{flag}");
        }
        assert!(has(&advanced, ["--audio-format", "opus"]) && has(&advanced, ["-o", MUSIC_TEMPLATE]));
        assert!(!advanced.contains(&"--no-embed-chapters".into()));
        // The patterns stay in FROM: yt-dlp splits at the first colon.
        assert!(MUSIC_FIELDS.iter().all(|rule| rule.split_once(':').is_some_and(|(from, to)| from.ends_with('s') && to.contains("(?P<"))));
        assert!(!args(&DownloadOptions { preset: Preset::Audio, ..o }).contains(&"--convert-thumbnails".into()));
    }

    #[test]
    fn goes_on_without_the_cookies_of_safari_if_they_are_closed() {
        let home = std::env::temp_dir().join(format!("ytdlp-gui-safari-{}", std::process::id()));
        assert!(!safari_readable(&home));
        let dir = home.join("Library/Containers/com.apple.Safari/Data/Library/Cookies");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("Cookies.binarycookies");
        std::fs::write(&file, "cook").unwrap();
        assert!(safari_readable(&home));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o0)).unwrap();
            // The administrator may read everything.
            assert_eq!(safari_readable(&home), std::fs::read(&file).is_ok());
        }
        std::fs::remove_dir_all(&home).unwrap();
        #[cfg(not(target_os = "macos"))]
        {
            let mut o = DownloadOptions { cookies_browser: CookieBrowser::Safari, ..Default::default() };
            assert!(!o.uses_cookies() && auth_args(&o, false).unwrap().is_empty());
            o.cookies_browser = CookieBrowser::Firefox;
            assert!(o.uses_cookies() && auth_args(&o, false).unwrap()[0] == "--cookies-from-browser");
        }
    }

    #[test]
    fn bilibili_normalization() {
        let cases = [
            ("https://www.bilibili.com/en/video/BV1GJ411x7h7/?p=2", "https://www.bilibili.com/video/BV1GJ411x7h7/?p=2"),
            ("https://bilibili.com/ja/video/BV1GJ411x7h7", "https://www.bilibili.com/video/BV1GJ411x7h7"),
            ("http://www.bilibili.com/zh-Hant/bangumi/play/ep123", "https://www.bilibili.com/bangumi/play/ep123"),
            ("https://www.bilibili.com/video/BV1GJ411x7h7", "https://www.bilibili.com/video/BV1GJ411x7h7"),
            ("https://m.bilibili.com/video/BV1GJ411x7h7?p=1", "https://www.bilibili.com/video/BV1GJ411x7h7?p=1"),
            ("https://www.bilibili.com/en/anime", "https://www.bilibili.com/en/anime"),
            ("https://space.bilibili.com/en/video/x", "https://space.bilibili.com/en/video/x"),
            ("https://www.youtube.com/en/video/x", "https://www.youtube.com/en/video/x"),
            ("https://notbilibili.com/en/video/x", "https://notbilibili.com/en/video/x"),
        ];
        for (input, want) in cases {
            assert_eq!(normalize_url(input), want, "{input}");
        }
    }

    #[test]
    fn blocked_flags() {
        assert!(parse_extra_flags("--exec 'rm -rf /'").is_err());
        assert!(parse_extra_flags("--exe=x").is_err());
        assert!(parse_extra_flags("-- x").is_err());
        assert!(parse_extra_flags("--limit-rate 1M 'a b'").unwrap() == vec!["--limit-rate", "1M", "a b"]);
        assert!(parse_extra_flags("'unterminated").is_err());
    }

    #[test]
    fn speed_limit_and_proxy_are_checked_and_tidied() {
        let rate = |s: &str| parse_rate(s).ok();
        for (raw, want) in [("2M", "2M"), ("1,5 mb/s", "1.5M"), ("500k", "500K"), ("800KiB/s", "800K"), ("2000000", "2000000"), ("", "")] {
            assert_eq!(rate(raw).as_deref(), Some(want), "{raw}");
        }
        for bad in ["5", "0M", "fast", "-1M", "2T", "1M --exec x"] {
            assert_eq!(rate(bad), None, "{bad}");
        }
        let proxy = |s: &str| parse_proxy(s).ok();
        for (raw, want) in [("host:8080", "http://host:8080"), ("socks5://u:p%40w@10.0.0.1:1080/", "socks5://u:p%40w@10.0.0.1:1080"), ("http://[::1]:3128", "http://[::1]:3128"), ("", "")] {
            assert_eq!(proxy(raw).as_deref(), Some(want), "{raw}");
        }
        for bad in ["ftp://host:1", "http://", "http://host/path", "http://host:99999", "http://a b", "host:8080?x"] {
            assert_eq!(proxy(bad), None, "{bad}");
        }
    }

    #[test]
    fn channel_folders_go_in_front_of_the_name() {
        let folder = |o: &DownloadOptions| {
            let args = build_user_args(o, "/out", false, &Binaries::default()).unwrap();
            args[args.iter().position(|a| a == "-o").unwrap() + 1].clone()
        };
        let mut o = DownloadOptions::default();
        assert_eq!(folder(&o), SIMPLE_TEMPLATE);
        o.channel_folders = true;
        assert_eq!(folder(&o), format!("{CHANNEL_FOLDER}/{SIMPLE_TEMPLATE}"));
        o.clip_end = "90".into();
        assert!(folder(&o).starts_with(CHANNEL_FOLDER) && folder(&o).contains("(clip "), "{}", folder(&o));
        o.clip_end.clear();
        o.mode = Mode::Advanced;
        o.adv.output_template = "%(playlist_title)s/%(title)s.%(ext)s".into();
        assert_eq!(folder(&o), format!("{CHANNEL_FOLDER}/%(playlist_title)s/%(title)s.%(ext)s"));
        for own in ["%(uploader)s/%(title)s.%(ext)s", "%(channel)s/a/%(id)s.%(ext)s", "/abs/%(title)s.%(ext)s", "~/x.%(ext)s", "C:/x.%(ext)s"] {
            o.adv.output_template = own.into();
            assert_eq!(folder(&o), own);
        }
    }

    #[test]
    fn speed_limit_and_proxy_come_before_the_extra_flags() {
        let mut o = DownloadOptions { url: "https://example.com/v".into(), ..Default::default() };
        o.adv.limit_rate = "2M".into();
        o.adv.proxy = "http://ann:hunter2@h:1".into();
        o.adv.extra_flags = "--limit-rate 1M --proxy=http://bob:swordfish@h:2".into();
        let all = |o: &DownloadOptions| build_user_args(o, "/tmp", false, &Binaries::default()).unwrap().join(" ");
        assert!(!all(&o).contains("proxy") && !all(&o).contains("limit"), "Simple keeps its fixed behaviour");
        o.mode = Mode::Advanced;
        assert!(all(&o).ends_with("--limit-rate 2M --proxy http://ann:hunter2@h:1 --limit-rate 1M --proxy=http://bob:swordfish@h:2"));
        let auth = auth_args(&o, false).unwrap().join(" ");
        assert!(auth.contains("--proxy http://ann") && !auth.contains("limit"), "look-ups use the proxy only");

        let shown = preview_command(&o, &Binaries::default()).unwrap().to_string();
        assert!(shown.contains("http://***@h:1") && !shown.contains("hunter2") && !shown.contains("swordfish"), "{shown}");
        assert_eq!(o.proxy(), "http://bob:swordfish@h:2");
        o.adv.proxy = "http://ann:p%40ss@h:1".into();
        assert_eq!(o.secrets().hide("407 for ann:p%40ss@h, user ann, password p@ss"), "407 for ***@h, user ann, password ***");
    }

    #[test]
    fn a_chosen_codec_shapes_the_command_and_automatic_changes_nothing() {
        let mut o = DownloadOptions { url: "https://example.com/v".into(), ..Default::default() };
        let all = |o: &DownloadOptions| build_user_args(o, "/o", false, &Binaries::default()).unwrap().join(" ");
        assert!(!all(&o).contains("-S") && all(&o).contains("--merge-output-format mp4"), "{}", all(&o));
        assert_eq!(describe(&o), "Best · mp4");
        o.video_codec = VideoCodec::H265;
        assert!(all(&o).contains(" (H.265).%(ext)s -f bv*+ba/b -S lang,quality,res,vcodec:h265,acodec:aac"), "{}", all(&o));
        assert_eq!(describe(&o), "Best · mp4 · H.265");
        o.video_codec = VideoCodec::Vp9;
        assert!(all(&o).contains("acodec:opus --merge-output-format webm/mkv"), "{}", all(&o));
        o.preset = Preset::Audio;
        assert_eq!(o.target(), None);

        o.preset = Preset::Best;
        o.mode = Mode::Advanced;
        let warning = |o: &DownloadOptions| preview_command(o, &Binaries::default()).unwrap()["warnings"].to_string();
        assert!(warning(&o).contains("becomes webm"));
        for flags in ["-f 137", "-fbest", "-S vcodec", "--format-s res", "--recode-video=mkv", "--merge mp4 --remux mkv", "--format x"] {
            o.adv.extra_flags = flags.into();
            assert_eq!((o.target(), warning(&o).contains("extra flags choose")), (None, true), "{flags}");
        }
        for flags in ["--no-mtime", "--fragment-retries 3", "--force-ipv4"] {
            o.adv.extra_flags = flags.into();
            assert!(o.target().is_some(), "{flags}");
        }
        let old: DownloadOptions = serde_json::from_str(r#"{"url":"https://a.org/v","preset":"720p","audio_format":"opus"}"#).unwrap();
        let sound = DownloadOptions { preset: Preset::Audio, ..old.clone() };
        assert!(all(&sound).contains("-x --audio-format opus"), "in Simple too: {}", all(&sound));
        assert_eq!((old.video_codec, old.adv.audio_codec, old.target()), (VideoCodec::Auto, AudioCodec::Auto, None));
    }

    #[test]
    fn clips_never_go_around_a_socks_proxy() {
        let mut o = clip("1:00", "2:00");
        o.mode = Mode::Advanced;
        o.adv.proxy = "http://h:1".into();
        o.adv.limit_rate = "2M".into();
        assert!(o.validate().is_ok());
        assert!(preview_command(&o, &Binaries::default()).unwrap()["warnings"][0].as_str().unwrap().contains("speed limit"));
        o.adv.extra_flags = "--proxy socks5://h:1".into();
        assert!(o.validate().is_err());
        o.clip_start.clear();
        o.clip_end.clear();
        assert!(o.validate().is_ok());
    }

    #[test]
    fn quoting_matches_python() {
        assert_eq!(shell_quote("%(title)s [%(id)s].%(ext)s"), "'%(title)s [%(id)s].%(ext)s'");
        assert_eq!(shell_quote("bv*+ba/b"), "'bv*+ba/b'");
        assert_eq!(shell_quote("--no-playlist"), "--no-playlist");
        assert_eq!(shell_quote("it's"), "'it'\"'\"'s'");
        assert_eq!(shell_quote(""), "''");
    }

    fn clip(start: &str, end: &str) -> DownloadOptions {
        DownloadOptions {
            url: "https://example.com/v".into(),
            clip_start: start.into(),
            clip_end: end.into(),
            ..Default::default()
        }
    }

    #[test]
    fn clip_times() {
        let range = |s, e| clip(s, e).clip().unwrap().map(|c| (c.start, c.end));
        assert_eq!(range("", ""), None);
        assert_eq!(range("0:00", ""), None);
        assert_eq!(range("90", "2:45"), Some((90.0, Some(165.0))));
        assert_eq!(range(" 1:02:03.5 ", ""), Some((3723.5, None)));
        assert_eq!(range("", "10"), Some((0.0, Some(10.0))));
        for (s, e) in [("abc", ""), ("1:75", ""), ("1:60:00", ""), ("-5", ""), ("1:2:3:4", ""), ("2:00", "1:00"), ("5", "5")] {
            assert!(clip(s, e).validate().is_err(), "{s}-{e}");
        }
    }

    #[test]
    fn clip_args() {
        let args = |o: &DownloadOptions| build_user_args(o, "/tmp", false, &Binaries::default()).unwrap();
        let has = |a: &[String], v: &str| a.iter().any(|x| x == v);

        let full = args(&clip("", ""));
        assert!(has(&full, SIMPLE_TEMPLATE) && !has(&full, "--download-sections"));

        let mut o = clip("90", "1:02:03.5");
        let a = args(&o);
        assert!(has(&a, "*1:30-1:02:03.5"));
        assert!(has(&a, "%(title).200B [%(id)s] (clip 1m30s-1h02m03.5s).%(ext)s"));
        assert!(!has(&a, "--force-keyframes-at-cuts"));
        assert!(has(&args(&clip("5", "")), "*0:05-inf"));

        o.clip_exact = true;
        o.mode = Mode::Advanced;
        o.adv.embed_metadata = true;
        o.adv.embed_chapters = true;
        o.adv.embed_subs = true;
        o.adv.sponsorblock_remove = vec![SponsorCategory::Sponsor];
        o.adv.output_template = "%(title)s %(section_start)s.%(ext)s".into();
        let a = args(&o);
        assert!(has(&a, "--force-keyframes-at-cuts") && has(&a, "--no-embed-chapters"));
        assert!(has(&a, "%(title)s %(section_start)s.%(ext)s"), "the user's own clip naming is kept");
        for skipped in ["--embed-chapters", "--embed-subs", "--sponsorblock-remove"] {
            assert!(!has(&a, skipped), "{skipped}");
        }
        assert_eq!(describe(&o), "Best · mp4 · clip 1:30-1:02:03.5");
    }
}
