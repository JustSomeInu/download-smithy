//! Subscriptions: followed accounts, channels and playlists, checked for new
//! videos.
//!
//! A check asks yt-dlp for a flat listing (no request per video) of the first
//! entries only, one subscription after another. Everything listed when the
//! subscription is added counts as seen, so the back catalogue is never
//! offered or downloaded. State lives in `subscriptions.json`.
//!
//! Some sites list bare IDs. Titles are then looked up for new videos only, a
//! few per check. Requests to a site are spaced out, and once it turns them away
//! the check leaves it alone. What `sites.rs` does not know as a single video is
//! queued so that yt-dlp refuses to download a whole list.
//!
//! Rules (`rules.rs`) say which new videos are wanted. The others count as seen
//! and are kept in `left_out`, so that changed rules can bring them back.
//!
//! A storage limit moves the oldest videos of an account to the trash whenever a
//! new one is finished (`tidy`). It knows its videos from the history, where
//! each download for a subscription names it.
//!
//! Events for the frontend:
//!   subs:item     full subscription JSON (added or changed)
//!   subs:removed  {id}
//!   subs:trashed  the storage limit moved videos to the trash: {title, count, bytes}
//!   subs:check    progress of the running check, or its result (`running`: false)

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::watch;

use crate::binaries::{self, Binaries};
use crate::error::{ApiError, ApiResult};
use crate::history::{self, History};
use crate::links;
use crate::metadata;
use crate::options::{self, DownloadOptions, Preset, VideoCodec};
use crate::queue::{self, Emit, Queue, Sig};
use crate::sites::{self, Account, Page};
use crate::trash::Trash;

#[path = "backup.rs"]
mod backup;
#[path = "rules.rs"]
mod rules;

use rules::{Rules, Verdict};

/// How many entries a check looks at. A channel lists its newest videos first,
/// so two pages are plenty; a playlist may grow at either end.
const CHANNEL_LIMIT: usize = 60;
const YOUTUBE_LIST_LIMIT: usize = 1000;
const OTHER_LIMIT: usize = 200;
/// More new videos than this at once are left for review instead of being
/// downloaded automatically: probably the site changed, not the channel.
const AUTO_MAX: usize = 20;
const MAX_SEEN: usize = 5000;
/// Videos kept that the rules left out, for when the rules change.
const MAX_LEFT_OUT: usize = 500;
const CHECK_TIMEOUT: Duration = Duration::from_secs(120);
const KILL_GRACE: Duration = Duration::from_secs(2);
/// New videos without a title that are looked up per check and account, and how
/// often one is tried.
const MAX_LOOKUPS: usize = 10;
const LOOKUP_TRIES: u8 = 3;
/// Between two yt-dlp calls to the same site.
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 2000 });

/// A video as the listing shows it, before any request for the video itself.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Video {
    pub key: String,
    pub url: String,
    pub title: String,
    pub duration: Option<f64>,
    /// For members or paying users only.
    #[serde(default)]
    pub restricted: bool,
    /// When the check found it.
    #[serde(default)]
    pub found: f64,
    /// Failed attempts to look up the title.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tries: u8,
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

impl Video {
    /// Which extractor listed it, in lower case; empty if yt-dlp did not say.
    fn extractor(&self) -> &str {
        self.key.split_once(':').map(|(e, _)| e).filter(|e| !["url", "guid"].contains(e)).unwrap_or("")
    }

    /// The listing gave no title, only the ID or the link.
    fn untitled(&self) -> bool {
        self.title == self.url || self.key.split_once(':').is_some_and(|(_, id)| id == self.title)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub url: String,
    pub title: String,
    /// Download new videos without asking.
    #[serde(default)]
    pub auto: bool,
    /// Settings for its downloads; `url` is empty.
    pub opts: DownloadOptions,
    /// Keys of all videos that are not news any more, oldest check first.
    pub seen: Vec<String>,
    /// Found by a check and waiting for the user's decision.
    #[serde(default)]
    pub new: Vec<Video>,
    #[serde(default)]
    pub last_checked: Option<f64>,
    #[serde(default)]
    pub error: Option<String>,
    /// When the error came up.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<f64>,
    /// Something the user should know about the last check.
    #[serde(default)]
    pub note: Option<String>,
    /// Upcoming or live videos in the last check. They become new once over.
    #[serde(default)]
    pub waiting: usize,
    /// The last listing had more entries than a check looks at.
    #[serde(default)]
    pub truncated: bool,
    /// `Page::key` of a YouTube channel, whose link need not contain it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// Which new videos are wanted.
    #[serde(default)]
    pub rules: Rules,
    /// How much space its downloads may take, in GB (2^30 bytes); 0 is no limit.
    #[serde(default)]
    pub limit_gb: f64,
    /// New videos the rules left out, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub left_out: Vec<Video>,
}

#[derive(Debug, Default)]
struct Listing {
    title: Option<String>,
    channel_id: Option<String>,
    webpage_url: Option<String>,
    videos: Vec<Video>,
    waiting: usize,
    /// Entries that are playlists themselves (a channel's Playlists page).
    playlists: usize,
    /// The first of them.
    playlist_url: Option<String>,
    truncated: bool,
}

// --------------------------------------------------------------------------
// Links and listings
// --------------------------------------------------------------------------

static YT_CHANNEL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^https?://(?:(?:www|m)\.)?youtube\.com/((?:@|channel/|c/|user/)[^/?#]+)(?:/(\w*))?/?([?#].*)?$").unwrap()
});

/// The link to check. A bare YouTube channel link means its Videos tab: the
/// channel page itself makes yt-dlp fetch videos, shorts and live streams.
fn normalize(url: &str) -> ApiResult<String> {
    static PERSONAL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^https?://(?:(?:www|m)\.)?youtube\.com/feed/").unwrap());
    let url = options::validate_url(url)?;
    if PERSONAL.is_match(&url) {
        return Err(ApiError::new("This page is your own YouTube feed. Use the link of one channel or playlist."));
    }
    if let Some(site) = sites::cannot_follow(&url) {
        return Err(ApiError::new(format!(
            "Accounts on {site} cannot be followed: yt-dlp downloads single posts there, but cannot list an account's videos."
        )));
    }
    if let Some(page) = sites::page(&url) {
        return Ok(page.url);
    }
    Ok(match YT_CHANNEL.captures(&url) {
        Some(c) if matches!(c.get(2).map_or("", |m| m.as_str()), "" | "featured") => {
            format!("https://www.youtube.com/{}/videos", &c[1])
        }
        _ => url,
    })
}

