//! Download history: every finished download, kept after the queue forgets it.
//!
//! Stored as `history.jsonl`, one JSON object per line, so finishing a
//! download appends a line instead of rewriting the file. Removing entries
//! never touches the downloaded files.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};
use crate::links;
use crate::options::{self, DownloadOptions, Preset};
use crate::sites::Account;

/// Oldest entries beyond this are dropped when the app starts.
const MAX_RECORDS: usize = 20_000;

/// One finished download (a playlist is one download with several files).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub title: String,
    pub finished: f64,
    pub output_dir: String,
    pub files: Vec<String>,
    /// `links::video_key` of each downloaded video.
    #[serde(default)]
    pub videos: Vec<String>,
    /// Failed or was cancelled after saving some of its files.
    #[serde(default)]
    pub partial: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<Account>,
    pub opts: DownloadOptions,
}

impl Record {
    fn matches_key(&self, key: &str) -> bool {
        self.videos.iter().any(|v| v == key) || links::link_key(&self.opts.url, self.opts.is_playlist()) == key
    }

    /// The last file that still exists, else none.
    pub fn existing_file(&self) -> Option<PathBuf> {
        self.files.iter().rev().map(PathBuf::from).find(|p| p.is_file())
    }

    fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "title": self.title,
            "url": self.opts.url,
            "finished": self.finished,
            "summary": options::describe(&self.opts),
            "output_dir": self.output_dir,
            "files": self.files,
            "partial": self.partial,
            "account": self.account,
            "exists": self.existing_file().is_some(),
        })
    }

    /// Every word of the query occurs in the title, link or a file name.
    fn matches_query(&self, words: &[String]) -> bool {
        let text = format!("{}\n{}\n{}", self.title, self.opts.url, self.files.join("\n")).to_lowercase();
        words.iter().all(|w| text.contains(w.as_str()))
    }
}

#[derive(Default)]
struct Inner {
    /// Oldest first, like the file.
    records: Vec<Record>,
    /// What the last remove or clear took out, for undo.
    removed: Vec<Record>,
}

#[derive(Default)]
pub struct History {
    inner: Mutex<Inner>,
    store: Option<PathBuf>,
}

impl History {
    /// Load the history; without a file it starts empty (see `seed`).
    pub fn open(store: Option<PathBuf>) -> Self {
        let mut records: Vec<Record> = Vec::new();
        if let Some(bytes) = store.as_deref().and_then(|p| std::fs::read(p).ok()) {
            // A line cut short by a crash costs that entry only.
            records.extend(String::from_utf8_lossy(&bytes).lines().filter_map(|l| serde_json::from_str(l).ok()));
        }
        let excess = records.len().saturating_sub(MAX_RECORDS);
        records.drain(..excess);
        Self { inner: Mutex::new(Inner { records, removed: Vec::new() }), store }
    }

    /// First run with a history: take over what the queue still remembers.
    pub fn seed(&self, records: Vec<Record>) {
        let Some(path) = &self.store else { return };
        if path.exists() {
            return;
        }
        let mut g = self.lock();
        g.records.splice(0..0, records);
        self.report(self.rewrite(&g.records));
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn report(&self, result: std::io::Result<()>) {
        if let Err(err) = result {
            eprintln!("[ytdlp-gui] could not save the history: {err}");
        }
    }

    fn append(&self, record: &Record) -> std::io::Result<()> {
        let Some(path) = &self.store else { return Ok(()) };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path)?;
        // The leading newline ends a line that a crash may have cut short.
        file.write_all(format!("\n{}\n", serde_json::to_string(record)?).as_bytes())
    }

    /// Replace the whole file (atomically: temp file + rename).
    fn rewrite(&self, records: &[Record]) -> std::io::Result<()> {
        let Some(path) = &self.store else { return Ok(()) };
        let mut text = String::new();
        for record in records {
            text.push_str(&serde_json::to_string(record)?);
            text.push('\n');
        }
        write_atomic(path, text.as_bytes())
    }

