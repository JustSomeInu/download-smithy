//! Tauri commands: the former FastAPI routes.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, State};
use tauri_plugin_dialog::{DialogExt, FilePath};

use crate::binaries::{self, UpdateChannel};
use crate::clipboard::{self, CopiedLinks};
use crate::config::{self, ConfigUpdate};
use crate::convert;
use crate::desktop;
use crate::error::{ApiError, ApiResult};
use crate::finish;
use crate::history::History;
use crate::links;
use crate::metadata;
use crate::quick;
use crate::open::{Links, Opened};
use crate::options::{
    self, AudioFormat, Container, CookieBrowser, DownloadOptions, EnqueueRequest, Preset, SponsorCategory,
    DEFAULT_SUB_LANGS, DEFAULT_TEMPLATE,
};
use crate::queue::Queue;
use crate::report::Report;
use crate::subscriptions::{AddRequest, Subscriptions, UpdateRequest};
use crate::suite;

#[derive(Default)]
pub struct AppState {
    deps: tokio::sync::Mutex<Option<Value>>,
    update_lock: tokio::sync::Mutex<()>,
}

/// Cached dependency report; computed on first use or when `refresh` is set.
pub async fn dependencies(state: &AppState, refresh: bool) -> Value {
    let mut deps = state.deps.lock().await;
    if refresh || deps.is_none() {
        *deps = Some(binaries::check_dependencies(refresh).await);
    }
    deps.clone().unwrap_or(Value::Null)
}

pub async fn require_ytdlp(state: &AppState) -> ApiResult<()> {
    let deps = dependencies(state, false).await;
    if deps["yt-dlp"]["found"].as_bool() == Some(true) {
        Ok(())
    } else {
        Err(ApiError::new("yt-dlp is not installed or not on $PATH"))
    }
}

