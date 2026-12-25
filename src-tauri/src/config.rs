//! `config.json` persistence: same field names and validation as before.

use std::fs;
use std::sync::Mutex;

use serde::Deserialize;
use serde_json::{json, Value};

use crate::error::{ApiError, ApiResult};
use crate::finish::WhenFinished;
use crate::options::{AdvancedSettings, CookieBrowser, DownloadOptions, Language, Mode, Preset, VideoCodec, View};
use crate::paths;
use crate::schedule::NightSettings;

/// What to do once the queue is done, see `finish.rs`.
pub const WHEN_FINISHED: &str = "when_finished";

/// The settings of the Download tab as options without a link.
pub fn current_options(cfg: &Value) -> DownloadOptions {
    let mut all = cfg["advanced"].clone();
    for key in ["output_dir", "channel_folders", "preset", "mode", "cookies_browser", "video_codec"] {
        all[key] = cfg[key].clone();
    }
    serde_json::from_value(all).unwrap_or_default()
}

/// Serializes read-modify-write cycles on config.json.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

fn default_config() -> Value {
    json!({
        "output_dir": paths::home_dir().join("Downloads").to_string_lossy(),
        "channel_folders": false,
        "mode": "simple",
        "view": "download",
        "language": "auto",
        "preset": "best",
        "video_codec": "auto",
        "cookies_browser": "none",
        "check_subscriptions_on_start": false,
        "offer_copied_links": false,
        "update_notice": true,
        "night_downloads": NightSettings::default(),
        "when_finished": WhenFinished::default(),
        "advanced": AdvancedSettings::default(),
    })
}

fn is_valid<T: for<'de> Deserialize<'de>>(v: &Value) -> bool {
    serde_json::from_value::<T>(v.clone()).is_ok()
}

/// Defaults overlaid with every stored field that is still valid, so one bad
/// value never resets the rest.
pub fn load_config() -> Value {
    let mut cfg = default_config();
    let stored = fs::read_to_string(paths::config_path())
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
    let Some(Value::Object(stored)) = stored else { return cfg };

    if let Some(v) = stored.get("output_dir").filter(|v| v.is_string()) {
        cfg["output_dir"] = v.clone();
    }
    for (key, valid) in [
        ("mode", is_valid::<Mode> as fn(&Value) -> bool),
        ("view", is_valid::<View>),
        ("language", is_valid::<Language>),
        ("preset", is_valid::<Preset>),
        ("video_codec", is_valid::<VideoCodec>),
        ("cookies_browser", is_valid::<CookieBrowser>),
        ("channel_folders", is_valid::<bool>),
        ("check_subscriptions_on_start", is_valid::<bool>),
        ("offer_copied_links", is_valid::<bool>),
        ("update_notice", is_valid::<bool>),
        (WHEN_FINISHED, is_valid::<WhenFinished>),
    ] {
        if let Some(v) = stored.get(key).filter(|v| valid(v)) {
            cfg[key] = v.clone();
        }
    }

    if let Some(mut night) = stored.get("night_downloads").and_then(|v| NightSettings::deserialize(v).ok()) {
        if night.validate().is_ok() {
            cfg["night_downloads"] = json!(night);
        }
    }

    let mut adv = stored.get("advanced").and_then(Value::as_object).cloned().unwrap_or_default();
    if let Some(container) = stored.get("container") {
        // Migrate the pre-queue top-level "container".
        adv.entry("container").or_insert_with(|| container.clone());
    }
    let defaults = json!(AdvancedSettings::default());
    for (key, value) in adv {
        if defaults.get(&key).is_none() {
            continue;
        }
        let mut candidate = defaults.clone();
        candidate[&key] = value;
        if let Ok(mut settings) = serde_json::from_value::<AdvancedSettings>(candidate) {
            if settings.validate().is_ok() {
                cfg["advanced"][&key] = json!(settings)[&key].clone();
            }
        }
    }
    cfg
}

/// The night downloads setting in a config from `load_config`.
pub fn night(cfg: &Value) -> NightSettings {
    NightSettings::deserialize(&cfg["night_downloads"]).unwrap_or_default()
}

