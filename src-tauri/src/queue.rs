//! The download queue: one download at a time on a background task.
//!
//! State changes are pushed to the frontend as Tauri events:
//!   queue:item      full item JSON (added or changed)
//!   queue:progress  {id, status, downloaded, total, percent, speed, eta, ...}
//!   queue:log       {id, line}
//!   queue:removed   {ids}
//!   queue:schedule  {open, until} of the night downloads window, or null when off
//!   queue:done      {id, title, status, error, record}  once per finished download;
//!                   `record` is its history entry if any file was saved
//!   queue:ended     how the downloads went (`finish::Tally`), once none is left,
//!                   not even one that waits for the night
//!
//! The queue survives restarts: items are saved to `queue.json` (without logs)
//! shortly after each change, and on launch interrupted or still-queued
//! downloads are queued again (yt-dlp resumes their `.part` files).
//!
//! With night downloads on, queued items wait for a daily time window (see
//! `schedule.rs`) unless the user starts them. It only decides what starts next:
//! a running download is left alone when the window ends.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::sync::{mpsc, Notify};

use crate::binaries::{self, Binaries};
use crate::convert::{self, Target};
use crate::error::{ApiError, ApiResult};
use crate::finish::Tally;
use crate::history::Record;
use crate::links;
use crate::options::{
    self, DownloadOptions, ACCOUNT_PREFIX, FILEPATH_PREFIX, PROGRESS_PREFIX, TITLE_PREFIX, VIDEO_PREFIX,
};
use crate::schedule::{Gate, Window};
use crate::sites::{self, Account};

const MAX_ITEMS: usize = 200;
const LOG_LINES: usize = 1000;
const KILL_GRACE: Duration = Duration::from_secs(5);
const SAVE_EVERY: Duration = Duration::from_secs(1);
/// How often the clock is compared with the night downloads window. Not one
/// long sleep: that would be late after the computer slept or its clock changed.
const CLOCK_EVERY: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(5) };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Queued,
    Downloading,
    Completed,
    Failed,
    Cancelled,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Status::Queued => "queued",
            Status::Downloading => "downloading",
            Status::Completed => "completed",
            Status::Failed => "failed",
            Status::Cancelled => "cancelled",
        }
    }

    fn parse(s: &str) -> Option<Status> {
        [Status::Queued, Status::Downloading, Status::Completed, Status::Failed, Status::Cancelled]
            .into_iter()
            .find(|st| st.as_str() == s)
    }

    fn finished(self) -> bool {
        matches!(self, Status::Completed | Status::Failed | Status::Cancelled)
    }
}

pub fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// What `queue.json` keeps of an item.
#[derive(Debug, Serialize, Deserialize)]
struct SavedItem {
    id: String,
    opts: DownloadOptions,
    title: String,
    title_known: bool,
    thumbnail: Option<String>,
    output_dir: String,
    status: String,
    error: Option<String>,
    filepaths: Vec<String>,
    #[serde(default)]
    videos: Vec<String>,
    created: f64,
    started: Option<f64>,
    finished: Option<f64>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    start_now: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    followed: Option<String>,
}

pub struct QueueItem {
    id: String,
    opts: DownloadOptions,
    /// The yt-dlp command; empty means "build it when the download starts"
    /// (restored and retried items, so they use the current binaries).
    cmd: Vec<String>,
    title: String,
    title_known: bool,
    thumbnail: Option<String>,
    summary: String,
    output_dir: String,
    status: Status,
    phase: Option<String>,
    progress: Option<Map<String, Value>>,
    error: Option<String>,
    filepaths: Vec<String>,
    /// `links::video_key` of each saved video, and of the one in progress.
    videos: Vec<String>,
    current_video: Option<String>,
    /// Who published it, if all its videos have the same account.
    account: Option<Account>,
    account_seen: bool,
    /// The link turned out to be a list.
    is_list: bool,
    created: f64,
    started: Option<f64>,
    finished: Option<f64>,
    log: VecDeque<String>,
    pid: Option<u32>,
    cancel_requested: bool,
    /// The user started it by hand: it does not wait for the night.
    start_now: bool,
    /// The subscription it is downloaded for.
    followed: Option<String>,
    /// yt-dlp found a file that was there before.
    existed: bool,
}

impl QueueItem {
    fn new(opts: DownloadOptions, cmd: Vec<String>, title: Option<String>, thumbnail: Option<String>) -> Self {
        let output_dir = cmd
            .iter()
            .position(|a| a == "-P")
            .and_then(|i| cmd.get(i + 1))
            .cloned()
            .unwrap_or_default();
        let title = title.filter(|t| !t.is_empty());
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        Self {
            id,
            summary: options::describe(&opts),
            title_known: title.is_some(),
            title: title.unwrap_or_else(|| opts.url.clone()),
            thumbnail: thumbnail.filter(|t| !t.is_empty()),
            output_dir,
            opts,
            cmd,
            status: Status::Queued,
            phase: None,
            progress: None,
            error: None,
            filepaths: Vec::new(),
            videos: Vec::new(),
            current_video: None,
            account: None,
            account_seen: false,
            is_list: false,
            created: now(),
            started: None,
            finished: None,
            log: VecDeque::new(),
            pid: None,
            cancel_requested: false,
            start_now: false,
            followed: None,
            existed: false,
        }
    }

    fn to_saved(&self) -> SavedItem {
        SavedItem {
            id: self.id.clone(),
            opts: self.opts.clone(),
            title: self.title.clone(),
            title_known: self.title_known,
            thumbnail: self.thumbnail.clone(),
            output_dir: self.output_dir.clone(),
            status: self.status.as_str().to_string(),
            error: self.error.clone(),
            filepaths: self.filepaths.clone(),
            videos: self.videos.clone(),
            created: self.created,
            started: self.started,
            finished: self.finished,
            start_now: self.start_now,
            followed: self.followed.clone(),
        }
    }