/// Whether the listing is known to start with the newest video.
fn newest_first(url: &str) -> bool {
    YT_CHANNEL.captures(url).is_some_and(|c| {
        c.get(3).is_none() && matches!(c.get(2).map_or("", |m| m.as_str()), "videos" | "shorts" | "streams")
    }) || sites::page(url).is_some_and(|p| p.newest_first && !url.contains("order=") && !url.contains("sort="))
}

/// The tab of a YouTube channel link ("videos"); one channel can be followed
/// once per tab.
fn channel_tab(url: &str) -> Option<String> {
    YT_CHANNEL.captures(url).map(|c| c.get(2).map_or("", |m| m.as_str()).to_lowercase())
}

fn limit(url: &str) -> usize {
    if YT_CHANNEL.is_match(url) {
        CHANNEL_LIMIT
    } else if links::link_key(url, true).starts_with("youtube:list:") {
        YOUTUBE_LIST_LIMIT
    } else {
        sites::page(url).map_or(OTHER_LIMIT, |p| p.limit)
    }
}

/// How a page is called when the site gives no name for it: its number.
fn placeholder(page: &Page) -> String {
    format!("{} {}", page.site, page.id)
}

/// Without the additions of yt-dlp ("name - All Videos sorted by Date").
fn tidy_title(title: &str) -> &str {
    static EXTRA: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?:Discography of )?(.+?)(?: - [\w ]+ sorted by \w+| \(Tracks\))?$").unwrap());
    EXTRA.captures(title).and_then(|c| c.get(1)).map_or(title, |m| m.as_str())
}

/// `video`: look at the one video, even if the link also names a list.
fn info_args(url: &str, video: bool, o: &DownloadOptions, bins: &Binaries) -> ApiResult<Vec<String>> {
    let s = |v: &str| v.to_string();
    let mut args = vec![s("-J"), s("--no-colors"), s("--socket-timeout"), s("20")];
    args.extend([s("--retries"), s("2"), s("--extractor-retries"), s("2")]);
    if sites::name(url) != "YouTube" {
        args.extend([s("--sleep-requests"), s("1")]);
    }
    args.extend(bins.tool_args());
    args.extend(options::auth_args(o, true)?);
    if o.advanced() {
        args.extend(options::parse_extra_flags(&o.adv.extra_flags)?);
    }
    // After the user's flags: these keep a check to a few requests.
    args.push(s("--flat-playlist"));
    if video {
        // The title is wanted, not the formats.
        args.extend([s("--no-playlist"), s("--ignore-no-formats-error"), s("--playlist-items"), s("0")]);
    } else {
        args.extend([s("--yes-playlist"), s("--playlist-items"), format!("1:{}", limit(url))]);
    }
    args.extend([s("--"), s(url)]);
    Ok(args)
}

fn is_restricted(info: &Value) -> bool {
    matches!(info["availability"].as_str(), Some("subscriber_only" | "premium_only" | "needs_auth"))
}

fn parse_entry(e: &Value, listing: &mut Listing) {
    let text = |key: &str| e[key].as_str().filter(|s| !s.is_empty());
    let extractor = text("ie_key").or(text("extractor_key")).unwrap_or("");
    let link = text("url").or(text("webpage_url"));
    if sites::is_container(extractor) || (extractor.is_empty() && link.is_some_and(sites::is_container_link)) {
        listing.playlists += 1;
        listing.playlist_url = listing.playlist_url.take().or(link.map(str::to_string));
        return;
    }
    if matches!(text("live_status"), Some("is_upcoming" | "is_live")) {
        listing.waiting += 1;
        return;
    }
    if matches!(text("title"), Some("[Private video]" | "[Deleted video]")) {
        return; // new if it ever becomes public
    }
    let Some(url) = link else { return };
    let (plain, guid) = links::unsmuggle(url);
    // Other sites' smuggled data may be needed for the download.
    let url = if guid.is_some() { plain } else { url };
    if options::validate_url(url).is_err() {
        return;
    }
    let key = text("id")
        .and_then(|id| links::video_key(extractor, id))
        .or(guid.map(|g| format!("guid:{g}")))
        .unwrap_or_else(|| links::link_key(url, false));
    if listing.videos.iter().any(|v| v.key == key) {
        return;
    }
    listing.videos.push(Video {
        key,
        url: url.to_string(),
        title: text("title").or(text("id")).unwrap_or(plain).to_string(),
        duration: e["duration"].as_f64(),
        restricted: is_restricted(e),
        found: 0.0,
        tries: 0,
    });
}

fn parse_entries(info: &Value, limit: usize, listing: &mut Listing) {
    let entries = info["entries"].as_array().map(Vec::as_slice).unwrap_or_default();
    let count = info["playlist_count"].as_u64().unwrap_or(0) as usize;
    // A count above a short list only means that some videos are hidden.
    listing.truncated |= entries.len() >= limit && count != entries.len();
    for e in entries {
        if e["_type"] == "playlist" {
            parse_entries(e, limit, listing);
        } else {
            parse_entry(e, listing);
        }
    }
}

fn parse_listing(info: &Value, limit: usize) -> ApiResult<Listing> {
    if info["_type"] != "playlist" {
        return Err(ApiError::new("This link is a single video. Use the link of an account, channel or playlist."));
    }
    let text = |key: &str| info[key].as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let mut listing = Listing {
        title: text("title"),
        channel_id: text("channel_id"),
        webpage_url: text("webpage_url"),
        ..Default::default()
    };
    parse_entries(info, limit, &mut listing);
    Ok(listing)
}

/// What a look at a single video tells.
struct Details {
    title: Option<String>,
    duration: Option<f64>,
    restricted: bool,
    /// It is a list after all.
    list: bool,
    account: Option<Account>,
}

fn parse_details(info: &Value) -> Details {
    let extractor = info["extractor_key"].as_str().unwrap_or("");
    Details {
        title: info["title"].as_str().filter(|t| !t.is_empty()).map(str::to_string),
        duration: info["duration"].as_f64(),
        restricted: is_restricted(info),
        list: info["_type"] == "playlist" && !sites::is_single(extractor),
        account: sites::account(info),
    }
}