/// Atomic write so a crash never leaves a half-written config.json.
fn save_config(cfg: &Value) -> std::io::Result<()> {
    let path = paths::config_path();
    let dir = path.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| ".".into());
    fs::create_dir_all(&dir)?;
    let tmp = dir.join(format!(".config.{}.json", uuid::Uuid::new_v4().simple()));
    let mut text = serde_json::to_string_pretty(cfg).map_err(std::io::Error::other)?;
    text.push('\n');
    fs::write(&tmp, text)?;
    fs::rename(&tmp, &path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ConfigUpdate {
    pub output_dir: Option<String>,
    pub channel_folders: Option<bool>,
    pub mode: Option<Mode>,
    /// "auto" follows the system.
    pub language: Option<Language>,
    /// The tab shown last.
    pub view: Option<View>,
    pub preset: Option<Preset>,
    pub video_codec: Option<VideoCodec>,
    pub cookies_browser: Option<CookieBrowser>,
    pub check_subscriptions_on_start: Option<bool>,
    pub offer_copied_links: Option<bool>,
    pub update_notice: Option<bool>,
    pub night_downloads: Option<NightSettings>,
    pub when_finished: Option<WhenFinished>,
    pub advanced: Option<AdvancedSettings>,
}

pub fn put_config(update: ConfigUpdate) -> ApiResult<Value> {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = load_config();
    merge(&mut cfg, update)?;
    save_config(&cfg).map_err(|e| ApiError::new(format!("Could not save settings: {e}")))?;
    Ok(cfg)
}

/// Takes over what the page sent; everything else stays.
fn merge(cfg: &mut Value, update: ConfigUpdate) -> ApiResult<()> {
    if let Some(dir) = update.output_dir {
        cfg["output_dir"] = json!(dir.trim());
    }
    if let Some(on) = update.channel_folders {
        cfg["channel_folders"] = json!(on);
    }
    if let Some(mode) = update.mode {
        cfg["mode"] = json!(mode);
    }
    if let Some(language) = update.language {
        cfg["language"] = json!(language);
    }
    if let Some(view) = update.view {
        cfg["view"] = json!(view);
    }
    if let Some(preset) = update.preset {
        cfg["preset"] = json!(preset);
    }
    if let Some(codec) = update.video_codec {
        cfg["video_codec"] = json!(codec);
    }
    if let Some(browser) = update.cookies_browser {
        cfg["cookies_browser"] = json!(browser);
    }
    if let Some(on) = update.check_subscriptions_on_start {
        cfg["check_subscriptions_on_start"] = json!(on);
    }
    if let Some(on) = update.offer_copied_links {
        cfg["offer_copied_links"] = json!(on);
    }
    if let Some(on) = update.update_notice {
        cfg["update_notice"] = json!(on);
    }
    if let Some(when) = update.when_finished {
        cfg[WHEN_FINISHED] = json!(when);
    }
    if let Some(mut night) = update.night_downloads {
        night.validate()?;
        cfg["night_downloads"] = json!(night);
    }
    if let Some(mut adv) = update.advanced {
        adv.validate()?;
        cfg["advanced"] = json!(adv);
    }
    Ok(())
}

/// Persist the settings used for a download as the new defaults.
pub fn remember(opts: &DownloadOptions) {
    let _guard = CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cfg = load_config();
    cfg["output_dir"] = json!(opts.output_dir);
    cfg["mode"] = json!(opts.mode);
    cfg["preset"] = json!(opts.preset);
    cfg["video_codec"] = json!(opts.video_codec);
    cfg["cookies_browser"] = json!(opts.cookies_browser);
    if opts.advanced() {
        cfg["advanced"] = json!(opts.adv);
    }
    if let Err(err) = save_config(&cfg) {
        eprintln!("[ytdlp-gui] could not save config: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_of_the_page_are_kept() {
        for key in ["channel_folders", "check_subscriptions_on_start", "offer_copied_links", "update_notice"] {
            let mut cfg = default_config();
            let changed = !cfg[key].as_bool().unwrap();
            merge(&mut cfg, serde_json::from_value(json!({ key: changed })).unwrap()).unwrap();
            assert_eq!(cfg[key], json!(changed), "{key}");
        }
    }

    #[test]
    fn current_options_are_those_of_the_download_tab() {
        let cfg = json!({ "output_dir": "/v", "channel_folders": true, "preset": "720p", "mode": "advanced", "cookies_browser": "firefox",
            "video_codec": "av1", "advanced": { "container": "mkv", "proxy": "http://h:1" }, "history": 5 });
        let o = current_options(&cfg);
        assert_eq!((o.output_dir.as_str(), o.preset, o.advanced()), ("/v", Preset::P720, true));
        assert!(o.channel_folders);
        assert_eq!((o.cookies_browser, o.adv.proxy.as_str()), (CookieBrowser::Firefox, "http://h:1"));
    }
}