    /// Rebuild an item from `queue.json`. A download that was running when the
    /// app quit is queued again.
    fn from_saved(saved: SavedItem) -> Option<Self> {
        let mut status = Status::parse(&saved.status)?;
        let mut started = saved.started;
        if status == Status::Downloading {
            status = Status::Queued;
            started = None;
        }
        Some(Self {
            id: saved.id,
            summary: options::describe(&saved.opts),
            opts: saved.opts,
            cmd: Vec::new(),
            title: saved.title,
            title_known: saved.title_known,
            thumbnail: saved.thumbnail,
            output_dir: saved.output_dir,
            status,
            phase: None,
            progress: None,
            error: saved.error,
            filepaths: saved.filepaths,
            videos: saved.videos,
            current_video: None,
            account: None,
            account_seen: false,
            is_list: false,
            created: saved.created,
            started,
            finished: saved.finished,
            log: VecDeque::new(),
            pid: None,
            cancel_requested: false,
            start_now: saved.start_now,
            followed: saved.followed,
            existed: false,
        })
    }

    /// Back to a fresh queued state, for a retry.
    fn reset(&mut self) {
        self.cmd.clear();
        self.status = Status::Queued;
        self.phase = None;
        self.progress = None;
        self.error = None;
        self.filepaths.clear();
        self.videos.clear();
        self.current_video = None;
        self.account = None;
        self.account_seen = false;
        self.is_list = false;
        self.started = None;
        self.finished = None;
        self.log.clear();
        self.pid = None;
        self.cancel_requested = false;
        self.start_now = false;
        self.existed = false;
    }

    /// The history entry of a finished download; None if it saved nothing.
    fn to_record(&self) -> Option<Record> {
        if !self.status.finished() || self.filepaths.is_empty() {
            return None;
        }
        Some(Record {
            // Not the queue ID: the same item can be retried and finish twice.
            id: uuid::Uuid::new_v4().simple().to_string(),
            title: self.title.clone(),
            finished: self.finished.unwrap_or_else(now),
            output_dir: self.output_dir.clone(),
            files: self.filepaths.clone(),
            videos: self.videos.clone(),
            partial: self.status != Status::Completed,
            account: self.account.clone(),
            // Not sure whose file it is: then it is not the subscription's.
            followed: self.followed.clone().filter(|_| !self.existed),
            trashed: false,
            opts: self.opts.clone(),
        })
    }

    fn runnable(&self) -> bool {
        self.status == Status::Queued && !self.cancel_requested
    }

    fn to_json(&self) -> Value {
        let mut json = json!({
            "id": self.id,
            "url": self.opts.url,
            "title": self.title,
            "thumbnail": self.thumbnail,
            "summary": self.summary,
            "mode": self.opts.mode.as_str(),
            "playlist": self.opts.is_playlist(),
            "output_dir": self.output_dir,
            "status": self.status.as_str(),
            "phase": self.phase,
            "progress": self.progress,
            "error": self.error,
            "filepaths": self.filepaths,
            "created": self.created,
            "started": self.started,
            "finished": self.finished,
        });
        if self.start_now {
            json["start_now"] = json!(true);
        }
        if self.status == Status::Failed && self.error.as_deref().is_some_and(sites::may_be_outdated) {
            json["outdated"] = json!(true);
        }
        json
    }
}

// --------------------------------------------------------------------------
// Output parsing
// --------------------------------------------------------------------------

fn num(s: &str) -> Option<f64> {
    s.parse::<f64>().ok().filter(|f| f.is_finite())
}

/// Parse a `__PROG__|...` line into (progress fields, title).
pub fn parse_progress(line: &str) -> Option<(Map<String, Value>, Option<String>)> {
    if !line.starts_with(PROGRESS_PREFIX) {
        return None;
    }
    let parts: Vec<&str> = line.splitn(11, '|').collect();
    if parts.len() < 11 {
        return None;
    }
    let (status, downloaded, total, estimate, speed, eta, format_id, pl_index, n_entries, title) =
        (parts[1], parts[2], parts[3], parts[4], parts[5], parts[6], parts[7], parts[8], parts[9], parts[10]);
    let done = num(downloaded);
    let tot = num(total).filter(|t| *t != 0.0).or_else(|| num(estimate));
    let percent = match (done, tot) {
        (Some(d), Some(t)) if t != 0.0 => Some(((d / t * 100.0).min(100.0) * 10.0).round() / 10.0),
        _ => None,
    };
    let int = |s: &str| num(s).filter(|f| *f != 0.0).map(|f| f as i64);
    let na = |s: &str| if s == "NA" { None } else { Some(s.to_string()) };

    let mut m = Map::new();
    m.insert("status".into(), json!(status));
    m.insert("downloaded".into(), json!(done));
    m.insert("total".into(), json!(tot));
    m.insert("percent".into(), json!(percent));
    m.insert("speed".into(), json!(num(speed)));
    m.insert("eta".into(), json!(num(eta)));
    m.insert("format_id".into(), json!(na(format_id)));
    m.insert("playlist_index".into(), json!(int(pl_index)));
    m.insert("playlist_count".into(), json!(int(n_entries)));
    Some((m, na(title)))
}

/// ffmpeg's own status line ("size= 1005kB time=00:00:30.48 ... speed= 683x"),
/// printed instead of yt-dlp progress when ffmpeg downloads: clips and some
/// live streams.
fn is_ffmpeg_stats(line: &str) -> bool {
    (line.starts_with("frame=") || line.starts_with("size=")) && line.contains("time=")
}

