//! `yt-dlp -J` metadata: title, thumbnail, duration, formats, playlists.

use std::process::Stdio;
use std::time::Duration;

use serde_json::{json, Map, Value};

use crate::binaries::{self, Binaries};
use crate::error::{ApiError, ApiResult};
use crate::links;
use crate::options::{self, DownloadOptions};
use crate::sites;

/// Python-style truthiness for JSON values.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `a or b` (or null).
fn or(obj: &Value, a: &str, b: &str) -> Value {
    [a, b]
        .iter()
        .map(|k| obj.get(*k))
        .find(|v| truthy(*v))
        .flatten()
        .cloned()
        .unwrap_or(Value::Null)
}

fn get(obj: &Value, key: &str) -> Value {
    obj.get(key).cloned().unwrap_or(Value::Null)
}

fn codec(v: Option<&Value>) -> Option<String> {
    if !truthy(v) {
        return None;
    }
    let s = match v? {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    };
    if s == "none" {
        return None;
    }
    Some(s.split('.').next().unwrap_or("").to_string())
}

fn formats(info: &Value) -> Vec<Value> {
    let mut out = Vec::new();
    let list = info.get("formats").and_then(Value::as_array).cloned().unwrap_or_default();
    for f in list.iter().rev() {
        // yt-dlp lists worst → best
        let id = f.get("format_id");
        let note = f.get("format_note").and_then(Value::as_str).unwrap_or("").to_lowercase();
        if !truthy(id) || f.get("ext").and_then(Value::as_str) == Some("mhtml") || note.contains("storyboard") {
            continue;
        }
        let vcodec = codec(f.get("vcodec"));
        let acodec = codec(f.get("acodec"));
        let kind = match (&vcodec, &acodec) {
            (Some(_), Some(_)) => "av",
            (Some(_), None) => "video",
            (None, Some(_)) => "audio",
            (None, None) if truthy(f.get("height")) => "av",
            _ => "unknown",
        };
        out.push(json!({
            "id": get(f, "format_id"),
            "ext": get(f, "ext"),
            "kind": kind,
            "height": get(f, "height"),
            "width": get(f, "width"),
            "fps": get(f, "fps"),
            "vcodec": vcodec,
            "acodec": acodec,
            "abr": get(f, "abr"),
            "tbr": get(f, "tbr"),
            "filesize": or(f, "filesize", "filesize_approx"),
            "note": get(f, "format_note"),
        }));
    }
    // Formats with video first (best first), then audio-only. Stable sort.
    out.sort_by_key(|f| f["kind"] == "audio");
    out
}

fn best_thumbnail(info: &Value) -> Value {
    if truthy(info.get("thumbnail")) {
        return get(info, "thumbnail");
    }
    let thumbs: Vec<&Value> = info
        .get("thumbnails")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter(|t| truthy(t.get("url"))).collect())
        .unwrap_or_default();
    if let Some(t) = thumbs.last() {
        return get(t, "url");
    }
    for entry in info.get("entries").and_then(Value::as_array).into_iter().flatten() {
        if let Value::Object(map) = entry {
            let mut shallow: Map<String, Value> = map.clone();
            shallow.remove("entries");
            let thumb = best_thumbnail(&Value::Object(shallow));
            if !thumb.is_null() {
                return thumb;
            }
        }
    }
    Value::Null
}

fn title(info: &Value, fallback: &str) -> Value {
    let t = or(info, "title", "id");
    if t.is_null() { json!(fallback) } else { t }
}

/// Named chapters with both times known, for the clip picker.
fn chapters(info: &Value) -> Vec<Value> {
    let list = info.get("chapters").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .filter_map(|c| {
            let time = |key| c.get(key).and_then(Value::as_f64);
            let (start, end) = (time("start_time")?, time("end_time")?);
            (end > start).then(|| json!({ "title": or(c, "title", "title"), "start": start, "end": end }))
        })
        .collect()
}

