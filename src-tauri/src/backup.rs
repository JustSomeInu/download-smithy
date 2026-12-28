//! Followed accounts in a file, to keep or to take to another computer.
//!
//! The file says what has been seen, so that a restored account offers only
//! videos that are really new. What is private or belongs to one computer is
//! left out: folders, cookies, proxy, speed limit and extra flags. Restored
//! accounts take those from the current settings.

use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::Url;

use super::rules::Rules;
use super::{normalize, Subscription, Video, MAX_LEFT_OUT, MAX_SEEN};
use crate::error::{ApiError, ApiResult};
use crate::options::DownloadOptions;
use crate::sites;

const KIND: &str = "followed-accounts";
const VERSION: u64 = 1;
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_ACCOUNTS: usize = 5000;
/// The only download settings that go into the file.
const KEPT: &[&str] = &[
    "preset",
    "channel_folders",
    "video_codec",
    "mode",
    "container",
    "audio_format",
    "audio_codec",
    "embed_metadata",
    "embed_thumbnail",
    "embed_chapters",
    "embed_subs",
    "sub_langs",
    "sponsorblock_remove",
    "output_template",
    "youtube_player_client",
];

#[derive(Serialize, Deserialize)]
struct Saved {
    url: String,
    title: String,
    #[serde(default)]
    auto: bool,
    #[serde(default)]
    opts: Map<String, Value>,
    /// Required: without it everything would look new.
    seen: Vec<String>,
    #[serde(default)]
    new: Vec<Video>,
    #[serde(default)]
    last_checked: Option<f64>,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    account: Option<String>,
    #[serde(default)]
    rules: Rules,
    #[serde(default)]
    limit_gb: f64,
    #[serde(default)]
    left_out: Vec<Video>,
}

/// The template may name folders, but only below the output folder.
fn stays_inside(template: &str) -> bool {
    let b = template.as_bytes();
    let relative = template.starts_with("%(") || !template.starts_with(['/', '\\', '~', '$', '%']);
    relative
        && b.get(1) != Some(&b':')
        && !template.split(['/', '\\']).any(|part| part == "..")
}

fn without_login(url: &str) -> String {
    match Url::parse(url) {
        Ok(mut u) if !u.username().is_empty() || u.password().is_some() => {
            let _ = u.set_username("");
            let _ = u.set_password(None);
            u.into()
        }
        _ => url.to_string(),
    }
}

fn clean(videos: &[Video]) -> Vec<Video> {
    videos.iter().cloned().map(|v| Video { url: without_login(&v.url), ..v }).collect()
}

/// Videos from a file, checked and cut to `max`.
fn checked(mut videos: Vec<Video>, max: usize) -> ApiResult<Vec<Video>> {
    videos.truncate(max);
    for video in &mut videos {
        video.url = crate::options::validate_url(&video.url)?;
        video.title = video.title.chars().take(500).collect();
    }
    videos.retain(|v| !sites::is_container(v.extractor()));
    Ok(videos)
}

pub fn write(subs: &[Subscription]) -> Vec<u8> {
    let accounts: Vec<Saved> = subs
        .iter()
        .map(|s| {
            let all = json!(s.opts);
            let kept = |key: &&&str| **key != "output_template" || stays_inside(&s.opts.adv.output_template);
            Saved {
                url: without_login(&s.url),
                title: s.title.clone(),
                auto: s.auto,
                opts: KEPT.iter().filter(kept).map(|k| (k.to_string(), all[*k].clone())).collect(),
                seen: s.seen.clone(),
                new: clean(&s.new),
                last_checked: s.last_checked,
                truncated: s.truncated,
                account: s.account.clone(),
                rules: s.rules.clone(),
                limit_gb: s.limit_gb,
                left_out: clean(&s.left_out),
            }
        })
        .collect();
    let file = json!({ "app": "ytdlp-gui", "kind": KIND, "version": VERSION, "accounts": accounts });
    serde_json::to_vec_pretty(&file).unwrap_or_default()
}

/// The accounts in a file, with everything the file leaves out from `current`.
/// All or nothing: a file with a broken entry is refused.
pub fn read(path: &Path, current: &DownloadOptions) -> ApiResult<Vec<Subscription>> {
    let failed = |err: std::io::Error| ApiError::new(format!("Could not read the file: {err}"));
    if std::fs::metadata(path).map_err(failed)?.len() > MAX_FILE {
        return Err(not_a_backup());
    }
    parse(&std::fs::read(path).map_err(failed)?, current)
}

fn not_a_backup() -> ApiError {
    ApiError::new("This file is not a backup of followed accounts")
}

fn parse(bytes: &[u8], current: &DownloadOptions) -> ApiResult<Vec<Subscription>> {
    let mut file: Value = serde_json::from_slice(bytes).map_err(|_| not_a_backup())?;
    if file["app"] != "ytdlp-gui" || file["kind"] != KIND {
        return Err(not_a_backup());
    }
    if file["version"].as_u64().is_none_or(|v| v > VERSION) {
        return Err(ApiError::new("This backup is from a newer version of the app"));
    }
    let damaged = || ApiError::new("This backup is damaged. Nothing was restored.");
    let accounts: Vec<Saved> = serde_json::from_value(file["accounts"].take()).map_err(|_| damaged())?;
    if accounts.len() > MAX_ACCOUNTS {
        return Err(damaged());
    }
    accounts.into_iter().map(|a| restore(a, current).map_err(|_| damaged())).collect()
}