/// Progress fields from an ffmpeg status line. `duration` is the clip length
/// in seconds; without it there is no percentage.
fn parse_ffmpeg_stats(line: &str, duration: Option<f64>) -> Map<String, Value> {
    let field = |key: &str| {
        let rest = &line[line.find(key)? + key.len()..];
        rest.split_whitespace().next()
    };
    let done = field("time=").and_then(|t| {
        if t.starts_with('-') {
            return Some(0.0); // before the first packet
        }
        t.split(':').try_fold(0.0, |total, part| Some(total * 60.0 + part.parse::<f64>().ok()?))
    });
    let size = field("size=").and_then(|s| {
        let digits = s.trim_end_matches(|c: char| !c.is_ascii_digit());
        digits.parse::<f64>().ok().map(|kb| kb * 1024.0) // "kB" or "KiB", both 1024
    });
    let speed = field("speed=").and_then(|s| num(s.trim_end_matches('x'))).filter(|s| *s > 0.0);
    let left = duration.zip(done).map(|(d, t)| (d - t).max(0.0));
    let percent = duration.zip(done).map(|(d, t)| ((t / d * 100.0).min(100.0) * 10.0).round() / 10.0);

    let mut m = Map::new();
    m.insert("status".into(), json!("downloading"));
    m.insert("downloaded".into(), json!(size));
    m.insert("percent".into(), json!(percent));
    m.insert("eta".into(), json!(left.zip(speed).map(|(l, s)| (l / s).round())));
    m
}

/// Map yt-dlp status lines to a coarse phase for the UI.
pub fn classify_phase(line: &str) -> Option<&'static str> {
    let starts = |prefixes: &[&str]| prefixes.iter().any(|p| line.starts_with(p));
    if starts(&["[Merger]"]) {
        Some("merging")
    } else if starts(&["[ExtractAudio]"]) {
        Some("extracting audio")
    } else if starts(&["[SponsorBlock]", "[ModifyChapters]"]) {
        Some("sponsorblock")
    } else if starts(&["[EmbedSubtitle]", "[EmbedThumbnail]", "[Metadata]"]) {
        Some("embedding")
    } else if starts(&["[Fixup", "[VideoConvertor]", "[VideoRemuxer]"]) {
        Some("post-processing")
    } else if starts(&["[download] Destination:"]) {
        Some("downloading")
    } else {
        None
    }
}

// --------------------------------------------------------------------------
// Process control
// --------------------------------------------------------------------------

#[derive(Clone, Copy)]
pub enum Sig {
    Term,
    Kill,
}

/// Signal a child's whole process group (yt-dlp + its ffmpeg children).
#[cfg(unix)]
pub fn kill(pid: u32, sig: Sig) {
    let sig = match sig {
        Sig::Term => libc::SIGTERM,
        Sig::Kill => libc::SIGKILL,
    };
    // SAFETY: plain syscall; the child runs in its own group (process_group(0)), so pgid == pid.
    unsafe {
        libc::killpg(pid as libc::pid_t, sig);
    }
}

/// No process groups or signals on Windows: terminate the whole tree.
#[cfg(windows)]
pub fn kill(pid: u32, _sig: Sig) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .spawn();
}

/// Read up to the next CR or LF into `buf` (without it); false at the end of
/// the stream. ffmpeg redraws its status line with bare CRs.
async fn read_line<R: AsyncRead + Unpin>(reader: &mut BufReader<R>, buf: &mut Vec<u8>) -> std::io::Result<bool> {
    buf.clear();
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            return Ok(!buf.is_empty());
        }
        if let Some(end) = chunk.iter().position(|b| matches!(b, b'\r' | b'\n')) {
            buf.extend_from_slice(&chunk[..end]);
            reader.consume(end + 1);
            return Ok(true);
        }
        let len = chunk.len();
        buf.extend_from_slice(chunk);
        reader.consume(len);
    }
}

/// Forward each output line of a child stream (lossy UTF-8, CR/LF stripped).
fn pump<R: AsyncRead + Unpin + Send + 'static>(reader: R, tx: mpsc::UnboundedSender<String>) {
    tauri::async_runtime::spawn(async move {
        let mut reader = BufReader::with_capacity(64 * 1024, reader);
        let mut buf = Vec::new();
        while let Ok(true) = read_line(&mut reader, &mut buf).await {
            if tx.send(String::from_utf8_lossy(&buf).into_owned()).is_err() {
                break;
            }
        }
    });
}

// --------------------------------------------------------------------------
// Queue
// --------------------------------------------------------------------------

struct Inner {
    items: IndexMap<String, QueueItem>,
    active: Option<String>,
    /// Night downloads; None while switched off.
    window: Option<Window>,
    /// How it went since the queue was last empty.
    tally: Tally,
}

impl Inner {
    fn busy(&self) -> bool {
        self.active.is_some() || self.items.values().any(QueueItem::runnable)
    }
}

/// Sends one event to the frontend (`app_handle.emit` in the app).
pub type Emit = Box<dyn Fn(&str, Value) + Send + Sync>;

/// Where the current time stands to a window (`Local::now` in the app).
pub type Clock = Box<dyn Fn(Window) -> Gate + Send + Sync>;

pub struct Queue {
    inner: Mutex<Inner>,
    pending: mpsc::UnboundedSender<String>,
    emit: Emit,
    /// `queue.json`; None keeps the queue in memory only.
    store: Option<PathBuf>,
    dirty: AtomicBool,
    /// Set on app exit, after the final save: later changes (the killed
    /// download turning "cancelled") must not overwrite it.
    closing: AtomicBool,
    clock: Clock,
    /// The worker should look at the queue again.
    wake: Notify,
    window_changed: Notify,
}