fn strs<T: Copy>(all: &[T], f: fn(T) -> &'static str) -> Vec<&'static str> {
    all.iter().map(|v| f(*v)).collect()
}

async fn status_json(deps: Value) -> Value {
    json!({
        "dependencies": deps,
        // "macos", "windows" or "linux": the UI words its hints per platform.
        "platform": std::env::consts::OS,
        "presets": Preset::ALL.iter().map(|p| json!({ "id": p.as_str(), "label": p.label() })).collect::<Vec<_>>(),
        // What the installed ffmpeg can convert to.
        "codecs": convert::offered(&convert::encoders(&binaries::get(false).await).await),
        "containers": strs(Container::ALL, Container::as_str),
        "audio_formats": strs(AudioFormat::ALL, AudioFormat::as_str),
        "sponsorblock_categories": strs(SponsorCategory::ALL, SponsorCategory::as_str),
        "cookie_browsers": strs(CookieBrowser::ALL, CookieBrowser::as_str),
        "default_template": DEFAULT_TEMPLATE,
        "default_sub_langs": DEFAULT_SUB_LANGS,
    })
}

// ---- status & config -------------------------------------------------------

#[tauri::command]
pub async fn get_status(state: State<'_, AppState>) -> ApiResult<Value> {
    Ok(status_json(dependencies(&state, false).await).await)
}

#[tauri::command]
pub async fn recheck_status(state: State<'_, AppState>) -> ApiResult<Value> {
    Ok(status_json(dependencies(&state, true).await).await)
}

#[tauri::command]
pub async fn update_ytdlp(state: State<'_, AppState>, channel: Option<UpdateChannel>) -> ApiResult<Value> {
    let result = {
        let _one_at_a_time = state.update_lock.lock().await;
        binaries::update_ytdlp(channel.unwrap_or_default()).await
    };
    // Refresh the cached versions so the header shows the new one.
    *state.deps.lock().await = Some(binaries::check_dependencies(false).await);
    Ok(result)
}

#[tauri::command]
pub async fn get_config() -> ApiResult<Value> {
    Ok(config::load_config())
}

#[tauri::command]
pub async fn put_config(queue: State<'_, Arc<Queue>>, update: ConfigUpdate) -> ApiResult<Value> {
    let night_changed = update.night_downloads.is_some();
    let cfg = config::put_config(update)?;
    if night_changed {
        queue.set_window(config::night(&cfg).active());
    }
    Ok(cfg)
}

/// A video link the user copied since the last look, or null. The frontend asks
/// when the window has gained focus.
#[tauri::command]
pub async fn copied_link(app: AppHandle, copied: State<'_, CopiedLinks>) -> ApiResult<Option<String>> {
    let enabled = config::load_config()["offer_copied_links"] == true;
    if !copied.may_read(enabled) {
        return Ok(None);
    }
    Ok(clipboard::read(&app).await.and_then(|text| copied.offer(&text)))
}

/// Links the app was started with or was given since the last call.
#[tauri::command]
pub fn take_opened(opened: State<'_, Opened>) -> Links {
    opened.take()
}

// ---- metadata & preview ----------------------------------------------------

#[tauri::command]
pub async fn fetch_metadata(state: State<'_, AppState>, mut opts: DownloadOptions) -> ApiResult<Value> {
    require_ytdlp(&state).await?;
    opts.validate()?;
    let bins = binaries::get(false).await;
    metadata::fetch(&opts, &bins).await
}

/// Picture and title of a link, if they can be had at once.
#[tauri::command]
pub async fn quick_look(mut opts: DownloadOptions) -> ApiResult<Option<quick::Look>> {
    opts.validate()?;
    Ok(tauri::async_runtime::spawn_blocking(move || quick::look(&opts)).await.ok().flatten())
}

#[tauri::command]
pub async fn preview(mut opts: DownloadOptions) -> ApiResult<Value> {
    opts.validate()?;
    let bins = binaries::get(false).await;
    options::preview_command(&opts, &bins)
}

/// Whether macOS keeps Safari's cookies from the app, which then does without them.
#[tauri::command]
pub async fn safari_closed() -> bool {
    !dirs::home_dir().is_some_and(|home| options::safari_readable(&home))
}

// ---- queue -----------------------------------------------------------------

#[tauri::command]
pub async fn get_queue(queue: State<'_, Arc<Queue>>) -> ApiResult<Value> {
    Ok(queue.snapshot())
}

#[tauri::command]
pub async fn enqueue(
    state: State<'_, AppState>,
    queue: State<'_, Arc<Queue>>,
    mut req: EnqueueRequest,
) -> ApiResult<Value> {
    require_ytdlp(&state).await?;
    req.validate()?;
    let bins = binaries::get(false).await;
    let item = queue.add(req.opts.clone(), req.title, req.thumbnail, &bins)?;
    config::remember(&req.opts);
    Ok(item)
}

#[tauri::command]
pub async fn queue_log(queue: State<'_, Arc<Queue>>, id: String) -> ApiResult<Value> {
    let lines = queue.log(&id).ok_or_else(|| ApiError::new("Unknown queue item"))?;
    Ok(json!({ "id": id, "lines": lines }))
}

#[tauri::command]
pub async fn cancel_item(queue: State<'_, Arc<Queue>>, id: String) -> ApiResult<Value> {
    Ok(json!({ "cancelled": queue.cancel(&id)? }))
}

#[tauri::command]
pub async fn retry_item(queue: State<'_, Arc<Queue>>, id: String) -> ApiResult<Value> {
    Ok(json!({ "retried": queue.retry(&id)? }))
}

/// Let a waiting download, or all of them without an `id`, start outside the
/// night downloads window.
#[tauri::command]
pub async fn start_now(queue: State<'_, Arc<Queue>>, id: Option<String>) -> ApiResult<Value> {
    Ok(json!({ "started": queue.start_now(id.as_deref())? }))
}

#[tauri::command]
pub async fn reveal_item(queue: State<'_, Arc<Queue>>, id: String) -> ApiResult<Value> {
    // Only paths the queue itself recorded, never one from the frontend.
    let path = queue.reveal_path(&id).ok_or_else(|| ApiError::new("Nothing to show for this item"))?;
    let bins = binaries::get(false).await;
    tauri::async_runtime::spawn_blocking(move || desktop::reveal(&path, &bins))
        .await
        .map_err(|err| ApiError::new(format!("Internal error: {err}")))??;
    Ok(json!({ "revealed": true }))
}

#[tauri::command]
pub async fn remove_item(queue: State<'_, Arc<Queue>>, id: String) -> ApiResult<Value> {
    if !queue.remove(&id)? {
        return Err(ApiError::new("Unknown queue item"));
    }
    Ok(json!({ "removed": [id] }))
}

#[tauri::command]
pub async fn clear_finished(queue: State<'_, Arc<Queue>>) -> ApiResult<Value> {
    Ok(json!({ "removed": queue.clear_finished() }))
}

// ---- files and folders chosen in the system's dialog ---------------------

/// Open one of the dialogs and wait for the user's choice.
async fn choose(open: impl FnOnce(Box<dyn FnOnce(Option<FilePath>) + Send>)) -> Option<PathBuf> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    open(Box::new(move |path| {
        let _ = tx.send(path);
    }));
    rx.await.ok().flatten()?.into_path().ok()
}