/// Playlist entries for the picker, numbered as `--playlist-items` counts them.
/// `requested_entries` holds those numbers when only part was fetched.
fn entries(info: &Value) -> Vec<Value> {
    let list = info.get("entries").and_then(Value::as_array);
    let numbers = info.get("requested_entries").and_then(Value::as_array);
    list.into_iter()
        .flatten()
        .enumerate()
        .filter(|(_, e)| truthy(Some(e)))
        .map(|(i, e)| {
            let number = numbers.and_then(|n| n.get(i)).and_then(Value::as_u64).unwrap_or(i as u64 + 1);
            json!({ "index": number, "title": title(e, "Untitled"), "duration": get(e, "duration") })
        })
        .collect()
}

pub async fn fetch(o: &DownloadOptions, bins: &Binaries) -> ApiResult<Value> {
    let url = options::validate_url(&o.url)?;
    let playlist = o.is_playlist();
    let mut args: Vec<String> = vec!["-J".into(), "--no-colors".into()];
    args.extend(bins.tool_args());
    if playlist {
        args.extend(["--yes-playlist".into(), "--flat-playlist".into()]);
        if !o.playlist_items.is_empty() {
            args.extend(["--playlist-items".into(), o.playlist_items.clone()]);
        }
    } else {
        args.push("--no-playlist".into());
    }
    args.extend(options::auth_args(o, true)?);
    if o.advanced() {
        args.extend(options::parse_extra_flags(&o.adv.extra_flags)?);
    }
    args.extend(["--".into(), url.clone()]);

    let mut cmd = binaries::command(bins.ytdlp_program(), bins);
    cmd.args(&args).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let out = match tokio::time::timeout(Duration::from_secs(90), cmd.output()).await {
        Err(_) => return Err(ApiError::new("Timed out fetching metadata")),
        Ok(Err(err)) => return Err(ApiError::new(format!("Could not run yt-dlp: {err}"))),
        Ok(Ok(out)) => out,
    };

    let stderr = o.secrets().hide(&String::from_utf8_lossy(&out.stderr));
    let warnings = warnings(&stderr);
    if !out.status.success() {
        let message = last_error(&stderr);
        if sites::safari_is_closed(message) {
            return Err(ApiError::new(
                "macOS does not let this app read Safari's cookies. Under Browser cookies, choose None or another browser.",
            ));
        }
        // Logged in, YouTube only offers clients that need a JS runtime; without
        // one yt-dlp sees no formats at all and reports this misleading error.
        if bins.js_runtime.is_none() && o.uses_cookies() && message.contains("Requested format is not available") {
            return Err(ApiError::new(format!(
                "{message}. With browser cookies, YouTube needs a JavaScript runtime: install deno and restart the app."
            ))
            .with_warnings(warnings));
        }
        let error = if sites::may_be_outdated(message) {
            ApiError::with_code(message, "outdated")
        } else {
            ApiError::new(message)
        };
        return Err(error.with_warnings(warnings));
    }

    let info: Value =
        serde_json::from_slice(&out.stdout).map_err(|_| ApiError::new("yt-dlp returned unreadable metadata"))?;

    if info.get("_type").and_then(Value::as_str) == Some("playlist") {
        if !playlist {
            return Err(ApiError::with_code(
                "This URL is a playlist. Switch to Advanced → Playlist to download it.",
                "playlist",
            ));
        }
        let entries: Vec<&Value> = info
            .get("entries")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter(|e| truthy(Some(e))).collect())
            .unwrap_or_default();
        let duration: f64 = entries.iter().filter_map(|e| e.get("duration").and_then(Value::as_f64)).sum();
        let count = if entries.is_empty() { get(&info, "playlist_count") } else { json!(entries.len()) };
        let webpage = or(&info, "webpage_url", "webpage_url");
        return Ok(json!({
            "is_playlist": true,
            "id": get(&info, "id"),
            "title": title(&info, "Untitled playlist"),
            "uploader": or(&info, "uploader", "channel"),
            "entry_count": count,
            "thumbnail": best_thumbnail(&info),
            "extractor": or(&info, "extractor_key", "extractor"),
            "webpage_url": if webpage.is_null() { json!(url) } else { webpage },
            "duration": if duration != 0.0 { json!(duration) } else { Value::Null },
            "entries": self::entries(&info),
            "formats": [],
            "warnings": warnings,
        }));
    }

    let max_height = info
        .get("formats")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| f.get("height").filter(|h| truthy(Some(h))))
        .max_by(|a, b| {
            let (a, b) = (a.as_f64().unwrap_or(0.0), b.as_f64().unwrap_or(0.0));
            a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal)
        })
        .cloned()
        .unwrap_or(Value::Null);
    let webpage = or(&info, "webpage_url", "webpage_url");
    Ok(json!({
        "is_playlist": false,
        "id": get(&info, "id"),
        // Finds the video in the download history whatever its link looks like.
        "video_key": info["extractor_key"].as_str().zip(info["id"].as_str()).and_then(|(e, id)| links::video_key(e, id)),
        "title": title(&info, "Untitled"),
        "uploader": or(&info, "uploader", "channel"),
        "account": sites::account(&info),
        "duration": get(&info, "duration"),
        "thumbnail": get(&info, "thumbnail"),
        "extractor": or(&info, "extractor_key", "extractor"),
        "webpage_url": if webpage.is_null() { json!(url) } else { webpage },
        "max_height": max_height,
        "is_live": truthy(info.get("is_live")),
        "chapters": chapters(&info),
        "formats": formats(&info),
        "warnings": warnings,
    }))
}