impl Queue {
    /// Create the queue, restore it from `store` and start its worker.
    pub fn start(emit: Emit, store: Option<PathBuf>, window: Option<Window>, clock: Clock) -> Arc<Queue> {
        let (tx, rx) = mpsc::unbounded_channel();
        let items = store.as_deref().map(load).unwrap_or_default();
        let queue = Arc::new(Queue {
            inner: Mutex::new(Inner { items, active: None, window, tally: Tally::default() }),
            pending: tx,
            emit,
            store,
            dirty: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            clock,
            wake: Notify::new(),
            window_changed: Notify::new(),
        });
        for (id, item) in &queue.lock().items {
            if item.status == Status::Queued {
                let _ = queue.pending.send(id.clone());
            }
        }
        let worker = queue.clone();
        tauri::async_runtime::spawn(async move { worker.work(rx).await });
        let watcher = queue.clone();
        tauri::async_runtime::spawn(async move { watcher.watch_clock().await });
        if queue.store.is_some() {
            let saver = queue.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::time::sleep(SAVE_EVERY).await;
                    if saver.dirty.swap(false, Ordering::SeqCst) {
                        saver.save();
                    }
                }
            });
        }
        queue
    }

    /// Write `queue.json` (atomically: temp file + rename).
    fn save(&self) {
        let Some(path) = &self.store else { return };
        if self.closing.load(Ordering::SeqCst) {
            return;
        }
        let saved: Vec<SavedItem> = self.lock().items.values().map(QueueItem::to_saved).collect();
        let result = (|| -> std::io::Result<()> {
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            let tmp = path.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec_pretty(&saved)?)?;
            std::fs::rename(&tmp, path)
        })();
        if let Err(err) = result {
            eprintln!("[ytdlp-gui] could not save the queue: {err}");
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn emit(&self, event: &str, payload: Value) {
        // Progress and log lines are not saved; everything else is a change.
        if !matches!(event, "queue:progress" | "queue:log" | "queue:schedule") {
            self.dirty.store(true, Ordering::SeqCst);
        }
        (self.emit)(event, payload);
    }

    fn emit_item(&self, item: &QueueItem) {
        self.emit("queue:item", item.to_json());
    }

    /// A download ended: the app may notify about it and adds it to the history.
    fn emit_done(&self, item: &QueueItem) {
        if self.closing.load(Ordering::SeqCst) {
            return; // stopped by the app's exit; it resumes on the next launch
        }
        self.emit(
            "queue:done",
            json!({
                "id": item.id,
                "title": item.title,
                "status": item.status.as_str(),
                "error": item.error,
                "record": item.to_record(),
            }),
        );
    }

    /// History entries of the finished downloads still in the queue.
    pub fn records(&self) -> Vec<Record> {
        self.lock().items.values().filter_map(QueueItem::to_record).collect()
    }

    pub fn snapshot(&self) -> Value {
        let g = self.lock();
        json!({
            "items": g.items.values().map(QueueItem::to_json).collect::<Vec<_>>(),
            "active": g.active,
            "schedule": self.gate(&g).map(Gate::to_json),
        })
    }

    // ---- night downloads ---------------------------------------------------

    fn gate(&self, g: &Inner) -> Option<Gate> {
        g.window.map(&self.clock)
    }

    /// Hold downloads back until this window; None lets them run at any time.
    pub fn set_window(&self, window: Option<Window>) {
        self.lock().window = window;
        self.window_changed.notify_one();
    }

    /// Do not let this item (or, without an ID, any that waits now) wait for the
    /// night. Returns how many items that changed.
    pub fn start_now(&self, id: Option<&str>) -> ApiResult<usize> {
        let mut changed = 0;
        {
            let mut g = self.lock();
            if id.is_some_and(|id| !g.items.contains_key(id)) {
                return Err(ApiError::new("Unknown queue item"));
            }
            for item in g.items.values_mut().filter(|i| id.is_none_or(|id| i.id == id)) {
                if item.runnable() && !item.start_now {
                    item.start_now = true;
                    self.emit_item(item);
                    changed += 1;
                }
            }
        }
        self.wake.notify_one();
        Ok(changed)
    }

    /// Wake the worker and tell the frontend when the window opens or closes.
    async fn watch_clock(self: Arc<Self>) {
        let mut last = None;
        loop {
            let gate = {
                let g = self.lock();
                let gate = self.gate(&g);
                if gate != last {
                    self.emit("queue:schedule", json!(gate.map(Gate::to_json)));
                }
                gate
            };
            if gate.is_some() || last.is_some() {
                self.wake.notify_one();
            }
            last = gate;
            if gate.is_some() {
                let _ = tokio::time::timeout(CLOCK_EVERY, self.window_changed.notified()).await;
            } else {
                self.window_changed.notified().await;
            }
        }
    }

    pub fn log(&self, id: &str) -> Option<Vec<String>> {
        self.lock().items.get(id).map(|i| i.log.iter().cloned().collect())
    }

    pub fn add(
        &self,
        opts: DownloadOptions,
        title: Option<String>,
        thumbnail: Option<String>,
        bins: &Binaries,
    ) -> ApiResult<Value> {
        self.add_for(None, opts, title, thumbnail, bins)
    }

    /// `followed`: the subscription it is downloaded for.
    pub fn add_for(
        &self,
        followed: Option<String>,
        opts: DownloadOptions,
        title: Option<String>,
        thumbnail: Option<String>,
        bins: &Binaries,
    ) -> ApiResult<Value> {
        let out_dir = options::resolve_output_dir(&opts.output_dir)?;
        let cmd = options::build_download_cmd(&opts, &out_dir, bins)?;
        let item = QueueItem { followed, ..QueueItem::new(opts, cmd, title, thumbnail) };
        let id = item.id.clone();
        let json = item.to_json();
        {
            let mut g = self.lock();
            self.prune(&mut g);
            if !g.busy() {
                g.tally = Tally::default();
            }
            g.items.insert(id.clone(), item);
        }
        let _ = self.pending.send(id);
        self.emit("queue:item", json.clone());
        Ok(json)
    }

    fn prune(&self, g: &mut Inner) {
        while g.items.len() >= MAX_ITEMS {
            let Some(victim) = g.items.values().find(|i| i.status.finished()).map(|i| i.id.clone()) else {
                break;
            };
            g.items.shift_remove(&victim);
            self.emit("queue:removed", json!({ "ids": [victim] }));
        }
    }

    pub fn cancel(self: &Arc<Self>, id: &str) -> ApiResult<bool> {
        let mut g = self.lock();
        let Some(item) = g.items.get_mut(id) else {
            return Err(ApiError::new("Unknown queue item"));
        };
        if item.status.finished() || item.cancel_requested {
            return Ok(false);
        }
        item.cancel_requested = true;
        if item.status == Status::Queued {
            item.status = Status::Cancelled;
            item.finished = Some(now());
            self.emit_item(item);
            g.tally.cancelled += 1;
            return Ok(true);
        }
        item.phase = Some("cancelling".into());
        self.emit_item(item);
        if let Some(pid) = item.pid {
            kill(pid, Sig::Term);
            let queue = self.clone();
            let id = id.to_string();
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(KILL_GRACE).await;
                // Still running after the grace period: force it.
                let still = queue.lock().items.get(&id).and_then(|i| i.pid);
                if still == Some(pid) {
                    kill(pid, Sig::Kill);
                }
            });
        }
        Ok(true)
    }

    /// What "Show" opens for an item: its last saved file that still exists,
    /// else its output folder.
    pub fn reveal_path(&self, id: &str) -> Option<PathBuf> {
        let g = self.lock();
        let item = g.items.get(id)?;
        item.filepaths
            .iter()
            .rev()
            .map(PathBuf::from)
            .find(|p| p.exists())
            .or_else(|| Some(PathBuf::from(&item.output_dir)).filter(|p| !p.as_os_str().is_empty()))
    }

    /// Queue a failed or cancelled item again.
    pub fn retry(&self, id: &str) -> ApiResult<bool> {
        {
            let mut g = self.lock();
            let busy = g.busy();
            let Some(item) = g.items.get_mut(id) else {
                return Err(ApiError::new("Unknown queue item"));
            };
            if !matches!(item.status, Status::Failed | Status::Cancelled) {
                return Ok(false);
            }
            item.reset();
            self.emit_item(item);
            if !busy {
                g.tally = Tally::default();
            }
        }
        let _ = self.pending.send(id.to_string());
        Ok(true)
    }

    pub fn remove(&self, id: &str) -> ApiResult<bool> {
        let mut g = self.lock();
        let Some(item) = g.items.get_mut(id) else { return Ok(false) };
        if item.status == Status::Downloading {
            return Err(ApiError::new("Cancel the download before removing it"));
        }
        if item.status == Status::Queued {
            item.cancel_requested = true; // the worker skips it
            g.tally.cancelled += 1;
        }
        g.items.shift_remove(id);
        self.emit("queue:removed", json!({ "ids": [id] }));
        Ok(true)
    }

    pub fn clear_finished(&self) -> Vec<String> {
        let mut g = self.lock();
        let ids: Vec<String> = g.items.values().filter(|i| i.status.finished()).map(|i| i.id.clone()).collect();
        for id in &ids {
            g.items.shift_remove(id);
        }
        if !ids.is_empty() {
            self.emit("queue:removed", json!({ "ids": ids }));
        }
        ids
    }

    /// App exit: save the queue as it is (so an interrupted download resumes
    /// next launch), then stop the active download and its children.
    pub fn shutdown(&self) {
        self.save();
        self.closing.store(true, Ordering::SeqCst);
        let pid = {
            let mut g = self.lock();
            let active = g.active.clone();
            active.and_then(|id| g.items.get_mut(&id)).and_then(|i| {
                i.cancel_requested = true;
                i.pid
            })
        };
        if let Some(pid) = pid {
            kill(pid, Sig::Term);
            std::thread::sleep(Duration::from_millis(1500));
            kill(pid, Sig::Kill);
        }
    }

    // ---- worker ----------------------------------------------------------

    /// Take the item to run now out of `waiting`: the first one, or with night
    /// downloads on, first the ones the user started by hand.
    fn next(&self, waiting: &mut VecDeque<String>) -> Option<String> {
        let mut g = self.lock();
        let gate = self.gate(&g);
        let runnable = |id: &String| g.items.get(id).filter(|i| i.runnable());
        let by_hand = gate.and_then(|_| waiting.iter().position(|id| runnable(id).is_some_and(|i| i.start_now)));
        let id = if let Some(index) = by_hand {
            waiting.remove(index)?
        } else if gate.is_none_or(Gate::is_open) {
            // Cancelled and removed items are dropped once it is their turn.
            std::iter::from_fn(|| waiting.pop_front()).find(|id| runnable(id).is_some())?
        } else {
            return None;
        };
        g.active = Some(id.clone());
        Some(id)
    }

    async fn work(self: Arc<Self>, mut rx: mpsc::UnboundedReceiver<String>) {
        let mut waiting = VecDeque::new();
        loop {
            while let Ok(id) = rx.try_recv() {
                waiting.push_back(id);
            }
            let Some(id) = self.next(&mut waiting) else {
                tokio::select! {
                    id = rx.recv() => match id {
                        Some(id) => waiting.push_back(id),
                        None => return,
                    },
                    _ = self.wake.notified() => {}
                }
                continue;
            };
            let bins = binaries::get(false).await;
            let job = {
                let queue = self.clone();
                let id = id.clone();
                tauri::async_runtime::spawn(async move { queue.run(&id, &bins).await })
            };
            // Never let one bad job kill the worker.
            if let Err(err) = job.await {
                let mut g = self.lock();
                if let Some(item) = g.items.get_mut(&id) {
                    item.status = Status::Failed;
                    item.error = Some(format!("Internal error: {err}"));
                    item.finished = Some(now());
                    item.pid = None;
                    self.emit_item(item);
                }
            }
            self.item_ended(&id);
        }
    }

    /// Count the download that just ended, and say so if it was the last one.
    fn item_ended(&self, id: &str) {
        let mut g = self.lock();
        g.active = None;
        let item = g.items.get(id);
        let (status, file) = item.map_or((None, None), |i| (Some(i.status), i.filepaths.last().map(PathBuf::from)));
        match status {
            Some(Status::Completed) => {
                g.tally.done += 1;
                g.tally.file = file.or(g.tally.file.take());
            }
            Some(Status::Cancelled) => g.tally.cancelled += 1,
            _ => g.tally.failed += 1,
        }
        if g.busy() || self.closing.load(Ordering::SeqCst) {
            return;
        }
        let tally = std::mem::take(&mut g.tally);
        drop(g);
        self.emit("queue:ended", json!(tally));
    }

    /// Whether anything runs or waits.
    pub fn is_busy(&self) -> bool {
        self.lock().busy()
    }

    /// The saved files of a finished download that are still there.
    pub fn files(&self, id: &str) -> ApiResult<Vec<PathBuf>> {
        let g = self.lock();
        let item = g.items.get(id).filter(|i| i.status == Status::Completed);
        let item = item.ok_or_else(|| ApiError::new("This download is not finished"))?;
        Ok(item.filepaths.iter().map(PathBuf::from).filter(|p| p.is_file()).collect())
    }

    /// What a report about a download needs: link, settings, error and log.
    pub fn about(&self, id: &str) -> ApiResult<(DownloadOptions, Option<String>, String)> {
        let g = self.lock();
        let i = g.items.get(id).ok_or_else(|| ApiError::new("Unknown queue item"))?;
        Ok((i.opts.clone(), i.error.clone(), i.log.iter().map(|l| format!("{l}\n")).collect()))
    }

    fn update<F: FnOnce(&mut QueueItem) -> bool>(&self, id: &str, f: F) {
        let mut g = self.lock();
        if let Some(item) = g.items.get_mut(id) {
            if f(item) {
                self.emit_item(item);
            }
        }
    }

    async fn run(&self, id: &str, bins: &Binaries) {
        let mut cmd_line = Vec::new();
        let mut build_error = None;
        let mut secrets = options::Secrets::default();
        self.update(id, |item| {
            if item.cmd.is_empty() {
                // Restored or retried: build with the current binaries and settings.
                let built = options::resolve_output_dir(&item.opts.output_dir)
                    .and_then(|dir| options::build_download_cmd(&item.opts, &dir, bins));
                match built {
                    Ok(cmd) => item.cmd = cmd,
                    Err(err) => build_error = Some(err.message),
                }
            }
            item.started = Some(now());
            if let Some(err) = &build_error {
                item.status = Status::Failed;
                item.error = Some(err.clone());
                item.finished = Some(now());
                self.emit_done(item);
                return true;
            }
            item.status = Status::Downloading;
            item.phase = Some("starting".into());
            cmd_line = item.cmd.clone();
            secrets = item.opts.secrets();
            true
        });
        let Some((program, args)) = cmd_line.split_first() else { return };

        let mut cmd = binaries::command(program, bins);
        cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Own process group (POSIX), so cancel also stops ffmpeg children.
        #[cfg(unix)]
        cmd.process_group(0);

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(err) => {
                self.update(id, |item| {
                    item.status = Status::Failed;
                    item.error = Some(format!("Could not start yt-dlp: {err}"));
                    item.finished = Some(now());
                    item.phase = None;
                    true
                });
                return;
            }
        };

        self.started(id, child.id());

        let (tx, mut rx) = mpsc::unbounded_channel();
        if let Some(out) = child.stdout.take() {
            pump(out, tx.clone());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, tx.clone());
        }
        drop(tx);

        let mut last_error: Option<String> = None;
        while let Some(line) = rx.recv().await {
            if !line.is_empty() {
                self.handle_line(id, &secrets.hide(&line), &mut last_error);
            }
        }

        let code = match child.wait().await {
            Ok(status) => {
                #[cfg(unix)]
                {
                    use std::os::unix::process::ExitStatusExt;
                    status.code().or_else(|| status.signal().map(|s| -s)).unwrap_or(-1)
                }
                #[cfg(not(unix))]
                {
                    status.code().unwrap_or(-1)
                }
            }
            Err(_) => -1,
        };

        let converted = self.convert(id, bins).await;

        self.update(id, |item| {
            item.finished = Some(now());
            item.pid = None;
            item.phase = None;
            if item.cancel_requested {
                item.status = Status::Cancelled;
            } else if code == 0 && item.opts.single_only && item.is_list {
                item.status = Status::Failed;
                item.error = Some("This link is a list, not a single video, so nothing was downloaded. Follow it by its own link instead.".into());
            } else if let (0, Err(err)) = (code, &converted) {
                item.status = Status::Failed;
                let error = &err.message;
                item.error = Some(format!("Downloaded, but not converted: {error}"));
            } else if code == 0 {
                item.status = Status::Completed;
                if let Some(p) = item.progress.as_mut() {
                    if !p.get("percent").is_none_or(Value::is_null) {
                        p.insert("percent".into(), json!(100.0));
                        p.insert("eta".into(), json!(0));
                    }
                }
            } else {
                item.status = Status::Failed;
                item.error = Some(last_error.clone().unwrap_or_else(|| format!("yt-dlp exited with code {code}")));
            }
            self.emit_done(item);
            true
        });
    }

    /// Remember the running process, so that it can be cancelled.
    fn started(&self, id: &str, pid: Option<u32>) {
        let cancel_now = self.lock().items.get_mut(id).map(|i| {
            i.pid = pid;
            i.cancel_requested
        });
        if let (Some(true), Some(pid)) = (cancel_now, pid) {
            kill(pid, Sig::Term); // cancelled while starting
        }
    }

    /// Give the saved files the chosen codec. One that cannot be converted
    /// stays as it was downloaded.
    async fn convert(&self, id: &str, bins: &Binaries) -> ApiResult<()> {
        let (target, files) = {
            let mut g = self.lock();
            let Some(item) = g.items.get_mut(id) else { return Ok(()) };
            item.pid = None;
            (item.opts.target(), item.filepaths.clone())
        };
        let Some(target) = target else { return Ok(()) };
        let mut result = Ok(());
        for (i, file) in files.iter().enumerate() {
            match self.convert_file(id, Path::new(file), (i + 1, files.len()), &target, bins).await {
                Ok(Some(path)) => self.update(id, |item| {
                    item.filepaths[i] = path.to_string_lossy().into_owned();
                    true
                }),
                Ok(None) => {}
                Err(err) => result = Err(err),
            }
            if self.lock().items.get(id).is_none_or(|i| i.cancel_requested) {
                break;
            }
        }
        result
    }

    /// The new path, or None if there is nothing to do.
    async fn convert_file(
        &self,
        id: &str,
        path: &Path,
        (number, count): (usize, usize),
        target: &Target,
        bins: &Binaries,
    ) -> ApiResult<Option<PathBuf>> {
        let Some(job) = convert::prepare(path, target, id, bins).await? else { return Ok(None) };
        let program = bins.ffmpeg.as_ref().ok_or_else(|| ApiError::new("Converting needs ffmpeg and ffprobe"))?;
        let report = |percent: Option<f64>, eta: Option<f64>| {
            let several = count > 1;
            json!({
                "status": "converting", "percent": percent, "eta": eta,
                "playlist_index": several.then_some(number), "playlist_count": several.then_some(count),
            })
        };
        self.update(id, |item| {
            if !item.cancel_requested {
                item.phase = Some("converting".into());
            }
            item.progress = report(job.duration.map(|_| 0.0), None).as_object().cloned();
            true
        });

        let mut cmd = binaries::command(program, bins);
        cmd.args(&job.args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        #[cfg(unix)]
        cmd.process_group(0);
        let mut child = cmd.spawn().map_err(|err| ApiError::new(err.to_string()))?;
        self.started(id, child.id());
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (err_tx, mut errors) = mpsc::unbounded_channel();
        if let Some(out) = child.stdout.take() {
            pump(out, tx);
        }
        if let Some(err) = child.stderr.take() {
            pump(err, err_tx);
        }
        let mut state = (0.0, None);
        while let Some(line) = rx.recv().await {
            if !convert::parse_progress(&line, &mut state) {
                continue;
            }
            let (done, speed) = state;
            let percent = job.duration.map(|d| ((done / d * 100.0).clamp(0.0, 100.0) * 10.0).round() / 10.0);
            let eta = job.duration.zip(speed).map(|(d, s)| ((d - done).max(0.0) / s).round());
            let progress = report(percent, eta);
            if let Some(item) = self.lock().items.get_mut(id) {
                item.progress = progress.as_object().cloned();
            }
            let mut payload = progress;
            payload["id"] = json!(id);
            self.emit("queue:progress", payload);
        }
        let mut last = String::new();
        while let Some(line) = errors.recv().await {
            if !line.is_empty() {
                self.handle_line(id, &format!("[ffmpeg] {line}"), &mut None);
                last = line;
            }
        }
        let ok = child.wait().await.is_ok_and(|s| s.success());
        if let Some(item) = self.lock().items.get_mut(id) {
            item.pid = None;
            if item.cancel_requested {
                return Ok(None);
            }
        }
        if !ok {
            return Err(ApiError::new(if last.is_empty() { "ffmpeg failed" } else { &last }));
        }
        job.finish(bins).await.map(Some)
    }

    fn handle_line(&self, id: &str, line: &str, last_error: &mut Option<String>) {
        let mut g = self.lock();
        let Some(item) = g.items.get_mut(id) else { return };
        let single = !item.opts.is_playlist() && !item.is_list;

        if let Some((progress, title)) = parse_progress(line) {
            let mut changed = false;
            if let Some(title) = title.filter(|t| !t.is_empty()) {
                if !item.title_known && single {
                    item.title = title;
                    item.title_known = true;
                    changed = true;
                }
            }
            if !matches!(item.phase.as_deref(), Some("downloading" | "cancelling")) {
                item.phase = Some("downloading".into());
                changed = true;
            }
            item.progress = Some(progress.clone());
            if changed {
                self.emit_item(item);
            }
            let mut payload = Map::new();
            payload.insert("id".into(), json!(id));
            payload.extend(progress);
            self.emit("queue:progress", Value::Object(payload));
            return;
        }
        if is_ffmpeg_stats(line) {
            let duration = item.opts.clip().ok().flatten().and_then(|c| Some(c.end? - c.start));
            let progress = parse_ffmpeg_stats(line, duration);
            item.progress = Some(progress.clone());
            let mut payload = Map::new();
            payload.insert("id".into(), json!(id));
            payload.extend(progress);
            self.emit("queue:progress", Value::Object(payload));
            return;
        }
        if let Some(title) = line.strip_prefix(TITLE_PREFIX) {
            if !title.is_empty() && title != "NA" && !item.title_known && single {
                item.title = title.to_string();
                item.title_known = true;
                self.emit_item(item);
            }
            return;
        }
        if let Some(info) = line.strip_prefix(ACCOUNT_PREFIX) {
            let account = serde_json::from_str(info).ok().and_then(|info| sites::account(&info));
            if !item.account_seen {
                item.account = account;
            } else if item.account != account {
                item.account = None; // a playlist of several accounts
            }
            item.account_seen = true;
            return;
        }
        if let Some(video) = line.strip_prefix(VIDEO_PREFIX) {
            item.current_video = video.split_once(' ').and_then(|(extractor, id)| links::video_key(extractor, id));
            return;
        }
        if let Some(path) = line.strip_prefix(FILEPATH_PREFIX) {
            if let Some(video) = item.current_video.clone().filter(|v| !item.videos.contains(v)) {
                item.videos.push(video);
            }
            // A song without an album leaves an empty folder name in the path.
            let path: PathBuf = Path::new(path).components().collect();
            item.filepaths.push(path.to_string_lossy().into_owned());
            self.emit_item(item);
            return;
        }
        item.existed |= line.ends_with("has already been downloaded");
        item.is_list |= line.starts_with("[download] Downloading playlist:");
        if let Some(err) = line.strip_prefix("ERROR:") {
            *last_error = Some(err.trim().to_string());
        }
        if item.log.len() >= LOG_LINES {
            item.log.pop_front();
        }
        item.log.push_back(line.to_string());
        self.emit("queue:log", json!({ "id": id, "line": line }));
        if let Some(phase) = classify_phase(line) {
            if item.phase.as_deref() != Some(phase) && item.phase.as_deref() != Some("cancelling") {
                item.phase = Some(phase.to_string());
                self.emit_item(item);
            }
        }
    }
}

