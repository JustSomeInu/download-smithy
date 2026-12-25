//! Links handed to the app: on the command line, by a second start, or in text
//! files. They wait here until the window asks for them, which puts them into
//! the link field. Nothing is fetched or downloaded by itself.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, Runtime};

use crate::{finish, options, window};

/// Something is waiting; the window fetches it with `take_opened`.
pub const EVENT: &str = "links:opened";
/// As many as the queue holds.
const MAX_LINKS: usize = 200;
const MAX_FILE: u64 = 1024 * 1024;

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Links {
    pub links: Vec<String>,
    /// Names of text files without a usable link.
    pub empty: Vec<String>,
}

#[derive(Default)]
pub struct Opened(Mutex<Links>);

impl Opened {
    pub fn take(&self) -> Links {
        std::mem::take(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }
}

/// The links in some text, each once. Lines starting with # are comments.
fn links_in(text: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let words = text.trim_start_matches('\u{feff}').lines().filter(|l| !l.trim_start().starts_with('#'));
    for word in words.flat_map(str::split_whitespace).filter(|w| w.len() <= 4000) {
        if found.len() == MAX_LINKS {
            break;
        }
        if options::validate_url(word).is_ok() && !found.iter().any(|f| f == word) {
            found.push(word.to_string());
        }
    }
    found
}

fn is_text(path: &Path) -> bool {
    path.is_file() && path.extension().is_some_and(|e| e.eq_ignore_ascii_case("txt"))
}

fn read(path: &Path) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?.take(MAX_FILE).read_to_end(&mut bytes)?;
    // Windows programs may save text as UTF-16.
    let wide = |of: fn([u8; 2]) -> u16| String::from_utf16_lossy(&bytes[2..].chunks_exact(2).map(|b| of([b[0], b[1]])).collect::<Vec<_>>());
    Ok(match bytes.get(..2) {
        Some([0xff, 0xfe]) => wide(u16::from_le_bytes),
        Some([0xfe, 0xff]) => wide(u16::from_be_bytes),
        _ => String::from_utf8_lossy(&bytes).into_owned(),
    })
}

/// What a command line (without the program itself) names: links and text files.
fn from_args(args: impl IntoIterator<Item = impl AsRef<OsStr>>, cwd: &Path) -> Links {
    let mut out = Links::default();
    for arg in args {
        let arg = arg.as_ref();
        let path = cwd.join(arg);
        let links = match arg.to_str().map(links_in) {
            Some(links) if !links.is_empty() => links,
            _ if is_text(&path) => read(&path).map(|t| links_in(&t)).unwrap_or_default(),
            _ => continue,
        };
        if links.is_empty() {
            out.empty.push(path.file_name().unwrap_or_default().to_string_lossy().into_owned());
        }
        for link in links {
            if out.links.len() < MAX_LINKS && !out.links.contains(&link) {
                out.links.push(link);
            }
        }
    }
    out
}

fn add<R: Runtime>(app: &AppHandle<R>, new: Links) {
    if new == Links::default() {
        return;
    }
    {
        let opened = app.state::<Opened>();
        let mut waiting = opened.0.lock().unwrap_or_else(|e| e.into_inner());
        waiting.links.extend(new.links);
        waiting.empty.extend(new.empty);
    }
    finish::stop(app); // the user is at the computer
    let _ = app.emit(EVENT, ());
}

/// The command line this copy was started with.
pub fn first_copy<R: Runtime>(app: &AppHandle<R>) {
    add(app, from_args(std::env::args_os().skip(1), &std::env::current_dir().unwrap_or_default()));
}

/// Another copy was started: this window takes over what it was given.
pub fn second_copy<R: Runtime>(app: &AppHandle<R>, args: &[String], cwd: &str) {
    add(app, from_args(args.iter().skip(1), Path::new(cwd)));
    window::to_front(app);
}

/// Files or links that macOS hands over.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn urls<R: Runtime>(app: &AppHandle<R>, urls: Vec<tauri::Url>) {
    let args = urls.into_iter().map(|u| u.to_file_path().unwrap_or_else(|_| PathBuf::from(u.as_str())));
    add(app, from_args(args, Path::new("")));
    window::to_front(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_and_text_files_are_taken_and_everything_else_is_left() {
        let tmp = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| std::fs::write(tmp.path().join(name), bytes).unwrap();
        file("a b.TXT", "\u{feff}# https://c.org/no\nhttps://a.org/1\r\n  https://a.org/2 https://a.org/1\nfile:///etc/passwd ftp://x\n".as_bytes());
        file("none.txt", b"hello\n");
        file("page.html", b"https://a.org/9");
        let wide: Vec<u8> = "\u{feff}https://a.org/3".encode_utf16().flat_map(u16::to_le_bytes).collect();
        file("wide.txt", &wide);
        let args = ["--flag", "https://b.org/x?y=1", "a b.TXT", "none.txt", "page.html", "gone.txt", "wide.txt", "javascript:alert(1)"];
        assert_eq!(
            from_args(args, tmp.path()),
            Links {
                links: ["https://b.org/x?y=1", "https://a.org/1", "https://a.org/2", "https://a.org/3"].map(String::from).into(),
                empty: vec!["none.txt".into()],
            }
        );
    }

    #[test]
    fn a_huge_list_is_cut_to_what_the_queue_holds() {
        let text: String = (0..500).map(|i| format!("https://a.org/{i}\n")).collect();
        assert_eq!(links_in(&text).len(), MAX_LINKS);
    }

    #[test]
    fn links_wait_until_they_are_asked_for_once() {
        let app = tauri::test::mock_builder()
            .manage(Opened::default())
            .manage(finish::Countdown::default())
            .build(tauri::test::mock_context(tauri::test::noop_assets()))
            .unwrap();
        for link in ["https://a.org/1", "https://a.org/2"] {
            second_copy(app.handle(), &["ytdlp-gui".into(), link.into()], "/");
        }
        let opened = app.state::<Opened>();
        assert_eq!(opened.take().links, ["https://a.org/1", "https://a.org/2"]);
        assert_eq!(opened.take(), Links::default());
    }
}