/// Run yt-dlp for the info of a link. Stops it when `cancel` turns true.
async fn fetch_info(
    url: &str,
    video: bool,
    o: &DownloadOptions,
    bins: &Binaries,
    cancel: &mut watch::Receiver<bool>,
    running: &Mutex<HashSet<u32>>,
) -> ApiResult<Value> {
    let mut cmd = binaries::command(bins.ytdlp_program(), bins);
    cmd.args(info_args(url, video, o, bins)?).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    // Own process group (POSIX), so cancel also stops yt-dlp's children.
    #[cfg(unix)]
    cmd.process_group(0);
    let child = cmd.spawn().map_err(|err| ApiError::new(format!("Could not run yt-dlp: {err}")))?;
    let pid = child.id();
    let track = |on: bool| {
        if let Some(pid) = pid {
            let mut pids = running.lock().unwrap_or_else(|e| e.into_inner());
            if on { pids.insert(pid) } else { pids.remove(&pid) };
        }
    };
    track(true);
    let output = child.wait_with_output();
    tokio::pin!(output);
    let result = tokio::select! {
        out = &mut output => out.map_err(|err| ApiError::new(format!("Could not run yt-dlp: {err}"))),
        _ = cancel.wait_for(|stop| *stop) => Err(cancelled()),
        _ = tokio::time::sleep(CHECK_TIMEOUT) => Err(ApiError::new("Timed out: the site did not answer")),
    };
    if let (Err(_), Some(pid)) = (&result, pid) {
        queue::kill(pid, Sig::Term);
        if tokio::time::timeout(KILL_GRACE, &mut output).await.is_err() {
            queue::kill(pid, Sig::Kill);
        }
    }
    track(false);
    let out = result?;
    if !out.status.success() {
        let stderr = o.secrets().hide(&String::from_utf8_lossy(&out.stderr));
        let mut message = metadata::last_error(&stderr).to_string();
        if message.contains("does not have a videos tab") {
            message.push_str(". Add its /shorts, /streams or playlist link instead.");
        }
        return Err(ApiError::new(message).with_warnings(metadata::warnings(&stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|_| ApiError::new("yt-dlp returned an unreadable list"))
}

/// Wait between two requests to a site; false if cancelled meanwhile.
async fn pause(cancel: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(PAUSE) => true,
        _ = cancel.wait_for(|stop| *stop) => false,
    }
}

fn skipped_lists(count: usize, url: &str) -> String {
    if count == 1 {
        format!("Left out 1 collection in this list. Follow it by its own link: {url}")
    } else {
        format!("Left out {count} collections in this list. Follow them by their own links, such as {url}")
    }
}

fn cancelled() -> ApiError {
    ApiError::with_code("Cancelled", "cancelled")
}

// --------------------------------------------------------------------------
// What is new
// --------------------------------------------------------------------------

impl Subscription {
    /// Take over a listing: mark everything in it as seen and add what is
    /// really new to `new`. Returns the keys of those that may be downloaded
    /// without asking.
    fn merge(&mut self, listing: Listing, now: f64) -> Vec<String> {
        let seen: HashSet<&str> = self.seen.iter().map(String::as_str).collect();
        let last_seen = listing.videos.iter().rposition(|v| seen.contains(v.key.as_str()));
        // A list that is cut off after `limit` entries pulls in older ones when
        // videos are deleted. They show up below everything seen: not news.
        let cut_off = self.truncated || newest_first(&self.url);
        let mut fresh: Vec<Video> = Vec::new();
        let mut keys = Vec::new();
        for (i, mut video) in listing.videos.into_iter().enumerate() {
            keys.push(video.key.clone());
            let old = cut_off && last_seen.is_some_and(|last| i > last);
            if !old && !seen.contains(video.key.as_str()) {
                video.found = now;
                fresh.push(video);
            }
        }
        let lost = !seen.is_empty() && last_seen.is_none() && !fresh.is_empty();
        let mut fresh = self.sort_out(fresh);

        // Keys in the current listing go last, so the cap drops others first.
        let current: HashSet<&str> = keys.iter().map(String::as_str).collect();
        let mut all: Vec<String> = self.seen.iter().filter(|k| !current.contains(k.as_str())).cloned().collect();
        all.extend(keys);
        self.seen = all.split_off(all.len().saturating_sub(MAX_SEEN));

        if let (Some(id), Some(_)) = (&listing.channel_id, channel_tab(&self.url)) {
            self.account = Some(format!("youtube:{id}"));
        }
        self.last_checked = Some(now);
        self.error = None;
        self.failed = None;
        self.waiting = listing.waiting;
        self.truncated = listing.truncated;
        self.note = None;
        let mut auto = Vec::new();
        if lost && !fresh.is_empty() {
            self.note = Some("None of the videos seen before are listed any more, so check these before downloading.".into());
        } else if self.auto && fresh.len() > AUTO_MAX {
            self.note = Some(format!("{} new videos at once: not downloaded automatically.", fresh.len()));
        } else if self.auto {
            auto = fresh.iter().filter(|v| !v.restricted).map(|v| v.key.clone()).collect();
        } else if self.truncated && !newest_first(&self.url) {
            self.note = Some(format!("Long list: only its first {} entries are checked.", limit(&self.url)));
        }
        if let Some(url) = &listing.playlist_url {
            self.add_note(&skipped_lists(listing.playlists, url));
        }
        fresh.append(&mut self.new);
        self.new = fresh;
        auto
    }

    fn judge(&self, video: &Video) -> Verdict {
        self.rules.judge(video, &self.url)
    }

    /// The videos the rules let through; the others go to `left_out`.
    fn sort_out(&mut self, videos: Vec<Video>) -> Vec<Video> {
        let (mut out, kept): (Vec<Video>, Vec<Video>) = videos.into_iter().partition(|v| self.judge(v) == Verdict::Unwanted);
        out.append(&mut self.left_out);
        out.truncate(MAX_LEFT_OUT);
        self.left_out = out;
        kept
    }

    /// Other rules: what they left out so far is looked at again.
    fn set_rules(&mut self, rules: Rules) {
        if rules == self.rules {
            return;
        }
        self.rules = rules;
        let mut all = std::mem::take(&mut self.new);
        all.append(&mut self.left_out);
        all.sort_by(|a, b| b.found.total_cmp(&a.found));
        self.new = self.sort_out(all);
    }

    fn add_note(&mut self, text: &str) {
        self.note = Some(match self.note.take() {
            Some(note) => format!("{note} {text}"),
            None => text.to_string(),
        });
    }

    /// The followed account is only known by its number.
    fn nameless(&self) -> Option<Page> {
        sites::page(&self.url).filter(|p| self.title == p.id || self.title == placeholder(p) || self.title == self.url)
    }

    /// Set the download settings, without the parts that belong to one video.
    fn set_opts(&mut self, mut opts: DownloadOptions) -> ApiResult<()> {
        opts.url = String::new();
        opts.format_id = String::new();
        opts.playlist_items = String::new();
        opts.clip_start = String::new();
        opts.clip_end = String::new();
        opts.clip_exact = false;
        opts.adv.playlist = false;
        opts.validate()?;
        options::parse_extra_flags(&opts.adv.extra_flags)?;
        options::resolve_output_dir(&opts.output_dir)?;
        self.opts = opts;
        Ok(())
    }
}

// --------------------------------------------------------------------------
// Manager
// --------------------------------------------------------------------------

/// `DownloadOptions` (with the subscription's link as `url`) and its own switch.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct AddRequest {
    #[serde(flatten)]
    pub opts: DownloadOptions,
    pub auto: bool,
}

/// Changes to a subscription; what is missing stays.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct UpdateRequest {
    pub title: Option<String>,
    pub auto: Option<bool>,
    pub preset: Option<Preset>,
    pub video_codec: Option<VideoCodec>,
    pub output_dir: Option<String>,
    pub channel_folders: Option<bool>,
    pub rules: Option<Rules>,
    pub limit_gb: Option<f64>,
    /// Replaces all download settings before the single ones above apply.
    pub opts: Option<DownloadOptions>,
}