/// The dialog's texts, in the language of the window.
#[derive(Deserialize)]
pub struct DialogText {
    title: String,
    #[serde(default)]
    file_name: String,
    #[serde(default)]
    kind: String,
}

impl DialogText {
    /// A file name and nothing else.
    fn file_name(&self) -> String {
        self.file_name.chars().filter(|c| !matches!(c, '/' | '\\' | ':') && !c.is_control()).take(100).collect()
    }
}

/// Save the followed accounts to a file. Returns how many, or null if cancelled.
#[tauri::command]
pub async fn back_up_accounts(window: tauri::WebviewWindow, subs: Subs<'_>, text: DialogText) -> ApiResult<Option<usize>> {
    let dialog = window.dialog().file().set_parent(&window).set_title(&text.title);
    let dialog = dialog.set_file_name(text.file_name()).add_filter(&text.kind, &["json"]);
    match choose(|done| dialog.save_file(done)).await {
        Some(path) => subs.back_up(&path).map(Some),
        None => Ok(None),
    }
}

/// Add the accounts from such a file. Returns {added, known}, or null if cancelled.
#[tauri::command]
pub async fn restore_accounts(window: tauri::WebviewWindow, subs: Subs<'_>, text: DialogText) -> ApiResult<Option<Value>> {
    let dialog = window.dialog().file().set_parent(&window).set_title(&text.title).add_filter(&text.kind, &["json"]);
    let Some(path) = choose(|done| dialog.pick_file(done)).await else { return Ok(None) };
    let (added, known) = subs.restore(&path, &config::current_options(&config::load_config()))?;
    Ok(Some(json!({ "added": added, "known": known })))
}

/// Let the user pick a folder, starting at `from`.
#[tauri::command]
pub async fn choose_folder(window: tauri::WebviewWindow, from: String, text: DialogText) -> ApiResult<Option<PathBuf>> {
    let from = options::expand(&from);
    let mut dialog = window.dialog().file().set_parent(&window).set_title(&text.title);
    if from.is_absolute() && from.is_dir() {
        dialog = dialog.set_directory(from);
    }
    Ok(choose(|done| dialog.pick_folder(done)).await)
}

/// The same for a file; starts in the folder of the current one.
#[tauri::command]
pub async fn choose_file(window: tauri::WebviewWindow, from: String, text: DialogText) -> ApiResult<Option<PathBuf>> {
    let mut dialog = window.dialog().file().set_parent(&window).set_title(&text.title);
    if let Some(dir) = options::expand(&from).parent().filter(|d| d.is_absolute() && d.is_dir()) {
        dialog = dialog.set_directory(dir);
    }
    Ok(choose(|done| dialog.pick_file(done)).await)
}

// ---- when finished, send to another app, error report ----------------------

/// Tell about a finished download, in the language of the window.
#[tauri::command]
pub fn notify(app: AppHandle, heading: String, body: String) {
    let cut = |s: String| s.chars().take(1000).collect::<String>();
    desktop::notify(&app, &cut(heading), &cut(body));
}

/// Keep the computer awake after all.
#[tauri::command]
pub fn cancel_sleep(app: AppHandle) {
    finish::stop(&app);
}

const APP_ID: &str = "ytdlp-gui";
const VIDEO: &[&str] = &["mp4", "mkv", "webm", "mov", "avi", "flv", "ts", "m4v"];
const AUDIO: &[&str] = &["mp3", "m4a", "opus", "flac", "ogg", "wav", "aac"];

/// Installed apps that can go on with these downloaded files.
fn targets(dir: &Path, files: &[PathBuf]) -> Vec<suite::Entry> {
    let all = |kinds: &[&str]| {
        let known = |f: &PathBuf| f.extension().is_some_and(|e| kinds.iter().any(|k| e.eq_ignore_ascii_case(k)));
        !files.is_empty() && files.iter().all(known)
    };
    let wanted: &[&str] = match (all(VIDEO), all(AUDIO)) {
        (true, _) => &["cut-forge", "handbrake-gui", "audio-editor"],
        (_, true) => &["audio-editor"],
        _ => return Vec::new(),
    };
    suite::targets(dir, APP_ID, files).into_iter().filter(|t| wanted.contains(&t.id.as_str())).collect()
}

pub fn suite_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join(suite::DIR))
}

/// Lets Smithy Hub find this app. It opens no files.
pub fn register() {
    if let Some(dir) = suite_dir().filter(|_| !cfg!(debug_assertions)) {
        let _ = suite::register(&dir, APP_ID, "Download Smithy", env!("CARGO_PKG_VERSION"), &[]);
    }
}