    pub fn record(&self, mut record: Record) {
        let mut unique: Vec<String> = Vec::new();
        for file in record.files.drain(..) {
            if !unique.contains(&file) {
                unique.push(file);
            }
        }
        record.files = unique;
        let mut g = self.lock();
        // Downloading the same thing again moves it to the top.
        let before = g.records.len();
        g.records.retain(|r| r.opts.url != record.opts.url || !r.files.iter().all(|f| record.files.contains(f)));
        let replaced = g.records.len() != before;
        g.records.push(record.clone());
        self.report(if replaced { self.rewrite(&g.records) } else { self.append(&record) });
    }

    /// Newest first; `total` counts everything, `matched` what the query found.
    pub fn list(&self, query: &str, offset: usize, limit: usize) -> Value {
        let words: Vec<String> = query.to_lowercase().split_whitespace().map(str::to_string).collect();
        let (total, matched, page) = {
            let g = self.lock();
            let found: Vec<&Record> = g.records.iter().rev().filter(|r| r.matches_query(&words)).collect();
            let page: Vec<Record> = found.iter().skip(offset).take(limit).map(|r| (*r).clone()).collect();
            (g.records.len(), found.len(), page)
        };
        // Looks at the disk, so not under the lock.
        let entries: Vec<Value> = page.iter().map(Record::to_json).collect();
        json!({ "entries": entries, "matched": matched, "total": total })
    }

    pub fn get(&self, id: &str) -> ApiResult<Record> {
        let g = self.lock();
        g.records.iter().find(|r| r.id == id).cloned().ok_or_else(|| ApiError::new("Unknown history entry"))
    }

    /// The newest download of a video or link, by any of its keys.
    pub fn find(&self, keys: &[String]) -> Option<Value> {
        let record = self.lock().records.iter().rev().find(|r| keys.iter().any(|k| r.matches_key(k))).cloned();
        record.map(|r| r.to_json())
    }

    /// Which of these videos (each a list of keys) were downloaded in full, in
    /// the same kind (audio or video) as `preset`.
    pub fn downloaded(&self, videos: &[Vec<String>], preset: Preset) -> Vec<bool> {
        let g = self.lock();
        let audio = preset == Preset::Audio;
        let keys: std::collections::HashSet<String> = g
            .records
            .iter()
            .filter(|r| (r.opts.preset == Preset::Audio) == audio && matches!(r.opts.clip(), Ok(None)))
            .flat_map(|r| r.videos.iter().cloned().chain([links::link_key(&r.opts.url, r.opts.is_playlist())]))
            .collect();
        videos.iter().map(|v| v.iter().any(|k| keys.contains(k))).collect()
    }

    /// Remove one entry, or all of them without an `id`. Returns how many.
    pub fn remove(&self, id: Option<&str>) -> ApiResult<usize> {
        let mut g = self.lock();
        let (removed, kept): (Vec<Record>, Vec<Record>) =
            g.records.iter().cloned().partition(|r| id.is_none_or(|id| r.id == id));
        if removed.is_empty() {
            return Ok(0);
        }
        self.rewrite(&kept).map_err(|e| ApiError::new(format!("Could not save the history: {e}")))?;
        let count = removed.len();
        g.records = kept;
        g.removed = removed;
        Ok(count)
    }

    /// Bring back what the last `remove` took out.
    pub fn undo(&self) -> ApiResult<usize> {
        let mut g = self.lock();
        let mut records = g.records.clone();
        records.extend(g.removed.iter().cloned());
        records.sort_by(|a, b| a.finished.total_cmp(&b.finished));
        self.rewrite(&records).map_err(|e| ApiError::new(format!("Could not save the history: {e}")))?;
        g.records = records;
        Ok(std::mem::take(&mut g.removed).len())
    }
}

