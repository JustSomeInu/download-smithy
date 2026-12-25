//! Filesystem locations: bundled sidecars and the writable per-user directory.

use std::env;
use std::path::{Path, PathBuf};

pub const APP_ID: &str = "ytdlp-gui";

pub fn home_dir() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// `name` with the platform's executable suffix.
pub fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

/// Where Tauri puts `bundle.externalBin` sidecars: next to the app executable
/// (`Contents/MacOS` on macOS, the install dir on Windows, `usr/bin` in an
/// AppImage, `target/<profile>` during development).
/// `YTDLP_GUI_BIN_DIR` overrides it for testing.
pub fn bundled_bin_dir() -> PathBuf {
    if let Some(dir) = env::var_os("YTDLP_GUI_BIN_DIR") {
        return PathBuf::from(dir);
    }
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Writable per-user directory for config.json and the updatable yt-dlp copy:
/// `~/Library/Application Support/ytdlp-gui`, `%APPDATA%\ytdlp-gui` or
/// `~/.config/ytdlp-gui`. `YTDLP_GUI_HOME` overrides it (handy for testing).
pub fn user_config_dir() -> PathBuf {
    if let Some(dir) = env::var_os("YTDLP_GUI_HOME") {
        return PathBuf::from(dir);
    }
    dirs::config_dir()
        .unwrap_or_else(|| home_dir().join(".config"))
        .join(APP_ID)
}

pub fn user_bin_dir() -> PathBuf {
    user_config_dir().join("bin")
}

/// `config.json` location; `YTDLP_GUI_CONFIG` overrides it.
pub fn config_path() -> PathBuf {
    if let Some(path) = env::var_os("YTDLP_GUI_CONFIG") {
        return PathBuf::from(path);
    }
    user_config_dir().join("config.json")
}

/// Where `browser` keeps its data when yt-dlp would not find it on its own.
/// yt-dlp only reads the standard location (e.g. `~/.config/BraveSoftware/
/// Brave-Browser`), which misses Flatpak and Snap installs and other channels
/// such as Brave Origin, Beta or Nightly. Every known location is checked and
/// the one whose cookies were written most recently wins. `None` means the
/// standard location is the right one (or nothing was found), so no explicit
/// path needs to be passed.
pub fn browser_data_dir_override(browser: &str) -> Option<PathBuf> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let home = home_dir();
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| home.join(".config"));
    find_browser_data_dir(browser, &home, &config)
}

/// The vendor folder and the standard data folder in it, as yt-dlp sees them.
fn chromium_layout(browser: &str) -> Option<(&'static str, &'static str)> {
    Some(match browser {
        "brave" => ("BraveSoftware", "Brave-Browser"),
        "chrome" => ("", "google-chrome"),
        "edge" => ("", "microsoft-edge"),
        _ => return None,
    })
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect())
        .unwrap_or_default()
}

/// Newest modification time of any profile's cookie database in `data_dir`.
fn newest_cookies(data_dir: &Path) -> Option<std::time::SystemTime> {
    subdirs(data_dir)
        .into_iter()
        .flat_map(|profile| [profile.join("Cookies"), profile.join("Network").join("Cookies")])
        .filter_map(|f| f.metadata().ok()?.modified().ok())
        .max()
}

fn find_browser_data_dir(browser: &str, home: &Path, config: &Path) -> Option<PathBuf> {
    let (vendor, default_name) = chromium_layout(browser)?;
    let standard = config.join(vendor).join(default_name);

    // Config roots: the regular one, every Flatpak app's, every Snap's.
    let mut roots = vec![config.to_path_buf()];
    roots.extend(subdirs(&home.join(".var/app")).into_iter().map(|app| app.join("config")));
    roots.extend(subdirs(&home.join("snap")).into_iter().map(|snap| snap.join("current/.config")));

    let mut candidates = Vec::new();
    for root in roots {
        if vendor.is_empty() {
            // google-chrome, google-chrome-beta, microsoft-edge-dev, ...
            candidates.extend(subdirs(&root).into_iter().filter(|d| {
                d.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(default_name))
            }));
        } else {
            // BraveSoftware/Brave-Browser, Brave-Origin, Brave-Browser-Nightly, ...
            candidates.extend(subdirs(&root.join(vendor)));
        }
    }

    let best = candidates
        .into_iter()
        .filter_map(|dir| Some((newest_cookies(&dir)?, dir)))
        .max_by_key(|(time, _)| *time)
        .map(|(_, dir)| dir)?;
    (best != standard).then_some(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    fn tmp(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("ytdlp-gui-paths-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn cookies(data_dir: &Path, age_secs: u64) {
        let profile = data_dir.join("Default/Network");
        std::fs::create_dir_all(&profile).unwrap();
        let file = std::fs::File::create(profile.join("Cookies")).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(age_secs)).unwrap();
    }

    #[test]
    fn picks_the_brave_install_with_the_newest_cookies() {
        let home = tmp("brave");
        let config = home.join(".config");
        assert_eq!(find_browser_data_dir("brave", &home, &config), None);

        let origin = config.join("BraveSoftware/Brave-Origin");
        cookies(&origin, 10);
        assert_eq!(find_browser_data_dir("brave", &home, &config), Some(origin.clone()));

        let flatpak = home.join(".var/app/com.brave.Browser/config/BraveSoftware/Brave-Browser");
        cookies(&flatpak, 5);
        assert_eq!(find_browser_data_dir("brave", &home, &config), Some(flatpak));

        // The standard install used most recently: let yt-dlp find it itself.
        cookies(&config.join("BraveSoftware/Brave-Browser"), 0);
        assert_eq!(find_browser_data_dir("brave", &home, &config), None);

        assert_eq!(find_browser_data_dir("firefox", &home, &config), None);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn finds_chrome_beta() {
        let home = tmp("chrome");
        let config = home.join(".config");
        let beta = config.join("google-chrome-beta");
        cookies(&beta, 0);
        assert_eq!(find_browser_data_dir("chrome", &home, &config), Some(beta));
        let _ = std::fs::remove_dir_all(&home);
    }
}
