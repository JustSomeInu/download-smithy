//! Locating yt-dlp / ffmpeg / ffprobe / deno, reporting versions, and self-updating yt-dlp.
//!
//! Resolution order:
//!   1. sidecars bundled with the app (`bundle.externalBin`, next to the executable);
//!      yt-dlp is copied from there into a writable per-user `bin/` so `yt-dlp -U` works
//!   2. the system PATH, with Homebrew's directories added on macOS (apps launched
//!      from Finder get a minimal PATH)
//!
//! Every child process is started from an argument vector, never through a shell.

use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

use regex::Regex;
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::paths::{self, exe};

const YTDLP_STAMP: &str = ".bundled-yt-dlp.sha256";
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static VERSION_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d{4})\.(\d{1,2})\.(\d{1,2})(?:\.(\d+))?").unwrap());
static NIGHTLY_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d{4}\.\d{2}\.\d{2}\.\d+$").unwrap());
static FFMPEG_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-(?:https?://|www\.)\S*$").unwrap());

/// Resolved tool locations plus the PATH handed to every child process.
#[derive(Debug, Clone, Default)]
pub struct Binaries {
    pub ytdlp: Option<PathBuf>,
    pub ffmpeg: Option<PathBuf>,
    pub ffprobe: Option<PathBuf>,
    /// `--ffmpeg-location` when the bundled ffmpeg + ffprobe are used.
    pub ffmpeg_location: Option<PathBuf>,
    /// JavaScript runtime yt-dlp needs to solve YouTube's challenges: its
    /// `--js-runtimes` name and path. Logged-in (cookie) requests get no
    /// formats without one.
    pub js_runtime: Option<(&'static str, PathBuf)>,
    pub path_env: OsString,
    pub bundled_dir: PathBuf,
}

impl Binaries {
    pub fn ytdlp_program(&self) -> PathBuf {
        self.ytdlp.clone().unwrap_or_else(|| PathBuf::from(exe("yt-dlp")))
    }

    pub fn ffmpeg_location_args(&self) -> Vec<String> {
        match &self.ffmpeg_location {
            Some(dir) => vec!["--ffmpeg-location".into(), dir.to_string_lossy().into_owned()],
            None => Vec::new(),
        }
    }

    /// `--js-runtimes NAME:PATH`, so yt-dlp uses the bundled (or found) runtime.
    pub fn js_runtime_args(&self) -> Vec<String> {
        match &self.js_runtime {
            Some((name, path)) => vec!["--js-runtimes".into(), format!("{name}:{}", path.display())],
            None => Vec::new(),
        }
    }

    /// Arguments every yt-dlp invocation gets: tool locations.
    pub fn tool_args(&self) -> Vec<String> {
        let mut args = self.ffmpeg_location_args();
        args.extend(self.js_runtime_args());
        args
    }
}

static BINARIES: Mutex<Option<Binaries>> = Mutex::new(None);

// --------------------------------------------------------------------------
// Child processes
// --------------------------------------------------------------------------

/// A tokio command with the app's PATH, no stdin and (on Windows) no console window.
pub fn command(program: impl AsRef<OsStr>, bins: &Binaries) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(program);
    cmd.env("PATH", &bins.path_env).stdin(Stdio::null());
    scrub_env(cmd.as_std_mut());
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd
}

pub fn std_command(program: impl AsRef<OsStr>, path_env: &OsStr) -> std::process::Command {
    let mut cmd = std::process::Command::new(program);
    cmd.env("PATH", path_env).stdin(Stdio::null());
    scrub_env(&mut cmd);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Inside an AppImage the runtime exports library paths for our own GUI
/// libraries; the static yt-dlp/ffmpeg builds must not load those.
fn scrub_env(cmd: &mut std::process::Command) {
    if cfg!(target_os = "linux") && std::env::var_os("APPIMAGE").is_some() {
        cmd.env_remove("LD_LIBRARY_PATH").env_remove("LD_PRELOAD");
    }
}

// --------------------------------------------------------------------------
// Discovery
// --------------------------------------------------------------------------

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else { return false };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    true
}

fn make_executable(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = fs::metadata(path) {
            let mode = meta.permissions().mode();
            if mode & 0o111 != 0o111 {
                // A read-only bundle normally preserves the bits anyway.
                let _ = fs::set_permissions(path, fs::Permissions::from_mode(mode | 0o755));
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
}

fn which_in(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    dirs.iter().map(|d| d.join(exe(name))).find(|p| is_executable(p))
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn version_tuple(binary: &Path, path_env: &OsStr) -> Option<Vec<u64>> {
    let out = std_command(binary, path_env).arg("--version").stderr(Stdio::null()).output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let caps = VERSION_RE.captures(&text)?;
    Some((1..=4).map(|i| caps.get(i).and_then(|m| m.as_str().parse().ok()).unwrap_or(0)).collect())
}

/// Copy the bundled yt-dlp into the user bin dir if it is missing or older.
///
/// The copy is only refreshed when the bundled binary changed since the last
/// copy (tracked by hash) AND the user's copy is older, so `yt-dlp -U`
/// updates survive app restarts.
fn install_writable_ytdlp(bundled: &Path, path_env: &OsStr) -> Option<PathBuf> {
    let dest_dir = paths::user_bin_dir();
    let dest = dest_dir.join(bundled.file_name()?);
    let stamp = dest_dir.join(YTDLP_STAMP);
    let result = (|| -> std::io::Result<PathBuf> {
        fs::create_dir_all(&dest_dir)?;
        let bundled_hash = sha256(bundled)?;
        let mut needs_copy = !dest.is_file();
        if !needs_copy {
            let previous = fs::read_to_string(&stamp).map(|s| s.trim().to_string()).unwrap_or_default();
            if previous != bundled_hash {
                let have = version_tuple(&dest, path_env);
                let ship = version_tuple(bundled, path_env);
                needs_copy = match (have, ship) {
                    (None, _) => true,
                    (Some(h), Some(s)) => h < s,
                    (Some(_), None) => false,
                };
            }
        }
        if needs_copy {
            let mut tmp = dest.clone().into_os_string();
            tmp.push(".tmp");
            let tmp = PathBuf::from(tmp);
            fs::copy(bundled, &tmp)?;
            make_executable(&tmp);
            fs::rename(&tmp, &dest)?;
        }
        fs::write(&stamp, format!("{bundled_hash}\n"))?;
        make_executable(&dest);
        Ok(dest.clone())
    })();
    match result {
        Ok(path) => Some(path),
        Err(err) => {
            eprintln!("[ytdlp-gui] could not prepare writable yt-dlp ({err}); using bundled copy");
            None
        }
    }
}

/// Resolve yt-dlp/ffmpeg/ffprobe and the child PATH. Cached; blocking (it may
/// hash and copy the bundled yt-dlp), so call it from a blocking context.
pub fn setup(force: bool) -> Binaries {
    let mut cached = BINARIES.lock().unwrap_or_else(|e| e.into_inner());
    if !force {
        if let Some(bins) = cached.as_ref() {
            return bins.clone();
        }
    }

    let bundled_dir = paths::bundled_bin_dir();
    let mut extra = vec![bundled_dir.clone()];
    if cfg!(target_os = "macos") {
        extra.push(PathBuf::from("/opt/homebrew/bin"));
        extra.push(PathBuf::from("/usr/local/bin"));
    }
    let current: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).filter(|d| !d.as_os_str().is_empty()).collect())
        .unwrap_or_default();
    let mut search: Vec<PathBuf> = extra.into_iter().filter(|d| d.is_dir() && !current.contains(d)).collect();
    search.extend(current);
    let path_env = std::env::join_paths(&search).unwrap_or_default();

    let bundled = |tool: &str| bundled_dir.join(exe(tool));
    for tool in ["yt-dlp", "ffmpeg", "ffprobe", "deno"] {
        if bundled(tool).is_file() {
            make_executable(&bundled(tool));
        }
    }

    let mut bins = Binaries {
        ytdlp: which_in("yt-dlp", &search),
        ffmpeg: which_in("ffmpeg", &search),
        ffprobe: which_in("ffprobe", &search),
        ffmpeg_location: None,
        // Bundled deno first (the search path starts with the bundle dir), then
        // any runtime yt-dlp supports from PATH.
        js_runtime: ["deno", "node", "bun"]
            .into_iter()
            .find_map(|name| which_in(name, &search).map(|path| (name, path))),
        path_env,
        bundled_dir: bundled_dir.clone(),
    };
    if bundled("ffmpeg").is_file() {
        bins.ffmpeg = Some(bundled("ffmpeg"));
    }
    if bundled("ffprobe").is_file() {
        bins.ffprobe = Some(bundled("ffprobe"));
    }
    if bundled("yt-dlp").is_file() {
        let writable = install_writable_ytdlp(&bundled("yt-dlp"), &bins.path_env);
        bins.ytdlp = Some(writable.unwrap_or_else(|| bundled("yt-dlp")));
    }
    if bundled("ffmpeg").is_file() && bundled("ffprobe").is_file() {
        bins.ffmpeg_location = Some(bundled_dir);
    }

    *cached = Some(bins.clone());
    bins
}

/// `setup` from async code.
pub async fn get(force: bool) -> Binaries {
    tokio::task::spawn_blocking(move || setup(force)).await.unwrap_or_else(|_| setup(false))
}

// --------------------------------------------------------------------------
// Versions
// --------------------------------------------------------------------------

/// First output line of `path args...`: None if there is no binary, "unknown" if it fails.
async fn version_of(path: Option<&Path>, args: &[&str], bins: &Binaries) -> Option<String> {
    let path = path?;
    let mut cmd = command(path, bins);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    let out = match tokio::time::timeout(Duration::from_secs(60), cmd.output()).await {
        Ok(Ok(out)) => out,
        _ => return Some("unknown".into()),
    };
    let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    Some(text.trim().lines().next().unwrap_or("unknown").to_string())
}

/// Drop a builder's URL suffix, e.g. "9.1-https://www.martin-riedl.de" -> "9.1".
pub fn short_ffmpeg_version(raw: &str) -> String {
    let short = FFMPEG_SUFFIX_RE.replace(raw, "");
    if short.is_empty() { raw.to_string() } else { short.into_owned() }
}

/// "deno 2.5.6 (stable, release, x86_64-unknown-linux-gnu)" -> "2.5.6";
/// "v22.11.0" (node) -> "22.11.0"; "1.2.3" (bun) stays.
pub fn short_js_version(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.strip_prefix("deno ").unwrap_or(raw);
    let word = raw.split_whitespace().next().unwrap_or(raw);
    word.strip_prefix('v').unwrap_or(word).to_string()
}

/// `{ "yt-dlp": {found, path, version, bundled}, "ffmpeg": {...},
///    "deno": {..., optional: true} }` (or "node"/"bun" if that is what was found)
pub async fn check_dependencies(refresh: bool) -> Value {
    let bins = get(refresh).await;
    let js_path = bins.js_runtime.as_ref().map(|(_, p)| p.clone());
    let (ytdlp_ver, ffmpeg_ver, js_ver) = tokio::join!(
        version_of(bins.ytdlp.as_deref(), &["--version"], &bins),
        version_of(bins.ffmpeg.as_deref(), &["-version"], &bins),
        version_of(js_path.as_deref(), &["--version"], &bins),
    );
    let js_name = bins.js_runtime.as_ref().map_or("deno", |(name, _)| *name);
    let js_ver = js_ver.map(|v| short_js_version(&v));
    let ffmpeg_ver = ffmpeg_ver.map(|v| match v.strip_prefix("ffmpeg version ") {
        Some(rest) => short_ffmpeg_version(rest.split_whitespace().next().unwrap_or(rest)),
        None => v,
    });

    let user_bin = paths::user_bin_dir();
    let entry = |path: &Option<PathBuf>, version: Option<String>| {
        let bundled = path
            .as_ref()
            .is_some_and(|p| p.starts_with(&bins.bundled_dir) || p.starts_with(&user_bin));
        json!({
            "found": version.is_some(),
            "path": path.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "version": version,
            "bundled": bundled,
        })
    };
    let mut js = entry(&js_path, js_ver);
    // Missing it only breaks logged-in YouTube downloads, so the UI warns
    // instead of treating it like a missing yt-dlp or ffmpeg.
    js["optional"] = json!(true);
    let mut deps = json!({
        "yt-dlp": entry(&bins.ytdlp, ytdlp_ver),
        "ffmpeg": entry(&bins.ffmpeg, ffmpeg_ver),
    });
    deps[js_name] = js;
    deps
}

// --------------------------------------------------------------------------
// Self-update
// --------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    Nightly,
}

impl UpdateChannel {
    fn args(self) -> &'static [&'static str] {
        match self {
            UpdateChannel::Stable => &["-U"],
            UpdateChannel::Nightly => &["--update-to", "nightly"],
        }
    }
}