/// The error yt-dlp gave up with, else its last line of output.
pub fn last_error(stderr: &str) -> &str {
    let lines = || stderr.trim().lines();
    let last = lines().rfind(|l| l.starts_with("ERROR")).or(lines().next_back()).unwrap_or("yt-dlp failed");
    last.strip_prefix("ERROR: ").unwrap_or(last)
}

/// yt-dlp's `WARNING:` lines from stderr, without the prefix, deduplicated
/// and capped: they often explain missing formats or a failed fetch.
pub fn warnings(stderr: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in stderr.lines() {
        let Some(w) = line.trim().strip_prefix("WARNING:") else { continue };
        let w = w.trim().to_string();
        if !w.is_empty() && !out.contains(&w) {
            out.push(w);
        }
        if out.len() == 5 {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn lists_chapters() {
        let info = json!({ "chapters": [
            { "title": "Intro", "start_time": 0.0, "end_time": 12.5 },
            { "start_time": 12.5, "end_time": 60 },
            { "title": "No end", "start_time": 60 },
        ]});
        assert_eq!(
            super::chapters(&info),
            [json!({ "title": "Intro", "start": 0.0, "end": 12.5 }), json!({ "title": null, "start": 12.5, "end": 60.0 })]
        );
        assert!(super::chapters(&json!({ "chapters": null })).is_empty());
    }

    #[test]
    fn numbers_playlist_entries() {
        let mut info = json!({ "entries": [{ "title": "One", "duration": 5.0 }, null, { "id": "abc" }] });
        assert_eq!(
            super::entries(&info),
            [
                json!({ "index": 1, "title": "One", "duration": 5.0 }),
                json!({ "index": 3, "title": "abc", "duration": null }),
            ]
        );
        info["requested_entries"] = json!([4, 5, 9]);
        assert_eq!(super::entries(&info)[1]["index"], 9);
        assert!(super::entries(&json!({})).is_empty());
    }

    #[test]
    fn collects_warnings() {
        let stderr = "[youtube] x: Downloading webpage\nWARNING: [youtube] No supported JavaScript runtime\nWARNING: [youtube] No supported JavaScript runtime\nERROR: boom\n";
        assert_eq!(super::warnings(stderr), vec!["[youtube] No supported JavaScript runtime"]);
    }
}