#[derive(Default)]
struct LookUp {
    /// The site turned requests away.
    blocked: bool,
    /// How many "videos" were lists, or turned out to be unwanted.
    dropped: usize,
}

/// The address yt-dlp gave up on.
fn unsupported_link(message: &str) -> Option<&str> {
    message.split_once("Unsupported URL: ").and_then(|(_, rest)| rest.split_whitespace().next())
}

/// Say what helps, where yt-dlp's message does not.
fn explain(mut err: ApiError, sub: &Subscription) -> ApiError {
    if sites::is_blocked(&err.message) {
        let site = sites::name(&sub.url);
        // yt-dlp asks to report errors it does not expect; a block is none of those.
        let message = err.message.split("; please report this issue").next().unwrap_or_default().trim_end();
        let stop = if message.ends_with('.') { "" } else { "." };
        err.message = format!("{message}{stop} {}", sites::block_help(&site, sub.opts.uses_cookies()));
    } else if let Some(link) = unsupported_link(&err.message) {
        err.message = format!(
            "yt-dlp cannot list the videos of this page on {}. Try the link of an account, a channel, a playlist or one video.",
            sites::name(link)
        );
    }
    err
}

/// The one step that can be undone.
enum Undo {
    Remove(usize, Box<Subscription>),
    Skip(String, Vec<Video>),
}

#[derive(Default)]
struct Inner {
    subs: Vec<Subscription>,
    undo: Option<Undo>,
    /// `subs:check` payload of the running or last check.
    check: Value,
    cancel_check: Option<watch::Sender<bool>>,
    cancel_add: Option<watch::Sender<bool>>,
}

pub struct Subscriptions {
    inner: Mutex<Inner>,
    queue: Arc<Queue>,
    history: Arc<History>,
    emit: Emit,
    trash: Trash,
    /// Held while old videos are moved to the trash.
    tidying: Mutex<()>,
    store: Option<PathBuf>,
    /// yt-dlp processes to stop when the app exits.
    pids: Mutex<HashSet<u32>>,
}

/// Read `subscriptions.json`. A file that cannot be understood is kept under
/// another name, because the next change would overwrite it.
fn load(path: &Path) -> Vec<Subscription> {
    if !path.exists() {
        return Vec::new();
    }
    let stored = std::fs::read(path).and_then(|bytes| Ok(serde_json::from_slice::<Vec<Subscription>>(&bytes)?));
    let mut subs = stored.unwrap_or_else(|err| {
        let kept = path.with_extension("broken.json");
        eprintln!("[ytdlp-gui] unreadable {} ({err}), moved to {}", path.display(), kept.display());
        let _ = std::fs::rename(path, kept);
        Vec::new()
    });
    for sub in &mut subs {
        // Earlier versions took some lists for videos.
        sub.new.retain(|v| !sites::is_container(v.extractor()));
    }
    subs
}

fn already_following(sub: &Subscription) -> ApiError {
    ApiError::new(format!("Already following {}", sub.title))
}

/// Anything that is not a size switches the limit off.
fn checked_limit(gb: f64) -> f64 {
    if gb.is_finite() && gb > 0.0 { gb } else { 0.0 }
}

fn new_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()[..12].to_string()
}

fn unknown() -> ApiError {
    ApiError::new("This account or list is no longer followed")
}

/// What a link lists, however it is spelled.
fn list_key(url: &str) -> String {
    sites::page(url).map_or_else(|| links::link_key(url, true), |p| p.key)
}

/// Both follow the same tab of the same YouTube channel.
fn same_channel(a: &Subscription, b: &Subscription) -> bool {
    a.account.is_some() && a.account == b.account && channel_tab(&a.url) == channel_tab(&b.url)
}

impl Inner {
    fn find(&mut self, id: &str) -> ApiResult<&mut Subscription> {
        self.subs.iter_mut().find(|s| s.id == id).ok_or_else(unknown)
    }
}