/// Write a file through a temporary one next to it, so a crash never leaves it
/// half-written.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ytdlp-gui-history-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir.join("history.jsonl")
    }

    fn record(id: &str, url: &str, finished: f64) -> Record {
        Record {
            id: id.into(),
            title: format!("Title {id}"),
            finished,
            output_dir: "/x".into(),
            files: vec![format!("/x/{id}.mp4")],
            videos: vec![format!("youtube:{id}")],
            partial: false,
            account: None,
            opts: DownloadOptions { url: url.into(), ..Default::default() },
        }
    }

    fn ids(h: &History, query: &str) -> Vec<String> {
        let list = h.list(query, 0, 100);
        list["entries"].as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap().to_string()).collect()
    }

    #[test]
    fn survives_restart_removal_and_undo() {
        let path = store("restart");
        let h = History::open(Some(path.clone()));
        h.record(record("a", "https://e.com/a", 1.0));
        h.record(record("b", "https://e.com/b", 2.0));
        h.record(record("c", "https://e.com/c", 3.0));
        assert_eq!(ids(&History::open(Some(path.clone())), ""), ["c", "b", "a"]);

        assert_eq!(h.remove(Some("b")).unwrap(), 1);
        assert_eq!(ids(&History::open(Some(path.clone())), ""), ["c", "a"]);
        assert_eq!(h.undo().unwrap(), 1);
        assert_eq!(ids(&History::open(Some(path.clone())), ""), ["c", "b", "a"]);
        assert_eq!(h.undo().unwrap(), 0, "undo works once");

        assert_eq!(h.remove(None).unwrap(), 3);
        assert!(ids(&History::open(Some(path.clone())), "").is_empty());
        assert_eq!(h.undo().unwrap(), 3);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_cut_off_line_loses_only_itself() {
        let path = store("cut");
        let h = History::open(Some(path.clone()));
        h.record(record("a", "https://e.com/a", 1.0));
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str("{\"id\":\"half");
        std::fs::write(&path, text).unwrap();
        let h = History::open(Some(path.clone()));
        h.record(record("b", "https://e.com/b", 2.0));
        assert_eq!(ids(&History::open(Some(path.clone())), ""), ["b", "a"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn seeds_only_a_new_history() {
        let path = store("seed");
        let h = History::open(Some(path.clone()));
        h.seed(vec![record("a", "https://e.com/a", 1.0)]);
        h.seed(vec![record("b", "https://e.com/b", 1.0)]);
        assert_eq!(ids(&h, ""), ["a"]);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn searches_and_pages() {
        let h = History::open(None);
        for i in 0..5 {
            h.record(record(&format!("v{i}"), &format!("https://e.com/{i}"), i as f64));
        }
        assert_eq!(ids(&h, "TITLE v3"), ["v3"]);
        assert_eq!(ids(&h, "e.com/2"), ["v2"]);
        assert!(ids(&h, "title nothing").is_empty());
        let page = h.list("", 3, 2);
        assert_eq!((page["total"].as_u64(), page["entries"].as_array().unwrap().len()), (Some(5), 2));
        assert_eq!(page["entries"][0]["id"], "v1");
    }

    #[test]
    fn finds_earlier_downloads() {
        let h = History::open(None);
        let id = "dQw4w9WgXcQ";
        h.record(record(id, &format!("https://youtu.be/{id}"), 1.0));
        let key = links::link_key(&format!("https://www.youtube.com/watch?v={id}"), false);
        assert_eq!(h.find(std::slice::from_ref(&key)).unwrap()["id"], id);
        assert!(h.find(&["youtube:other".into()]).is_none());
        let videos = [vec![key]];
        assert_eq!(h.downloaded(&videos, Preset::Best), [true]);
        assert_eq!(h.downloaded(&videos, Preset::Audio), [false], "the audio alone is another download");

        // A clip is worth a warning, but does not stand for the whole video.
        let h = History::open(None);
        let mut clip = record(id, &format!("https://youtu.be/{id}"), 1.0);
        clip.opts.clip_end = "10".into();
        h.record(clip);
        assert!(h.find(&videos[0]).is_some());
        assert_eq!(h.downloaded(&videos, Preset::Best), [false]);
    }

    #[test]
    fn the_same_download_again_replaces_the_old_entry() {
        let h = History::open(None);
        let mut partial = record("a", "https://e.com/list", 1.0);
        partial.partial = true;
        h.record(partial);
        let mut full = record("b", "https://e.com/list", 2.0);
        full.files = vec!["/x/a.mp4".into(), "/x/b.mp4".into(), "/x/a.mp4".into()];
        h.record(full);
        assert_eq!(ids(&h, ""), ["b"]);
        assert_eq!(h.get("b").unwrap().files.len(), 2);
        // Another format of the same video is a separate file, so both stay.
        h.record(record("c", "https://e.com/list", 3.0));
        assert_eq!(ids(&h, ""), ["c", "b"]);
    }
}