/// (manager name, update command) if this yt-dlp is owned by a package manager.
fn package_manager(path: &Path) -> Option<(&'static str, Option<&'static str>)> {
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let low = real.to_string_lossy().replace('\\', "/").to_lowercase();
    if low.contains("/cellar/") || low.starts_with("/opt/homebrew/") || low.starts_with("/home/linuxbrew/") || low.contains("/homebrew/") {
        return Some(("Homebrew", Some("brew upgrade yt-dlp")));
    }
    if low.starts_with("/nix/store/") {
        return Some(("Nix", None));
    }
    if low.starts_with("/snap/") {
        return Some(("Snap", Some("sudo snap refresh yt-dlp")));
    }
    if low.contains("/scoop/") {
        return Some(("Scoop", Some("scoop update yt-dlp")));
    }
    if low.contains("/chocolatey/") {
        return Some(("Chocolatey", Some("choco upgrade yt-dlp")));
    }
    if low.contains("/winget/") {
        return Some(("WinGet", Some("winget upgrade yt-dlp")));
    }
    if ["/usr/bin/", "/usr/lib/", "/usr/share/", "/bin/"].iter().any(|p| low.starts_with(p)) {
        return Some(("your system package manager", None));
    }
    None
}

fn clean_version(raw: Option<String>) -> String {
    raw.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.lines().next())
        .unwrap_or("unknown")
        .to_string()
}