impl Subscriptions {
    pub fn new(queue: Arc<Queue>, history: Arc<History>, emit: Emit, trash: Trash, store: Option<PathBuf>) -> Arc<Self> {
        let subs = store.as_deref().map(load).unwrap_or_default();
        let inner = Inner { subs, check: json!({ "running": false }), ..Default::default() };
        Arc::new(Self { inner: Mutex::new(inner), queue, history, emit, trash, tidying: Mutex::default(), store, pids: Mutex::default() })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn save(&self, g: &Inner) -> ApiResult<()> {
        let Some(path) = &self.store else { return Ok(()) };
        serde_json::to_vec_pretty(&g.subs)
            .map_err(std::io::Error::other)
            .and_then(|bytes| history::write_atomic(path, &bytes))
            .map_err(|err| ApiError::new(format!("Could not save the followed accounts: {err}")))
    }

    fn to_json(&self, s: &Subscription) -> Value {
        let keys: Vec<Vec<String>> =
            s.new.iter().map(|v| vec![v.key.clone(), links::link_key(&v.url, false)]).collect();
        let downloaded = self.history.downloaded(&keys, s.opts.preset);
        let new: Vec<Value> = s
            .new
            .iter()
            .zip(downloaded)
            .map(|(v, downloaded)| {
                let mut video = json!(v);
                video["downloaded"] = json!(downloaded);
                video["unsure"] = json!(s.judge(v) == Verdict::Unknown);
                video
            })
            .collect();
        json!({
            "id": s.id,
            "url": s.url,
            "site": sites::name(&s.url),
            "account": s.account.clone().or(sites::page(&s.url).map(|p| p.key)),
            "title": s.title,
            "auto": s.auto,
            "preset": s.opts.preset,
            "video_codec": s.opts.video_codec,
            "output_dir": s.opts.output_dir,
            "channel_folders": s.opts.channel_folders,
            "summary": options::describe(&s.opts),
            "cookies": s.opts.cookies_browser,
            "new": new,
            "last_checked": s.last_checked,
            "error": s.error,
            "failed": s.failed.unwrap_or(0.0),
            // A newer yt-dlp may help, as with a failed download.
            "outdated": s.error.as_deref().is_some_and(sites::may_be_outdated),
            "note": s.note,
            "waiting": s.waiting,
            "rules": s.rules,
            "limit_gb": s.limit_gb,
            "used": (s.limit_gb > 0.0).then(|| self.history.followed(&s.id).iter().map(|d| d.bytes).sum::<u64>()),
            "left_out": s.left_out.len(),
            "left_out_titles": s.left_out.iter().take(20).map(|v| &v.title).collect::<Vec<_>>(),
        })
    }

    /// Save after a change to `id` and tell the frontend.
    fn changed(&self, id: &str) -> ApiResult<Value> {
        let (saved, sub) = {
            let mut g = self.lock();
            let saved = self.save(&g);
            (saved, g.find(id)?.clone())
        };
        let json = self.to_json(&sub);
        (self.emit)("subs:item", json.clone());
        saved.map(|()| json)
    }

    pub fn snapshot(&self) -> Value {
        let (subs, check) = {
            let g = self.lock();
            (g.subs.clone(), g.check.clone())
        };
        json!({ "items": subs.iter().map(|s| self.to_json(s)).collect::<Vec<_>>(), "check": check })
    }

    pub fn is_checking(&self) -> bool {
        self.lock().cancel_check.is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().subs.is_empty()
    }

    // ---- add, change, remove ----------------------------------------------

    fn known(&self, url: &str) -> ApiResult<()> {
        let wanted = list_key(url);
        match self.lock().subs.iter().find(|s| list_key(&s.url) == wanted) {
            Some(s) => Err(already_following(s)),
            None => Ok(()),
        }
    }

    /// Follow an account, channel or playlist, given by its link or by that of
    /// any of the account's videos. Reads its list once and marks all of it as
    /// seen.
    pub async fn add(&self, req: AddRequest, bins: &Binaries) -> ApiResult<Value> {
        let url = normalize(&req.opts.url)?;
        self.known(&url)?;
        let mut sub = Subscription {
            id: new_id(),
            url: url.clone(),
            title: String::new(),
            auto: req.auto,
            opts: DownloadOptions::default(),
            seen: Vec::new(),
            new: Vec::new(),
            last_checked: Some(queue::now()),
            error: None,
            failed: None,
            note: None,
            waiting: 0,
            truncated: false,
            account: None,
            rules: Rules::default(),
            limit_gb: 0.0,
            left_out: Vec::new(),
        };
        sub.set_opts(req.opts)?;

        let mut cancel = {
            let mut g = self.lock();
            if g.cancel_add.is_some() {
                return Err(ApiError::new("Another account or list is just being added"));
            }
            let (tx, rx) = watch::channel(false);
            g.cancel_add = Some(tx);
            rx
        };
        let found = self.find_list(url, &sub.opts, bins, &mut cancel).await;
        self.lock().cancel_add = None;
        let (url, name, listing) = found.map_err(|err| explain(err, &sub))?;
        sub.url = url.clone();

        if listing.videos.is_empty() && listing.playlists > 0 {
            return Err(ApiError::new("This page lists playlists, not videos. Add the link of one playlist."));
        }
        if let Some(page) = &listing.webpage_url {
            self.known(page)?; // the same playlist through another link
        }
        if let (Some(id), Some(tab)) = (&listing.channel_id, channel_tab(&url)) {
            let account = Some(format!("youtube:{id}"));
            let g = self.lock();
            if let Some(s) = g.subs.iter().find(|s| s.account == account && channel_tab(&s.url).as_ref() == Some(&tab)) {
                return Err(already_following(s));
            }
            sub.account = account;
        }
        sub.title = name;
        sub.seen = listing.videos.into_iter().map(|v| v.key).collect();
        sub.waiting = listing.waiting;
        sub.truncated = listing.truncated;
        if sub.truncated && !newest_first(&url) {
            sub.note = Some(format!("Long list: only its first {} entries are checked.", limit(&url)));
        }
        if let Some(url) = &listing.playlist_url {
            sub.add_note(&skipped_lists(listing.playlists, url));
        }
        let id = sub.id.clone();
        {
            let mut g = self.lock();
            g.subs.push(sub);
            if let Err(err) = self.save(&g) {
                g.subs.pop();
                return Err(err);
            }
        }
        self.changed(&id)
    }

    /// The list to follow for a link: its URL, name and entries. The link of a
    /// video leads to the account that published it.
    async fn find_list(
        &self,
        mut url: String,
        opts: &DownloadOptions,
        bins: &Binaries,
        cancel: &mut watch::Receiver<bool>,
    ) -> ApiResult<(String, String, Listing)> {
        let mut info = match fetch_info(&url, false, opts, bins, cancel, &self.pids).await {
            // A short link may lead to a mobile page that yt-dlp does not know.
            Err(err) => match unsupported_link(&err.message).and_then(sites::page).filter(|p| p.url != url) {
                Some(page) => {
                    self.known(&page.url)?;
                    url = page.url;
                    fetch_info(&url, false, opts, bins, cancel, &self.pids).await?
                }
                None => return Err(err),
            },
            Ok(info) => info,
        };

        let mut account = None;
        let single = sites::is_single(info["extractor_key"].as_str().unwrap_or(""));
        if info["_type"] != "playlist" || single {
            if info["_type"] == "playlist" {
                // One Bilibili video in several parts; the list does not name the account.
                let page = info["webpage_url"].as_str().unwrap_or(&url).to_string();
                pause(cancel).await;
                info = fetch_info(&page, true, opts, bins, cancel, &self.pids).await?;
            }
            url = match sites::account(&info) {
                Some(found) => {
                    let url = found.url.clone();
                    account = Some(found);
                    url
                }
                None => ["channel_url", "uploader_url"]
                    .iter()
                    .find_map(|key| normalize(info[*key].as_str()?).ok())
                    .ok_or_else(|| {
                        ApiError::new(format!(
                            "This is a single video, and yt-dlp cannot tell which account on {} it belongs to. Use the link of \
                             the account, a channel or a playlist.",
                            sites::name(&url)
                        ))
                    })?,
            };
            self.known(&url)?;
            pause(cancel).await;
            info = fetch_info(&url, false, opts, bins, cancel, &self.pids).await?;
        } else if let Some(page) = info["webpage_url"].as_str().and_then(sites::page) {
            url = page.url; // the target of a short link
        }

        let listing = parse_listing(&info, limit(&url))?;
        let title = listing.title.as_deref().map(tidy_title);
        let name = match sites::page(&url) {
            Some(page) if title.is_none_or(|t| t == page.id) => {
                let name = match account.filter(|a| a.key == page.key) {
                    Some(account) => Some(account.name),
                    None => self.account_name(&page, &listing.videos, opts, bins, cancel).await?,
                };
                name.unwrap_or_else(|| placeholder(&page))
            }
            _ => title.map(str::to_string).or(info["id"].as_str().map(str::to_string)).unwrap_or_else(|| url.clone()),
        };
        Ok((url, name, listing))
    }

    /// The name of an account whose list does not tell it, from one of its
    /// videos. The second is asked if the first was published by someone else.
    async fn account_name(
        &self,
        page: &Page,
        videos: &[Video],
        opts: &DownloadOptions,
        bins: &Binaries,
        cancel: &mut watch::Receiver<bool>,
    ) -> ApiResult<Option<String>> {
        for video in videos.iter().take(2) {
            if !pause(cancel).await {
                return Err(cancelled());
            }
            match fetch_info(&video.url, true, opts, bins, cancel, &self.pids).await {
                Ok(info) => {
                    if let Some(account) = sites::account(&info).filter(|a| a.key == page.key) {
                        return Ok(Some(account.name));
                    }
                }
                Err(err) if err.code.as_deref() == Some("cancelled") => return Err(err),
                Err(err) if sites::is_blocked(&err.message) => return Ok(None),
                Err(_) => {}
            }
        }
        Ok(None)
    }

    // ---- back up, restore --------------------------------------------------

    /// Write all followed accounts to a file the user has chosen.
    pub fn back_up(&self, path: &Path) -> ApiResult<usize> {
        let (bytes, count) = {
            let g = self.lock();
            (backup::write(&g.subs), g.subs.len())
        };
        history::write_atomic(path, &bytes).map_err(|err| ApiError::new(format!("Could not save the file: {err}")))?;
        Ok(count)
    }

    /// Add the accounts of a backup. Those already followed stay as they are.
    /// Returns how many were added and how many were already there.
    pub fn restore(&self, path: &Path, current: &DownloadOptions) -> ApiResult<(usize, usize)> {
        let found = backup::read(path, current)?;
        let total = found.len();
        let added: Vec<String> = {
            let mut g = self.lock();
            let before = g.subs.len();
            for sub in found {
                let key = list_key(&sub.url);
                if !g.subs.iter().any(|s| list_key(&s.url) == key || same_channel(s, &sub)) {
                    g.subs.push(sub);
                }
            }
            if let Err(err) = self.save(&g) {
                g.subs.truncate(before);
                return Err(err);
            }
            g.subs[before..].iter().map(|s| s.id.clone()).collect()
        };
        for id in &added {
            self.changed(id)?;
        }
        Ok((added.len(), total - added.len()))
    }

    pub fn cancel_add(&self) -> bool {
        self.lock().cancel_add.as_ref().is_some_and(|tx| tx.send(true).is_ok())
    }

    pub fn update(&self, id: &str, req: UpdateRequest) -> ApiResult<Value> {
        let mut sub = self.lock().find(id)?.clone();
        let mut opts = req.opts.unwrap_or_else(|| sub.opts.clone());
        opts.preset = req.preset.unwrap_or(opts.preset);
        opts.video_codec = req.video_codec.unwrap_or(opts.video_codec);
        opts.output_dir = req.output_dir.unwrap_or(opts.output_dir);
        opts.channel_folders = req.channel_folders.unwrap_or(opts.channel_folders);
        sub.set_opts(opts)?;
        let mut rules = req.rules;
        if let Some(rules) = &mut rules {
            rules.validate()?;
        }
        {
            // Only the edited fields: a check may have changed others meanwhile.
            let mut g = self.lock();
            let current = g.find(id)?;
            current.opts = sub.opts;
            current.auto = req.auto.unwrap_or(current.auto);
            if let Some(rules) = rules {
                current.set_rules(rules);
            }
            current.limit_gb = req.limit_gb.map_or(current.limit_gb, checked_limit);
            if let Some(title) = req.title.map(|t| t.trim().to_string()).filter(|t| !t.is_empty()) {
                current.title = title.chars().take(300).collect();
            }
        }
        self.changed(id)
    }

    pub fn remove(&self, id: &str) -> ApiResult<()> {
        {
            let mut g = self.lock();
            let index = g.subs.iter().position(|s| s.id == id).ok_or_else(unknown)?;
            let sub = g.subs.remove(index);
            if let Err(err) = self.save(&g) {
                g.subs.insert(index, sub);
                return Err(err);
            }
            g.undo = Some(Undo::Remove(index, Box::new(sub)));
        }
        (self.emit)("subs:removed", json!({ "id": id }));
        Ok(())
    }

    /// Take videos off the review list without downloading them.
    pub fn skip(&self, id: &str, keys: &[String]) -> ApiResult<Value> {
        {
            let mut g = self.lock();
            let sub = g.find(id)?;
            let (skipped, kept) = std::mem::take(&mut sub.new).into_iter().partition(|v| keys.contains(&v.key));
            sub.new = kept;
            g.undo = Some(Undo::Skip(id.to_string(), skipped));
        }
        self.changed(id)
    }

    /// Take back the last `remove` or `skip`.
    pub fn undo(&self) -> ApiResult<Value> {
        let id = {
            let mut g = self.lock();
            match g.undo.take().ok_or_else(|| ApiError::new("Nothing to undo"))? {
                Undo::Remove(index, sub) => {
                    let id = sub.id.clone();
                    let index = index.min(g.subs.len());
                    g.subs.insert(index, *sub);
                    id
                }
                Undo::Skip(id, videos) => {
                    let sub = g.find(&id)?;
                    sub.new.extend(videos);
                    sub.new.sort_by(|a, b| b.found.total_cmp(&a.found));
                    id
                }
            }
        };
        self.changed(&id)
    }

    // ---- downloads --------------------------------------------------------

    /// Queue videos from the review list, oldest first. Those that cannot be
    /// queued stay on it; the first reason is returned with the count.
    pub fn enqueue(&self, id: &str, keys: &[String], bins: &Binaries) -> ApiResult<(usize, Option<ApiError>)> {
        let (opts, reverse, videos) = {
            let mut g = self.lock();
            let sub = g.find(id)?;
            // Taken out first, so a second click cannot queue them twice.
            let (wanted, kept): (Vec<Video>, Vec<Video>) =
                std::mem::take(&mut sub.new).into_iter().partition(|v| keys.contains(&v.key));
            sub.new = kept;
            (sub.opts.clone(), newest_first(&sub.url), wanted)
        };
        let mut queued = 0;
        let mut failed = Vec::new();
        let mut error = None;
        let order: Vec<&Video> = if reverse { videos.iter().rev().collect() } else { videos.iter().collect() };
        for video in order {
            let single_only = !sites::is_single(video.extractor());
            let opts = DownloadOptions { url: video.url.clone(), single_only, ..opts.clone() };
            // Without a title the queue takes it over once the download starts.
            let title = (!video.untitled()).then(|| video.title.clone());
            match self.queue.add_for(Some(id.to_string()), opts, title, None, bins) {
                Ok(_) => queued += 1,
                Err(err) => {
                    error.get_or_insert(err);
                    failed.push(video.clone());
                }
            }
        }
        if !failed.is_empty() {
            let mut g = self.lock();
            if let Ok(sub) = g.find(id) {
                failed.append(&mut sub.new);
                sub.new = failed;
            }
        }
        self.changed(id)?;
        Ok((queued, error))
    }

    /// A download for this subscription ended: move its oldest videos to the
    /// trash until the rest fits the storage limit. The newest always stays.
    pub fn tidy(&self, id: &str) {
        let _one = self.tidying.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(sub) = self.lock().find(id).cloned() else { return };
        if sub.limit_gb <= 0.0 {
            return;
        }
        let limit = (sub.limit_gb * f64::from(1 << 30)) as u64;
        let mut kept = self.history.followed(id);
        let mut used: u64 = kept.iter().map(|d| d.bytes).sum();
        kept.pop();
        let (mut count, mut bytes) = (0, 0);
        let mut failed = None;
        for download in kept {
            if used <= limit {
                break;
            }
            if let Err(err) = download.files.iter().try_for_each(|file| (self.trash)(file)) {
                failed = Some(err);
                break; // a younger one must not go in its place
            }
            if let Err(err) = self.history.trashed(&download.id) {
                eprintln!("[ytdlp-gui] could not save the history: {err}");
            }
            used -= download.bytes;
            bytes += download.bytes;
            count += 1;
        }
        if let Some(err) = failed {
            if let Ok(sub) = self.lock().find(id) {
                if !sub.note.as_deref().is_some_and(|n| n.contains(&err)) {
                    sub.add_note(&format!("Storage limit: an old video could not be moved to the trash, so it stays: {err}"));
                }
            }
        }
        let _ = self.changed(id);
        if count > 0 {
            (self.emit)("subs:trashed", json!({ "title": sub.title, "count": count, "bytes": bytes }));
        }
    }

    // ---- checking ---------------------------------------------------------

    /// Check these subscriptions (all without `ids`) in the background, one
    /// after another. `subs:check` reports the progress.
    pub fn check(self: &Arc<Self>, ids: Option<Vec<String>>, bins: Binaries) -> ApiResult<()> {
        let (ids, cancel) = {
            let mut g = self.lock();
            if g.cancel_check.is_some() {
                return Err(ApiError::new("A check is already running"));
            }
            let ids: Vec<String> =
                g.subs.iter().map(|s| s.id.clone()).filter(|id| ids.as_ref().is_none_or(|i| i.contains(id))).collect();
            if ids.is_empty() {
                return Err(ApiError::new("Nothing to check"));
            }
            let (tx, rx) = watch::channel(false);
            g.cancel_check = Some(tx);
            (ids, rx)
        };
        let subs = self.clone();
        tauri::async_runtime::spawn(async move {
            let job = {
                let subs = subs.clone();
                tauri::async_runtime::spawn(async move { subs.run_check(ids, bins, cancel).await })
            };
            // Whatever happens, the next check must be able to start.
            let result = job.await.unwrap_or_else(|err| json!({ "running": false, "error": err.to_string() }));
            {
                let mut g = subs.lock();
                g.cancel_check = None;
                g.check = result.clone();
            }
            (subs.emit)("subs:check", result);
        });
        Ok(())
    }

    pub fn cancel_check(&self) -> bool {
        self.lock().cancel_check.as_ref().is_some_and(|tx| tx.send(true).is_ok())
    }

    async fn run_check(&self, ids: Vec<String>, bins: Binaries, mut cancel: watch::Receiver<bool>) -> Value {
        let (mut found, mut queued, mut failed, mut unchecked, mut done) = (0, 0, 0, 0, 0);
        let mut asked: HashSet<String> = HashSet::new();
        let mut blocked: HashMap<String, String> = HashMap::new();
        for id in &ids {
            if *cancel.borrow() {
                break;
            }
            // Removed since the check started?
            let Ok(sub) = self.lock().find(id).cloned() else { continue };
            let progress =
                json!({ "running": true, "id": id, "title": sub.title, "done": done, "total": ids.len(), "found": found });
            self.lock().check = progress.clone();
            (self.emit)("subs:check", progress.clone());

            let site = sites::name(&sub.url);
            if let Some(help) = blocked.get(&site) {
                unchecked += 1;
                self.set_error(id, format!("Not checked. {help}"));
                done += 1;
                continue;
            }
            if !asked.insert(site.clone()) && !pause(&mut cancel).await {
                break;
            }
            let info = fetch_info(&sub.url, false, &sub.opts, &bins, &mut cancel, &self.pids).await;
            match info.and_then(|info| parse_listing(&info, limit(&sub.url))) {
                Err(err) if err.code.as_deref() == Some("cancelled") => break,
                Err(err) => {
                    failed += 1;
                    if sites::is_blocked(&err.message) {
                        blocked.insert(site.clone(), sites::block_help(&site, sub.opts.uses_cookies()));
                    }
                    self.set_error(id, explain(err, &sub).message);
                }
                Ok(listing) => {
                    let listed: Vec<Video> = listing.videos.iter().take(2).cloned().collect();
                    let (new, auto) = self.apply(id, listing);
                    let look = self.look_up(id, &auto, &listed, &bins, &mut cancel, &progress).await;
                    if look.blocked {
                        blocked.insert(site.clone(), sites::block_help(&site, sub.opts.uses_cookies()));
                    }
                    found += new.saturating_sub(look.dropped);
                    queued += if *cancel.borrow() { self.leave(id, &auto) } else { self.start(id, &auto, &bins) };
                }
            }
            done += 1;
        }
        json!({
            "running": false,
            "cancelled": *cancel.borrow(),
            "done": done,
            "total": ids.len(),
            "found": found,
            "queued": queued,
            "failed": failed,
            "unchecked": unchecked,
        })
    }

    fn set_error(&self, id: &str, message: String) {
        if let Ok(sub) = self.lock().find(id) {
            sub.error = Some(message);
            sub.failed = Some(queue::now());
        }
        let _ = self.changed(id); // removed meanwhile, or reported by the next save
    }

    /// Store a check's result. Returns how many new videos there are, and the
    /// keys of those to download automatically.
    fn apply(&self, id: &str, listing: Listing) -> (usize, Vec<String>) {
        let result = {
            let mut g = self.lock();
            let Ok(sub) = g.find(id) else { return (0, Vec::new()) };
            let before = sub.new.len();
            let mut auto = sub.merge(listing, queue::now());
            // What the user already downloaded by hand is no news either.
            if !auto.is_empty() {
                let keys: Vec<Vec<String>> = sub
                    .new
                    .iter()
                    .map(|v| if auto.contains(&v.key) { vec![v.key.clone(), links::link_key(&v.url, false)] } else { vec![] })
                    .collect();
                let mut have = self.history.downloaded(&keys, sub.opts.preset).into_iter();
                sub.new.retain(|_| !have.next().unwrap_or(false));
                auto.retain(|k| sub.new.iter().any(|v| v.key == *k));
            }
            (sub.new.len().saturating_sub(before), auto)
        };
        // Saved now: a crash must not make the same videos new again.
        if let Err(err) = self.changed(id) {
            self.set_error(id, format!("Not downloaded: {}", err.message));
            return (result.0, Vec::new());
        }
        result
    }

    /// Queue the automatic downloads among the new videos.
    fn start(&self, id: &str, auto: &[String], bins: &Binaries) -> usize {
        // Those that turned out to be for members only wait for the user, and so
        // do those the rules cannot judge.
        let (keys, unsure): (Vec<String>, bool) = {
            let mut g = self.lock();
            let Ok(sub) = g.find(id) else { return 0 };
            let ready = || sub.new.iter().filter(|v| auto.contains(&v.key) && !v.restricted);
            let keys = ready().filter(|v| sub.judge(v) == Verdict::Wanted).map(|v| v.key.clone()).collect();
            let unsure = ready().any(|v| sub.judge(v) == Verdict::Unknown);
            if unsure {
                sub.add_note("Videos whose title or length is unknown are not downloaded automatically, because of the rules.");
            }
            (keys, unsure)
        };
        if unsure {
            let _ = self.changed(id);
        }
        if keys.is_empty() {
            return 0;
        }
        let (queued, error) = self.enqueue(id, &keys, bins).unwrap_or_else(|err| (0, Some(err)));
        if let Some(err) = error {
            self.set_error(id, format!("Not downloaded: {}", err.message));
        }
        queued
    }

    /// The check was cancelled, or the app is closing, before these were queued.
    fn leave(&self, id: &str, auto: &[String]) -> usize {
        if !auto.is_empty() {
            if let Ok(sub) = self.lock().find(id) {
                sub.add_note("The check was cancelled, so the new videos were not downloaded automatically.");
            }
            let _ = self.changed(id);
        }
        0
    }

    /// Look up titles that the listing lacks, for new videos only, and the name
    /// of the account. A failure costs nothing but the title.
    async fn look_up(
        &self,
        id: &str,
        first: &[String],
        listed: &[Video],
        bins: &Binaries,
        cancel: &mut watch::Receiver<bool>,
        progress: &Value,
    ) -> LookUp {
        let mut result = LookUp::default();
        let Ok(sub) = self.lock().find(id).cloned() else { return result };
        let mut videos: Vec<&Video> = sub.new.iter().filter(|v| (v.untitled() || sub.judge(v) == Verdict::Unknown) && v.tries < LOOKUP_TRIES).collect();
        videos.sort_by_key(|v| !first.contains(&v.key));
        videos.truncate(MAX_LOOKUPS);
        let mut nameless = sub.nameless();
        for (i, video) in videos.iter().enumerate() {
            let mut progress = progress.clone();
            progress["detail"] = json!(format!("title {} of {}", i + 1, videos.len()));
            self.lock().check = progress.clone();
            (self.emit)("subs:check", progress);
            if !pause(cancel).await {
                return result;
            }
            let info = fetch_info(&video.url, true, &sub.opts, bins, cancel, &self.pids).await;
            if info.as_ref().is_err_and(|e| e.code.as_deref() == Some("cancelled")) {
                return result;
            }
            result.blocked = info.as_ref().is_err_and(|e| sites::is_blocked(&e.message));
            {
                let mut g = self.lock();
                let Ok(sub) = g.find(id) else { return result };
                match info.as_ref().map(parse_details) {
                    Ok(details) if details.list => {
                        sub.new.retain(|v| v.key != video.key);
                        sub.add_note(&skipped_lists(1, &video.url));
                        result.dropped += 1;
                    }
                    Ok(details) => {
                        if let Some(v) = sub.new.iter_mut().find(|v| v.key == video.key) {
                            let lacking = details.title.is_none() || (sub.rules.need_length() && details.duration.is_none());
                            v.tries += u8::from(lacking);
                            if let Some(title) = details.title {
                                v.title = title;
                            }
                            v.duration = details.duration.or(v.duration);
                            v.restricted |= details.restricted;
                        }
                        let before = sub.new.len();
                        let new = std::mem::take(&mut sub.new);
                        sub.new = sub.sort_out(new);
                        result.dropped += before - sub.new.len();
                        let account = details.account.filter(|a| nameless.as_ref().is_some_and(|p| p.key == a.key));
                        if let Some(account) = account {
                            sub.title = account.name;
                            nameless = None;
                        }
                    }
                    Err(err) => {
                        if let Some(v) = sub.new.iter_mut().find(|v| v.key == video.key) {
                            v.tries += u8::from(!result.blocked);
                            v.restricted |= err.message.contains("supporter-only");
                        }
                    }
                }
            }
            if self.changed(id).is_err() || result.blocked {
                return result; // removed meanwhile
            }
        }
        if let Some(page) = nameless {
            if let Ok(Some(name)) = self.account_name(&page, listed, &sub.opts, bins, cancel).await {
                if let Ok(sub) = self.lock().find(id) {
                    sub.title = name;
                }
                let _ = self.changed(id);
            }
        }
        result
    }

    /// App exit: stop running checks.
    pub fn shutdown(&self) {
        self.cancel_check();
        self.cancel_add();
        for pid in self.pids.lock().unwrap_or_else(|e| e.into_inner()).iter() {
            queue::kill(*pid, Sig::Kill);
        }
    }
}

#[cfg(test)]
#[path = "subscriptions_tests.rs"]
pub mod tests;