fn restore(saved: Saved, current: &DownloadOptions) -> ApiResult<Subscription> {
    let url = normalize(&saved.url)?;
    let mut opts = json!(current);
    let usual = json!(DownloadOptions::default());
    for key in KEPT {
        opts[*key] = usual[*key].clone(); // not in the file of an older version
    }
    for (key, value) in saved.opts {
        let unsafe_template = key == "output_template" && !value.as_str().is_some_and(stays_inside);
        if KEPT.contains(&key.as_str()) && !unsafe_template {
            opts[key] = value;
        }
    }
    let opts: DownloadOptions = serde_json::from_value(opts).map_err(|err| ApiError::new(err.to_string()))?;
    let mut rules = saved.rules;
    rules.validate()?;
    let mut seen = saved.seen;
    let title = saved.title.trim();
    let mut sub = Subscription {
        id: super::new_id(),
        title: if title.is_empty() { url.clone() } else { title.chars().take(300).collect() },
        url,
        auto: saved.auto,
        opts: DownloadOptions::default(),
        seen: seen.split_off(seen.len().saturating_sub(MAX_SEEN)),
        new: checked(saved.new, MAX_SEEN)?,
        last_checked: saved.last_checked,
        error: None,
        failed: None,
        note: None,
        waiting: 0,
        truncated: saved.truncated,
        account: saved.account,
        rules,
        limit_gb: super::checked_limit(saved.limit_gb),
        left_out: checked(saved.left_out, MAX_LEFT_OUT)?,
    };
    sub.set_opts(opts)?;
    Ok(sub)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn current(dir: &Path) -> DownloadOptions {
        let mut o = DownloadOptions { output_dir: dir.to_string_lossy().into_owned(), ..Default::default() };
        o.adv.proxy = "http://here:1".into();
        o
    }

    #[test]
    fn templates_stay_below_the_output_folder() {
        for ok in ["%(title)s.%(ext)s", "%(uploader)s/%(title)s.%(ext)s", "a..b/c.%(ext)s"] {
            assert!(stays_inside(ok), "{ok}");
        }
        for bad in ["/etc/x", "~/x", "../x", "a/../../x", "a\\..\\x", "C:\\x", "\\\\host\\x", "$HOME/x", "%USERPROFILE%/x", "%(title)s/../../x"] {
            assert!(!stays_inside(bad), "{bad}");
        }
    }

    #[test]
    fn broken_and_foreign_files_are_refused_as_a_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let o = current(tmp.path());
        let file = |version: u64, account: Value| json!({ "app": "ytdlp-gui", "kind": KIND, "version": version, "accounts": [
            { "url": "https://www.youtube.com/@a", "title": "A", "seen": [] }, account ] }).to_string();
        let good = json!({ "url": "https://www.youtube.com/@b", "title": " ", "seen": ["youtube:x"],
            "opts": { "output_template": "../../x", "extra_flags": "--no-mtime", "cookies_file": "/x", "preset": "720p" } });
        let subs = parse(file(1, good.clone()).as_bytes(), &o).unwrap();
        assert_eq!(subs[1].title, "https://www.youtube.com/@b/videos");
        assert_eq!(subs[1].opts.adv.output_template, DownloadOptions::default().adv.output_template);
        assert_eq!((subs[1].opts.adv.extra_flags.as_str(), subs[1].opts.adv.cookies_file.as_str()), ("", ""), "only known fields");
        assert_ne!(subs[0].id, subs[1].id);

        for bad in [
            json!({ "url": "https://www.youtube.com/@b", "title": "no seen" }),
            json!({ "url": "file:///etc/passwd", "title": "", "seen": [] }),
            json!({ "url": "https://a.org/l", "title": "", "seen": [], "opts": { "preset": "nonsense" } }),
            json!({ "url": "https://a.org/l", "title": "", "seen": [], "new": [{ "key": "k", "url": "--exec", "title": "", "duration": null }] }),
        ] {
            assert!(parse(file(1, bad.clone()).as_bytes(), &o).is_err(), "{bad}");
        }
        assert!(parse(file(2, good).as_bytes(), &o).unwrap_err().message.contains("newer"));
        for foreign in ["", "[]", "{}", "{\"app\":\"ytdlp-gui\"}"] {
            assert!(parse(foreign.as_bytes(), &o).unwrap_err().message.contains("not a backup"));
        }
    }

    #[test]
    fn nothing_private_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let mut o = current(tmp.path());
        o.adv.proxy = "http://zoe:hunter2@h:1".into();
        o.adv.cookies_file = "/secret/cookies.txt".into();
        o.adv.cookies_profile = "Profile Zoe".into();
        o.adv.extra_flags = "--password swordfish".into();
        o.adv.output_template = "/secret/%(title)s".into();
        let mut sub = restore(
            serde_json::from_value(json!({ "url": "https://zoe:hunter2@a.org/list", "title": "L", "seen": ["k"] })).unwrap(),
            &o,
        )
        .unwrap();
        sub.error = Some("/secret/path".into());
        let text = String::from_utf8(write(&[sub])).unwrap();
        for private in ["hunter2", "swordfish", "secret", "Zoe", "zoe", "cookies", "proxy", &*tmp.path().to_string_lossy()] {
            assert!(!text.contains(private), "{private}: {text}");
        }
        assert!(text.contains("https://a.org/list"));
    }
}