/// Items from `queue.json`; a missing or unreadable file gives an empty queue.
fn load(path: &std::path::Path) -> IndexMap<String, QueueItem> {
    let Ok(bytes) = std::fs::read(path) else { return IndexMap::new() };
    let saved: Vec<SavedItem> = serde_json::from_slice(&bytes).unwrap_or_else(|err| {
        eprintln!("[ytdlp-gui] ignoring unreadable {}: {err}", path.display());
        Vec::new()
    });
    let items: Vec<QueueItem> = saved.into_iter().filter_map(QueueItem::from_saved).collect();
    let skip = items.len().saturating_sub(MAX_ITEMS); // keep the newest
    items.into_iter().skip(skip).map(|item| (item.id.clone(), item)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_items_round_trip() {
        let opts = DownloadOptions { url: "https://example.com/v".into(), ..Default::default() };
        let mut item = QueueItem::new(opts, vec!["yt-dlp".into()], Some("Title".into()), None);
        item.status = Status::Downloading;
        item.started = Some(1.0);
        let json = serde_json::to_string(&item.to_saved()).unwrap();
        let back = QueueItem::from_saved(serde_json::from_str(&json).unwrap()).unwrap();
        assert_eq!(back.id, item.id);
        assert_eq!(back.title, "Title");
        assert_eq!(back.status, Status::Queued, "interrupted downloads are queued again");
        assert_eq!(back.started, None);
        assert!(back.cmd.is_empty(), "rebuilt when it runs");

        let mut finished = item.to_saved();
        finished.status = "completed".into();
        assert_eq!(QueueItem::from_saved(finished).unwrap().status, Status::Completed);
        let mut bogus = item.to_saved();
        bogus.status = "exploded".into();
        assert!(QueueItem::from_saved(bogus).is_none());
    }

    #[test]
    fn progress_line() {
        let (p, title) =
            parse_progress("__PROG__|downloading|512|1024|NA|2048.5|3|137|NA|NA|My | Title").unwrap();
        assert_eq!(p["percent"], json!(50.0));
        assert_eq!(p["total"], json!(1024.0));
        assert_eq!(p["format_id"], json!("137"));
        assert_eq!(p["playlist_index"], Value::Null);
        assert_eq!(title.as_deref(), Some("My | Title"));
        // Estimated total when the exact one is missing.
        let (p, _) = parse_progress("__PROG__|downloading|10|NA|40|NA|NA|NA|2|5|NA").unwrap();
        assert_eq!(p["percent"], json!(25.0));
        assert_eq!(p["playlist_index"], json!(2));
        assert!(parse_progress("[download] 5%").is_none());
    }

    #[test]
    fn ffmpeg_status_line() {
        let line = "frame=  250 fps=0.0 q=-1.0 size=    1024kB time=00:00:15.00 bitrate= 270.1kbits/s speed=   3x    ";
        assert!(is_ffmpeg_stats(line));
        let p = parse_ffmpeg_stats(line, Some(60.0));
        assert_eq!(p["percent"], json!(25.0));
        assert_eq!(p["downloaded"], json!(1024.0 * 1024.0));
        assert_eq!(p["eta"], json!(15.0));
        assert_eq!(parse_ffmpeg_stats(line, None)["percent"], Value::Null);
        // Printed before the first packet.
        let start = "size=       0kB time=-00:00:00.02 bitrate=  -0.0kbits/s speed=N/A    ";
        assert_eq!(parse_ffmpeg_stats(start, Some(60.0))["percent"], json!(0.0));
        assert_eq!(parse_ffmpeg_stats("size=N/A time=N/A speed=N/A", Some(60.0))["eta"], Value::Null);
        assert!(!is_ffmpeg_stats("[download] Destination: size=1 time=2.mp4"));
    }

    #[test]
    fn lines_end_at_cr_or_lf() {
        tauri::async_runtime::block_on(async {
            let mut reader = BufReader::with_capacity(4, &b"one\rtwo three\r\nlast"[..]);
            let (mut buf, mut lines) = (Vec::new(), Vec::new());
            while read_line(&mut reader, &mut buf).await.unwrap() {
                lines.push(String::from_utf8(buf.clone()).unwrap());
            }
            assert_eq!(lines, ["one", "two three", "", "last"]);
        });
    }

    #[test]
    fn old_saved_items_load() {
        let json = r#"{"id":"a","opts":{"url":"https://example.com/v"},"title":"T","title_known":true,"thumbnail":null,
            "output_dir":"/x","status":"queued","error":null,"filepaths":[],"created":1.0,"started":null,"finished":null}"#;
        let item = QueueItem::from_saved(serde_json::from_str(json).unwrap()).unwrap();
        assert_eq!(item.opts.clip().unwrap(), None);
    }

    #[test]
    fn phases() {
        assert_eq!(classify_phase("[Merger] Merging formats"), Some("merging"));
        assert_eq!(classify_phase("[FixupM3u8] Fixing"), Some("post-processing"));
        assert_eq!(classify_phase("[youtube] abc"), None);
    }
}

#[cfg(all(test, unix))]
#[path = "queue_tests.rs"]
mod night_tests;
