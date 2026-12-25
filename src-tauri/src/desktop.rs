//! Desktop integration: notifications and showing a downloaded file in the
//! system file manager.

use std::path::Path;
use std::process::Stdio;

use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::binaries::{self, Binaries};
use crate::error::{ApiError, ApiResult};

/// Show a notification, unless the user is looking at the app anyway.
pub fn notify(app: &AppHandle, heading: &str, body: &str) {
    let focused = app.get_webview_window("main").and_then(|w| w.is_focused().ok()).unwrap_or(false);
    if focused {
        return;
    }
    if let Err(err) = app.notification().builder().title(heading).body(body.trim()).show() {
        eprintln!("[ytdlp-gui] could not show a notification: {err}");
    }
}

/// Open a file with the system's default app for it.
pub fn open(path: &Path, bins: &Binaries) -> ApiResult<()> {
    let program = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let failed = || ApiError::new(format!("Could not open {}", path.display()));
    let mut child = binaries::std_command(program, &bins.path_env)
        .arg(path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| failed())?;
    // xdg-open may stay around as long as the player it started, so only wait
    // for an early failure. explorer exits with 1 even on success.
    for _ in 0..20 {
        if let Ok(Some(status)) = child.try_wait() {
            return if status.success() || cfg!(windows) { Ok(()) } else { Err(failed()) };
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// Open the file manager with `path` selected (or, for a folder, opened).
pub fn reveal(path: &Path, bins: &Binaries) -> ApiResult<()> {
    if !path.exists() {
        return Err(ApiError::new(format!("Not found: {}", path.display())));
    }
    #[cfg_attr(windows, allow(unused_variables))] // explorer is spawned, not run
    let run = |program: &str, args: &[&std::ffi::OsStr]| -> bool {
        binaries::std_command(program, &bins.path_env)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let folder = if path.is_dir() { path } else { path.parent().unwrap_or(path) };

    #[cfg(target_os = "macos")]
    let shown = if path.is_dir() {
        run("open", &[path.as_os_str()])
    } else {
        run("open", &["-R".as_ref(), path.as_os_str()])
    };

    #[cfg(windows)]
    let shown = {
        use std::os::windows::process::CommandExt;
        // explorer wants `/select,"C:\a b\c.mp4"` verbatim, which normal argument
        // quoting would break; it also exits with 1 even on success.
        let _ = folder;
        binaries::std_command("explorer", &bins.path_env)
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
            .is_ok()
    };

    #[cfg(all(unix, not(target_os = "macos")))]
    let shown = {
        // The freedesktop file-manager interface selects the file (Dolphin,
        // Nautilus, Nemo, Thunar, ...); fall back to opening the folder.
        let uri = file_uri(path);
        run(
            "dbus-send",
            &[
                "--session".as_ref(),
                "--dest=org.freedesktop.FileManager1".as_ref(),
                "--type=method_call".as_ref(),
                "/org/freedesktop/FileManager1".as_ref(),
                "org.freedesktop.FileManager1.ShowItems".as_ref(),
                format!("array:string:{uri}").as_ref(),
                "string:".as_ref(),
            ],
        ) || run("xdg-open", &[folder.as_os_str()])
    };

    if shown {
        Ok(())
    } else {
        Err(ApiError::new(format!("Could not open the file manager for {}", folder.display())))
    }
}

/// `file://` URI with everything but unreserved characters and `/` percent-encoded.
#[cfg_attr(any(windows, target_os = "macos"), allow(dead_code))]
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for b in path.as_os_str().as_encoded_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => uri.push(*b as char),
            _ => uri.push_str(&format!("%{b:02X}")),
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    #[test]
    fn file_uris() {
        let uri = super::file_uri(std::path::Path::new("/home/u/Videos/A b, [x].mp4"));
        assert_eq!(uri, "file:///home/u/Videos/A%20b%2C%20%5Bx%5D.mp4");
    }
}