#[tauri::command]
pub async fn send_targets(queue: State<'_, Arc<Queue>>, id: String) -> ApiResult<Value> {
    // Only files the queue itself recorded, never a path from the frontend.
    let files = queue.files(&id)?;
    let found = suite_dir().map(|dir| targets(&dir, &files)).unwrap_or_default();
    Ok(found.into_iter().map(|t| json!({ "id": t.id, "name": t.name })).collect())
}

#[tauri::command]
pub async fn send_to(queue: State<'_, Arc<Queue>>, id: String, target: String) -> ApiResult<()> {
    let files = queue.files(&id)?;
    let dir = suite_dir().unwrap_or_default();
    if !targets(&dir, &files).iter().any(|t| t.id == target) {
        return Err(ApiError::new("That app cannot open this file"));
    }
    suite::send(&dir, APP_ID, &target, &files).map_err(|err| ApiError::new(format!("Could not open the app: {err}")))
}

/// Text about an error for the user to pass on, without private data. `id` is the
/// failed download it belongs to.
#[tauri::command]
pub async fn error_report(
    state: State<'_, AppState>,
    queue: State<'_, Arc<Queue>>,
    error: String,
    id: Option<String>,
) -> ApiResult<String> {
    let deps = dependencies(&state, false).await;
    let mut context: Vec<(&str, String)> = ["yt-dlp", "ffmpeg", "deno"]
        .into_iter()
        .map(|name| (name, deps[name]["version"].as_str().unwrap_or("not found").to_string()))
        .collect();
    let mut log = String::new();
    let mut error = error;
    if let Some(id) = id {
        let (opts, cause, lines) = queue.about(&id)?;
        context.push(("Mode", opts.mode.as_str().to_string()));
        context.push(("Settings", options::describe(&opts)));
        context.push(("Cookies", if opts.uses_cookies() { "yes" } else { "no" }.to_string()));
        context.push(("Link", opts.url));
        error = cause.unwrap_or(error);
        log = lines;
    }
    let error: String = error.chars().take(4000).collect();
    let report = Report {
        app: "Download Smithy",
        version: env!("CARGO_PKG_VERSION"),
        context,
        error: &error,
        log: Some(&log),
        files: Vec::new(),
    };
    Ok(report.text())
}

// ---- history ---------------------------------------------------------------

/// Run something that may wait for the disk or another program.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|err| ApiError::new(format!("Internal error: {err}")))
}

#[tauri::command]
pub async fn get_history(history: State<'_, Arc<History>>, query: String, offset: usize) -> ApiResult<Value> {
    let history = history.inner().clone();
    blocking(move || history.list(&query, offset, 100)).await
}

#[derive(serde::Deserialize)]
pub struct Link {
    url: String,
    #[serde(default)]
    playlist: bool,
    /// `video_key` from `fetch_metadata`, once the link was fetched.
    video_key: Option<String>,
}

/// The newest earlier download of each link, or null.
#[tauri::command]
pub async fn find_in_history(history: State<'_, Arc<History>>, links: Vec<Link>) -> ApiResult<Value> {
    let history = history.inner().clone();
    blocking(move || {
        let find = |l: Link| {
            let url = options::normalize_url(&l.url);
            let mut keys = vec![links::link_key(&url, l.playlist)];
            keys.extend(l.video_key);
            history.find(&keys)
        };
        json!(links.into_iter().map(find).collect::<Vec<_>>())
    })
    .await
}

#[tauri::command]
pub async fn open_history(history: State<'_, Arc<History>>, id: String) -> ApiResult<Value> {
    let record = history.get(&id)?;
    let bins = binaries::get(false).await;
    blocking(move || {
        let file = record.existing_file().ok_or_else(|| ApiError::new("The file was moved or deleted"))?;
        desktop::open(&file, &bins)
    })
    .await??;
    Ok(json!({ "opened": true }))
}

#[tauri::command]
pub async fn reveal_history(history: State<'_, Arc<History>>, id: String) -> ApiResult<Value> {
    let record = history.get(&id)?;
    let bins = binaries::get(false).await;
    blocking(move || {
        let path = record.existing_file().unwrap_or_else(|| record.output_dir.clone().into());
        desktop::reveal(&path, &bins)
    })
    .await??;
    Ok(json!({ "revealed": true }))
}

/// Queue a download from the history again, with the settings it had.
#[tauri::command]
pub async fn redownload_history(
    state: State<'_, AppState>,
    history: State<'_, Arc<History>>,
    queue: State<'_, Arc<Queue>>,
    id: String,
) -> ApiResult<Value> {
    require_ytdlp(&state).await?;
    let record = history.get(&id)?;
    let bins = binaries::get(false).await;
    queue.add(record.opts, Some(record.title), None, &bins)
}