/// Nightly builds carry a time component: 2026.12.12.234512 (stable is 2026.12.12).
pub fn is_nightly(version: &str) -> bool {
    NIGHTLY_RE.is_match(version)
}

struct Outcome {
    ok: bool,
    updated: bool,
    version: String,
    message: String,
    /// Nightly can't help (package-managed install).
    no_nightly: bool,
}

impl Outcome {
    fn new(ok: bool, updated: bool, version: String, message: String) -> Self {
        Self { ok, updated, version, message, no_nightly: false }
    }
}

/// Update the yt-dlp binary the app uses: `-U` (stable) or `--update-to nightly`.
///
/// Returns `{ok, updated, version, message, channel, nightly_available}`.
/// `nightly_available` is true when a stable update found nothing new or failed,
/// so the UI can offer the nightly build (which gets extractor fixes first).
/// The caller serializes updates.
pub async fn update_ytdlp(channel: UpdateChannel) -> Value {
    let r = run_update(channel, Duration::from_secs(180)).await;
    let nightly_available = channel == UpdateChannel::Stable
        && !r.no_nightly
        && !r.updated
        && r.version != "missing"
        && r.version != "unknown"
        && !is_nightly(&r.version);
    json!({
        "ok": r.ok,
        "updated": r.updated,
        "version": r.version,
        "message": r.message,
        "channel": if is_nightly(&r.version) { "nightly" } else { "stable" },
        "nightly_available": nightly_available,
    })
}