/// Remove one entry, or all without an `id`. The files stay.
#[tauri::command]
pub async fn remove_history(history: State<'_, Arc<History>>, id: Option<String>) -> ApiResult<Value> {
    Ok(json!({ "removed": history.remove(id.as_deref())? }))
}

#[tauri::command]
pub async fn undo_history(history: State<'_, Arc<History>>) -> ApiResult<Value> {
    Ok(json!({ "restored": history.undo()? }))
}

// ---- subscriptions ---------------------------------------------------------

type Subs<'a> = State<'a, Arc<Subscriptions>>;

#[tauri::command]
pub async fn get_subscriptions(subs: Subs<'_>) -> ApiResult<Value> {
    Ok(subs.snapshot())
}

#[tauri::command]
pub async fn add_subscription(state: State<'_, AppState>, subs: Subs<'_>, req: AddRequest) -> ApiResult<Value> {
    require_ytdlp(&state).await?;
    let bins = binaries::get(false).await;
    subs.add(req, &bins).await
}

#[tauri::command]
pub async fn cancel_add_subscription(subs: Subs<'_>) -> ApiResult<Value> {
    Ok(json!({ "cancelled": subs.cancel_add() }))
}

#[tauri::command]
pub async fn update_subscription(subs: Subs<'_>, id: String, req: UpdateRequest) -> ApiResult<Value> {
    subs.update(&id, req)
}

#[tauri::command]
pub async fn remove_subscription(subs: Subs<'_>, id: String) -> ApiResult<Value> {
    subs.remove(&id)?;
    Ok(json!({ "removed": id }))
}

#[tauri::command]
pub async fn check_subscriptions(
    state: State<'_, AppState>,
    subs: Subs<'_>,
    ids: Option<Vec<String>>,
) -> ApiResult<Value> {
    require_ytdlp(&state).await?;
    subs.check(ids, binaries::get(false).await)?;
    Ok(json!({ "started": true }))
}

#[tauri::command]
pub async fn cancel_subscription_check(subs: Subs<'_>) -> ApiResult<Value> {
    Ok(json!({ "cancelled": subs.cancel_check() }))
}

#[tauri::command]
pub async fn download_new_videos(
    state: State<'_, AppState>,
    subs: Subs<'_>,
    id: String,
    keys: Vec<String>,
) -> ApiResult<Value> {
    require_ytdlp(&state).await?;
    let (queued, error) = subs.enqueue(&id, &keys, &binaries::get(false).await)?;
    Ok(json!({ "queued": queued, "error": error.map(|e| e.message) }))
}

#[tauri::command]
pub async fn skip_new_videos(subs: Subs<'_>, id: String, keys: Vec<String>) -> ApiResult<Value> {
    subs.skip(&id, &keys)
}

/// Undo the last removed subscription or skipped videos.
#[tauri::command]
pub async fn undo_subscriptions(subs: Subs<'_>) -> ApiResult<Value> {
    subs.undo()
}

/// The newest release, if it is newer than this app.
#[tauri::command]
pub async fn newer_version(app: tauri::AppHandle) -> Option<String> {
    let current = app.package_info().version.to_string();
    tauri::async_runtime::spawn_blocking(move || crate::update::check("download-smithy", &current)).await.ok().flatten()
}

#[tauri::command]
pub fn open_download_page() {
    crate::update::open_page("download-smithy", suite_dir());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_go_to_the_apps_meant_for_their_kind() {
        let tmp = tempfile::tempdir().unwrap();
        for id in ["cut-forge", "handbrake-gui", "audio-editor", "clip-forge"] {
            suite::register(tmp.path(), id, id, "1.0.0", &["mp4", "mp3"]).unwrap();
        }
        let ids = |files: &[&str]| {
            let files: Vec<PathBuf> = files.iter().map(PathBuf::from).collect();
            let mut ids: Vec<String> = targets(tmp.path(), &files).into_iter().map(|t| t.id).collect();
            ids.sort();
            ids
        };
        assert_eq!(ids(&["/v/a.mp4", "/v/b.MP4"]), ["audio-editor", "cut-forge", "handbrake-gui"]);
        assert_eq!(ids(&["/v/a.mp3"]), ["audio-editor"]);
        for none in [&["/v/a.mp4", "/v/a.mp3"][..], &["/v/a.webm"], &["/v/a.vtt"], &[]] {
            assert!(ids(none).is_empty(), "{none:?}");
        }
    }
}