async fn run_update(channel: UpdateChannel, timeout: Duration) -> Outcome {
    let bins = get(false).await;
    let Some(path) = bins.ytdlp.clone() else {
        return Outcome::new(false, false, "missing".into(), "yt-dlp was not found, so there is nothing to update.".into());
    };
    let before = clean_version(version_of(Some(&path), &["--version"], &bins).await);

    if let Some((name, command)) = package_manager(&path) {
        let how = match command {
            Some(c) => format!(" Run `{c}` to update it."),
            None => " Update it with that package manager.".to_string(),
        };
        let mut o = Outcome::new(false, false, before.clone(), format!("yt-dlp {before} is managed by {name}.{how}"));
        o.no_nightly = true;
        return o;
    }

    let mut cmd = command(&path, &bins);
    cmd.args(channel.args())
        .arg("--no-colors")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let out = match tokio::time::timeout(timeout, cmd.output()).await {
        Err(_) => return Outcome::new(false, false, before, "Update timed out.".into()),
        Ok(Err(err)) => return Outcome::new(false, false, before, format!("Could not run yt-dlp: {err}")),
        Ok(Ok(out)) => out,
    };

    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_string();
    let low = text.to_lowercase();
    let after = clean_version(version_of(Some(&path), &["--version"], &bins).await);
    let last_line = text.lines().last().unwrap_or("").to_string();

    // `-U` stays on the channel the binary is already on, so name it from the version.
    let on_nightly = channel == UpdateChannel::Nightly || is_nightly(&after);
    if low.contains("up to date") || low.contains("up-to-date") {
        let ch = if on_nightly { "nightly" } else { "stable" };
        return Outcome::new(true, false, after.clone(), format!("yt-dlp is already up to date on {ch} ({after})."));
    }
    if ["package manager", "with pip", "setup.py", "use that to update"].iter().any(|s| low.contains(s)) {
        let mut o = Outcome::new(
            false,
            false,
            after.clone(),
            format!("yt-dlp {after} was installed by a package manager or pip; update it there."),
        );
        o.no_nightly = true;
        return o;
    }
    let success = out.status.success();
    if success && after != before {
        let label = if on_nightly { "nightly " } else { "" };
        return Outcome::new(true, true, after.clone(), format!("Updated yt-dlp {before} → {label}{after}."));
    }
    if success {
        let detail = if text.is_empty() { "no changes".to_string() } else { last_line };
        return Outcome::new(true, false, after.clone(), format!("yt-dlp {after}: {detail}"));
    }

    let errors: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("ERROR"))
        .map(|l| l.strip_prefix("ERROR:").unwrap_or(l).trim())
        .collect();
    let detail = match errors.last() {
        Some(e) => e.to_string(),
        None if !text.is_empty() => last_line,
        None => format!("exit code {}", out.status.code().unwrap_or(-1)),
    };
    Outcome::new(false, false, after, format!("Update failed: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn js_versions() {
        assert_eq!(short_js_version("deno 2.5.6 (stable, release, x86_64-unknown-linux-gnu)"), "2.5.6");
        assert_eq!(short_js_version("v22.11.0\n"), "22.11.0");
        assert_eq!(short_js_version("1.2.3"), "1.2.3");
    }

    #[test]
    fn ffmpeg_version_suffix() {
        assert_eq!(short_ffmpeg_version("9.1-https://www.martin-riedl.de"), "9.1");
        assert_eq!(short_ffmpeg_version("7.1-www.example.org"), "7.1");
        assert_eq!(short_ffmpeg_version("9.0.2"), "9.0.2");
        assert_eq!(short_ffmpeg_version("N-118391-g1234abcd-20250101"), "N-118391-g1234abcd-20250101");
        assert_eq!(short_ffmpeg_version("6.1.1-tessus"), "6.1.1-tessus");
    }

    #[test]
    fn nightly_detection() {
        assert!(is_nightly("2026.12.12.234512"));
        assert!(!is_nightly("2026.12.12"));
        assert!(!is_nightly("unknown"));
    }
}
