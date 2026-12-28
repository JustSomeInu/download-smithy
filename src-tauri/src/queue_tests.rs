//! What the queue starts, and when, with night downloads on and off. Runs a
//! shell script in place of yt-dlp and a clock the tests set.

use super::*;
use crate::schedule::tests::{window, NewYork};
use chrono::TimeZone;
use std::sync::atomic::AtomicI64;

const HOUR: i64 = 3600;
/// Jan 10, 2026, 00:00 in New York.
const MIDNIGHT: i64 = 1_768_021_200;

struct Rig {
    queue: Arc<Queue>,
    clock: Arc<AtomicI64>,
    events: Arc<Mutex<Vec<(String, Value)>>>,
    dir: PathBuf,
    bins: Binaries,
}

fn rig(name: &str, night: Option<(&str, &str)>, hour: i64) -> Rig {
    let dir = std::env::temp_dir().join(format!("ytdlp-gui-queue-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Downloads "run" until the file `go` exists.
    let script = dir.join("yt-dlp");
    std::fs::write(&script, format!("#!/bin/sh\nwhile [ ! -e '{}/go' ]; do sleep 0.02; done\n", dir.display())).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bins = Binaries { ytdlp: Some(script), path_env: std::env::var_os("PATH").unwrap(), ..Default::default() };
    open(dir, bins, night, hour)
}

fn open(dir: PathBuf, bins: Binaries, night: Option<(&str, &str)>, hour: i64) -> Rig {
    let clock = Arc::new(AtomicI64::new(MIDNIGHT + hour * HOUR));
    let events = Arc::new(Mutex::new(Vec::new()));
    let (now, log) = (clock.clone(), events.clone());
    let queue = Queue::start(
        Box::new(move |event, payload| log.lock().unwrap().push((event.to_string(), payload))),
        Some(dir.join("queue.json")),
        night.map(|(start, end)| window(start, end)),
        Box::new(move |w| w.gate(&NewYork.timestamp_opt(now.load(Ordering::SeqCst), 0).unwrap())),
    );
    Rig { queue, clock, events, dir, bins }
}

impl Rig {
    fn add(&self, name: &str) -> String {
        let opts = DownloadOptions {
            url: format!("http://127.0.0.1:9/{name}"), // nobody answers an installed yt-dlp
            output_dir: self.dir.join("out").to_string_lossy().into_owned(),
            ..Default::default()
        };
        self.queue.add(opts, Some(name.into()), None, &self.bins).unwrap()["id"].as_str().unwrap().to_string()
    }
    fn set_hour(&self, hour: f64) {
        self.clock.store(MIDNIGHT + (hour * HOUR as f64) as i64, Ordering::SeqCst);
    }
    fn finish_downloads(&self) {
        std::fs::write(self.dir.join("go"), "").unwrap();
    }
    fn status(&self, id: &str) -> &'static str {
        self.queue.lock().items[id].status.as_str()
    }
    /// Titles in the order their downloads started.
    fn started(&self) -> Vec<String> {
        let events = self.events.lock().unwrap();
        let starting = |(e, p): &&(String, Value)| e == "queue:item" && p["phase"] == "starting";
        events.iter().filter(starting).map(|(_, p)| p["title"].as_str().unwrap().to_string()).collect()
    }
    async fn wait_for(&self, id: &str, status: &str) {
        for _ in 0..500 {
            if self.status(id) == status {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{id} is {}, not {status}", self.status(id));
    }
    /// Restored items look for the installed yt-dlp first, which takes a while.
    async fn wait_until_started(&self, id: &str) {
        for _ in 0..1500 {
            if self.status(id) != "queued" {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{id} was not started");
    }
    /// Long enough for the worker to have started something, had it wanted to.
    async fn settle(&self) {
        tokio::time::sleep(CLOCK_EVERY * 10).await;
    }
    fn close(self) {
        self.queue.shutdown();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn run(test: impl std::future::Future<Output = ()>) {
    tauri::async_runtime::block_on(test);
}

#[test]
fn switched_off_nothing_changes() {
    run(async {
        let r = rig("off", None, 12);
        let (a, b, c) = (r.add("a"), r.add("b"), r.add("c"));
        r.wait_for(&a, "downloading").await;
        r.queue.cancel(&b).unwrap();
        r.queue.retry(&b).unwrap(); // keeps its place, as it always did
        r.queue.start_now(Some("nope")).unwrap_err();
        r.finish_downloads();
        for id in [&a, &c] {
            r.wait_for(id, "completed").await;
        }
        // The retried item is built anew with the installed yt-dlp, so only its place counts.
        assert_eq!(r.started(), ["a", "b", "c"]);
        let events = r.events.lock().unwrap().clone();
        assert!(events.iter().all(|(e, _)| e != "queue:schedule"));
        assert_eq!(r.queue.snapshot()["schedule"], Value::Null);
        let keys: Vec<&String> = events[0].1.as_object().unwrap().keys().collect();
        assert_eq!(
            keys,
            [
                "id", "url", "title", "thumbnail", "summary", "mode", "playlist", "output_dir", "status", "phase", "progress",
                "error", "filepaths", "created", "started", "finished"
            ]
        );
        r.queue.save();
        assert!(!std::fs::read_to_string(r.dir.join("queue.json")).unwrap().contains("start_now"));
        r.close();
    });
}

#[test]
fn downloads_wait_for_the_window_and_running_ones_outlast_it() {
    run(async {
        let r = rig("window", Some(("01:00", "06:00")), 0);
        let (a, b) = (r.add("a"), r.add("b"));
        r.settle().await;
        assert_eq!((r.status(&a), r.status(&b)), ("queued", "queued"));
        assert_eq!(r.queue.snapshot()["schedule"], json!({ "open": false, "until": MIDNIGHT + HOUR }));
        r.set_hour(1.0);
        r.wait_for(&a, "downloading").await;
        // The window ends while it runs: it goes on, and the next one waits.
        r.set_hour(6.0);
        r.settle().await;
        assert_eq!(r.status(&a), "downloading");
        r.finish_downloads();
        r.wait_for(&a, "completed").await;
        r.settle().await;
        assert_eq!(r.status(&b), "queued");
        // The computer slept through the next start and woke up in the window.
        r.set_hour(24.0 + 4.5);
        r.wait_for(&b, "completed").await;
        // One slept through completely is not made up for during the day.
        r.set_hour(24.0 + 7.0);
        let c = r.add("c");
        r.settle().await;
        r.set_hour(48.0 + 9.0);
        r.settle().await;
        assert_eq!(r.status(&c), "queued");
        let events = r.events.lock().unwrap();
        let gates: Vec<bool> =
            events.iter().filter(|(e, _)| e == "queue:schedule").map(|(_, p)| p["open"] == true).collect();
        assert_eq!(gates, [false, true, false, true, false, false]);
        drop(events);
        r.close();
    });
}

#[test]
fn start_now_for_one_or_all() {
    run(async {
        let r = rig("now", Some(("22:00", "06:00")), 12);
        let ids: Vec<String> = ["a", "b", "c"].map(|n| r.add(n)).to_vec();
        assert_eq!(r.queue.start_now(Some(&ids[1])).unwrap(), 1);
        r.wait_for(&ids[1], "downloading").await;
        r.finish_downloads();
        r.wait_for(&ids[1], "completed").await;
        r.settle().await;
        assert_eq!((r.status(&ids[0]), r.status(&ids[2])), ("queued", "queued"));
        assert_eq!(r.queue.start_now(None).unwrap(), 2);
        r.wait_for(&ids[2], "completed").await;
        assert_eq!(r.started(), ["b", "a", "c"]);
        // It is about what waits now; later downloads wait again.
        let d = r.add("d");
        r.settle().await;
        assert_eq!(r.status(&d), "queued");
        // A cancelled download waits again when it is retried.
        r.queue.cancel(&d).unwrap();
        assert_eq!(r.queue.start_now(None).unwrap(), 0);
        r.queue.retry(&d).unwrap();
        r.settle().await;
        assert_eq!(r.status(&d), "queued");
        // Switching it off lets everything run.
        r.queue.set_window(None);
        r.settle().await;
        assert_ne!(r.status(&d), "queued");
        assert_eq!(r.events.lock().unwrap().iter().rfind(|(e, _)| e == "queue:schedule").unwrap().1, Value::Null);
        r.close();
    });
}

#[test]
fn switching_it_on_holds_what_is_queued() {
    run(async {
        let r = rig("on", None, 12);
        let (a, b) = (r.add("a"), r.add("b"));
        r.wait_for(&a, "downloading").await;
        r.queue.set_window(Some(window("01:00", "06:00")));
        r.finish_downloads();
        r.wait_for(&a, "completed").await;
        r.settle().await;
        assert_eq!(r.status(&b), "queued");
        // Other times apply at once.
        r.queue.set_window(Some(window("11:00", "13:00")));
        r.wait_for(&b, "completed").await;
        r.close();
    });
}

#[test]
fn a_restart_keeps_waiting() {
    run(async {
        let r = rig("restart", Some(("01:00", "06:00")), 2);
        let (a, b, c) = (r.add("a"), r.add("b"), r.add("c"));
        r.wait_for(&a, "downloading").await;
        r.queue.start_now(Some(&c)).unwrap();
        r.queue.shutdown();
        // Restarted by day: only what was started by hand runs.
        let r = open(r.dir.clone(), r.bins.clone(), Some(("01:00", "06:00")), 12);
        r.wait_until_started(&c).await;
        r.settle().await;
        assert_eq!((r.status(&a), r.status(&b)), ("queued", "queued"), "the interrupted one waits too");
        assert_eq!(r.started().first().map(String::as_str), Some("c"));
        r.set_hour(25.0);
        r.wait_until_started(&a).await;
        r.close();
    });
}

#[test]
fn a_list_taken_for_a_video_downloads_nothing_and_says_so() {
    tauri::async_runtime::block_on(async {
        let r = rig("list", None, 12);
        let script = "#!/bin/sh\necho '[download] Downloading playlist: All of it'\necho '[download] Finished downloading playlist: All of it'\n";
        std::fs::write(r.dir.join("yt-dlp"), script).unwrap();
        let opts = |single_only: bool| DownloadOptions {
            url: format!("https://example.com/{single_only}"),
            output_dir: r.dir.join("out").to_string_lossy().into_owned(),
            single_only,
            ..Default::default()
        };
        let args = options::build_download_cmd(&opts(true), &r.dir, &r.bins).unwrap();
        assert_eq!(args[args.len() - 4..args.len() - 1], ["--playlist-items", "0", "--"]);
        assert!(!options::build_download_cmd(&opts(false), &r.dir, &r.bins).unwrap().contains(&"--playlist-items".to_string()));
        for (single_only, status) in [(true, "failed"), (false, "completed")] {
            let id = r.queue.add(opts(single_only), None, None, &r.bins).unwrap()["id"].as_str().unwrap().to_string();
            for _ in 0..200 {
                if r.queue.lock().items[&id].status.finished() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert_eq!(r.status(&id), status);
        }
        let _ = std::fs::remove_dir_all(&r.dir);
    });
}

#[test]
fn the_end_of_the_queue_is_told_once_and_not_while_something_waits_for_the_night() {
    run(async {
        let r = rig("ended", Some(("22:00", "06:00")), 12);
        let ended = |r: &Rig| -> Vec<Value> {
            r.events.lock().unwrap().iter().filter(|(e, _)| e == "queue:ended").map(|(_, p)| p.clone()).collect()
        };
        let (a, b) = (r.add("a"), r.add("b"));
        r.finish_downloads();
        r.queue.start_now(Some(&a)).unwrap();
        r.wait_for(&a, "completed").await;
        r.settle().await;
        assert!(ended(&r).is_empty() && r.queue.is_busy(), "b waits for the night");
        r.set_hour(23.0);
        r.wait_for(&b, "completed").await;
        r.settle().await;
        assert_eq!(ended(&r).len(), 1);
        assert_eq!((&ended(&r)[0]["done"], &ended(&r)[0]["cancelled"]), (&json!(2), &json!(0)));
        assert!(!r.queue.is_busy());

        // What was cancelled counts until the next fresh start.
        r.set_hour(36.0);
        let (c, d) = (r.add("c"), r.add("d"));
        r.queue.cancel(&d).unwrap();
        r.queue.start_now(Some(&c)).unwrap();
        r.wait_for(&c, "completed").await;
        r.settle().await;
        assert_eq!((&ended(&r)[1]["done"], &ended(&r)[1]["cancelled"]), (&json!(1), &json!(1)));
        let e = r.add("e");
        r.queue.cancel(&e).unwrap();
        r.settle().await;
        assert_eq!(ended(&r).len(), 2, "nothing ran");
        let f = r.add("f");
        r.queue.start_now(None).unwrap();
        r.wait_for(&f, "completed").await;
        r.settle().await;
        assert_eq!(ended(&r)[2]["cancelled"], json!(0));
        r.close();
    });
}

// ---- a chosen codec, with the installed tools

/// Streams of one video as many sites offer them: H.264, VP9 and AV1 in 180p,
/// but only VP9 in 360p, with AAC and Opus sound.
fn manifest(web: &Path) -> std::io::Result<()> {
    let ffmpeg = |args: &[&str]| {
        let made = std::process::Command::new("ffmpeg").current_dir(web).args(["-v", "error", "-y"]).args(args).status();
        assert!(made.unwrap().success(), "{args:?}");
    };
    let picture = |size: &str| format!("testsrc=s={size}:d=4:r=25");
    for (name, size, codec) in [
        ("h264-180.mp4", "320x180", "libx264"),
        ("vp9-180.webm", "320x180", "libvpx-vp9"),
        ("av1-180.mp4", "320x180", "libsvtav1"),
        ("vp9-360.webm", "640x360", "libvpx-vp9"),
    ] {
        ffmpeg(&["-f", "lavfi", "-i", &picture(size), "-pix_fmt", "yuv420p", "-c:v", codec, "-b:v", "300k", name]);
    }
    ffmpeg(&["-f", "lavfi", "-i", "sine=d=4", "-c:a", "aac", "aac.m4a"]);
    ffmpeg(&["-f", "lavfi", "-i", "sine=d=4", "-c:a", "libopus", "opus.webm"]);
    let all = ["-i", "h264-180.mp4", "-i", "aac.m4a", "-c", "copy", "plain.mp4"];
    ffmpeg(&all);
    let video = |id: &str, mime: &str, codec: &str, w: u32, h: u32| {
        format!("<AdaptationSet mimeType='video/{mime}'><Representation id='{id}' codecs='{codec}' width='{w}' height='{h}' frameRate='25' bandwidth='300000'><BaseURL>{id}.{mime}</BaseURL></Representation></AdaptationSet>")
    };
    let sound = |id: &str, mime: &str, ext: &str, codec: &str| {
        format!("<AdaptationSet mimeType='audio/{mime}'><Representation id='{id}' codecs='{codec}' audioSamplingRate='48000' bandwidth='64000'><BaseURL>{id}.{ext}</BaseURL></Representation></AdaptationSet>")
    };
    let sets = [
        video("h264-180", "mp4", "avc1.42c00d", 320, 180),
        video("vp9-180", "webm", "vp09.00.11.08", 320, 180),
        video("av1-180", "mp4", "av01.0.00M.08", 320, 180),
        video("vp9-360", "webm", "vp09.00.21.08", 640, 360),
        sound("aac", "mp4", "m4a", "mp4a.40.2"),
        sound("opus", "webm", "webm", "opus"),
    ];
    std::fs::write(
        web.join("film.mpd"),
        format!("<?xml version='1.0'?><MPD xmlns='urn:mpeg:dash:schema:mpd:2011' type='static' mediaPresentationDuration='PT4S'><Period>{}</Period></MPD>", sets.concat()),
    )
}

/// Codecs, height and pictures of a file.
fn look(path: &str) -> (String, String, u64, usize) {
    let out = std::process::Command::new("ffprobe").args(["-v", "error", "-show_streams", "-of", "json", path]).output().unwrap();
    let info: Value = serde_json::from_slice(&out.stdout).unwrap();
    let streams = info["streams"].as_array().unwrap();
    let of = |kind: &str| streams.iter().filter(|s| s["codec_type"] == kind).cloned().collect::<Vec<_>>();
    let name = |s: &[Value]| s.first().map_or(String::new(), |s| s["codec_name"].as_str().unwrap().to_string());
    (name(&of("video")), name(&of("audio")), of("video")[0]["height"].as_u64().unwrap(), of("video").len() - 1)
}

/// Needs yt-dlp and ffmpeg on PATH: `cargo test -- --ignored`.
#[test]
#[ignore = "runs the installed yt-dlp and ffmpeg against a local server"]
fn the_finished_file_has_the_chosen_codec() {
    use crate::options::{AudioCodec as A, Container as C, Mode, Preset, VideoCodec as V};
    run(async {
        let dir = std::env::temp_dir().join(format!("ytdlp-gui-codec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let web = dir.join("web");
        std::fs::create_dir_all(&web).unwrap();
        manifest(&web).unwrap();
        let port = crate::subscriptions::tests::serve(web);
        let bins = binaries::get(false).await;
        let r = open(dir.clone(), bins.clone(), None, 12);
        let out = dir.join("out");
        let base = |file: &str, video: V| DownloadOptions {
            url: format!("http://127.0.0.1:{port}/{file}"),
            output_dir: out.to_string_lossy().into_owned(),
            preset: Preset::P480,
            video_codec: video,
            ..Default::default()
        };
        let add = |opts: DownloadOptions| r.queue.add(opts, None, None, &bins).unwrap()["id"].as_str().unwrap().to_string();
        let ended = |id: String| {
            let r = &r;
            async move {
                for _ in 0..1200 {
                    if ["completed", "failed", "cancelled"].contains(&r.status(&id)) {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let g = r.queue.lock();
                let i = &g.items[&id];
                (i.status.as_str(), i.error.clone().unwrap_or_default(), i.filepaths.clone(), i.log.iter().cloned().collect::<Vec<_>>())
            }
        };
        let converting = |id: &str| {
            r.events.lock().unwrap().iter().any(|(e, p)| e == "queue:item" && p["id"] == id && p["phase"] == "converting")
        };

        let adv = |file: &str, video: V, audio: A, container: C| {
            let mut o = base(file, video);
            o.mode = Mode::Advanced;
            o.adv.audio_codec = audio;
            o.adv.container = container;
            o
        };
        let low = |mut o: DownloadOptions| {
            o.mode = Mode::Advanced;
            o.format_id = "h264-180+aac".into();
            o
        };
        let mut covers = adv("plain.mp4", V::H265, A::Auto, C::Mp4);
        covers.adv.embed_metadata = true;
        let mut clip = base("plain.mp4", V::Vp9);
        clip.clip_start = "1".into();
        clip.clip_end = "3".into();
        let mut exact = clip.clone();
        exact.clip_exact = true;
        exact.video_codec = V::Av1;
        let mut flags = adv("film.mpd", V::Av1, A::Auto, C::Mp4);
        flags.adv.extra_flags = "-f h264-180+aac".into();
        let cases = [
            // Only VP9 has the best resolution: the others are converted, not shrunk.
            ("best", base("film.mpd", V::H264), "h264", "aac", 360, "mp4", true),
            ("best", base("film.mpd", V::H265), "hevc", "aac", 360, "mp4", true),
            ("best", base("film.mpd", V::Vp9), "vp9", "opus", 360, "webm", false),
            ("best", base("film.mpd", V::Av1), "av1", "aac", 360, "mp4", true),
            // What the site has is taken as it is.
            ("manual", low(base("film.mpd", V::H264)), "h264", "aac", 180, "mp4", false),
            ("manual", low(base("film.mpd", V::Vp9)), "vp9", "opus", 180, "webm", true),
            ("one file", base("plain.mp4", V::H264), "h264", "aac", 180, "mp4", false),
            ("mkv", adv("film.mpd", V::H264, A::Flac, C::Mkv), "h264", "flac", 360, "mkv", true),
            ("sound only", adv("plain.mp4", V::Auto, A::Opus, C::Mp4), "h264", "opus", 180, "mp4", true),
            ("mp3", adv("film.mpd", V::Auto, A::Mp3, C::Webm), "vp9", "mp3", 360, "mkv", true),
            ("metadata", covers, "hevc", "aac", 180, "mp4", true),
            ("clip", clip, "vp9", "opus", 180, "webm", true),
            ("exact clip", exact, "av1", "aac", 180, "mp4", true),
            ("flags win", flags, "h264", "aac", 180, "mp4", false),
        ];
        for (n, (name, mut opts, video, audio, height, ext, converted)) in cases.into_iter().enumerate() {
            let folder = out.join(n.to_string());
            opts.output_dir = folder.to_string_lossy().into_owned();
            let what = format!("{name} {:?} {:?}", opts.video_codec, opts.adv.audio_codec);
            let id = add(opts);
            let (status, error, files, log) = ended(id.clone()).await;
            assert_eq!((status, files.len()), ("completed", 1), "{what}: {error}\n{}", log.join("\n"));
            let (v, a, h, _) = look(&files[0]);
            assert_eq!((&*v, &*a, h, converting(&id)), (video, audio, height, converted), "{what}: {}", files[0]);
            assert!(files[0].ends_with(ext), "{what}: {}", files[0]);
            assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1, "{what}: nothing else is left behind");
            println!("{what}: {}", files[0]);
        }

        // Cancelled while converting: the download is kept, and Retry needs no new one.
        let kept = || {
            let mut o = base("plain.mp4", V::H265);
            o.output_dir = dir.join("kept").to_string_lossy().into_owned();
            add(o)
        };
        let file = dir.join("kept/plain [plain] (H.265).mp4");
        let id = kept();
        while !converting(&id) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        r.queue.cancel(&id).unwrap();
        assert_eq!(ended(id.clone()).await.0, "cancelled");
        assert_eq!(look(&file.to_string_lossy()).0, "h264", "still the original");
        assert_eq!(std::fs::read_dir(dir.join("kept")).unwrap().count(), 1);
        r.queue.retry(&id).unwrap();
        tokio::time::sleep(Duration::from_millis(300)).await;
        let (status, error, files, log) = ended(id).await;
        assert_eq!((status, look(&files[0]).0.as_str()), ("completed", "hevc"), "{error}");
        assert!(log.iter().any(|l| l.contains("already been downloaded")), "{}", log.join("\n"));

        // An ffmpeg that gives up: said so, and the download is kept.
        let broken = dir.join("ffmpeg");
        std::fs::write(&broken, "#!/bin/sh\ncase $2 in -encoders) echo ' V..... libx265 x';; *) echo no luck >&2; exit 1;; esac\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&broken, std::fs::Permissions::from_mode(0o755)).unwrap();
        for (codec, reason) in [(V::H265, "no luck"), (V::Av1, "The installed ffmpeg cannot write AV1")] {
            let mut o = base("plain.mp4", codec);
            o.output_dir = dir.join("broken").to_string_lossy().into_owned();
            let bins = Binaries { ffmpeg: Some(broken.clone()), ..bins.clone() };
            let id = add(o);
            r.queue.cancel(&id).unwrap();
            ended(id.clone()).await;
            {
                let mut g = r.queue.lock();
                let item = g.items.get_mut(&id).unwrap();
                item.cancel_requested = false;
                item.filepaths.clear();
            }
            r.queue.run(&id, &bins).await; // the worker would take the installed tools
            let (status, error, files, _) = ended(id).await;
            assert_eq!((status, error), ("failed", format!("Downloaded, but not converted: {reason}")));
            assert_eq!(look(&files[0]).0, "h264");
        }
        assert_eq!(std::fs::read_dir(dir.join("broken")).unwrap().count(), 2);

        // Cover, subtitles and chapters survive.
        let full = dir.join("full");
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("s.srt"), "1\n00:00:00,000 --> 00:00:02,000\nGr\u{fc}\u{df}e\n").unwrap();
        std::fs::write(full.join("c.txt"), ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1\nSTART=0\nEND=2\ntitle=One\n").unwrap();
        let make = |args: &[&str]| {
            let run = std::process::Command::new("ffmpeg").current_dir(&full).args(["-v", "error"]).args(args).status();
            assert!(run.unwrap().success(), "{args:?}");
        };
        make(&["-f", "lavfi", "-i", "color=red:s=64x64", "-frames:v", "1", "c.png"]);
        for (video, container, subs) in
            [(V::H265, C::Mp4, "mov_text"), (V::H264, C::Mkv, "subrip"), (V::Vp9, C::Webm, "webvtt"), (V::Av1, C::Mp4, "mov_text")]
        {
            let _ = std::fs::remove_file(full.join("v.mp4"));
            make(&[
                "-i", "../web/plain.mp4", "-i", "s.srt", "-i", "c.txt", "-i", "c.png", "-map", "0", "-map", "1", "-map", "3",
                "-map_chapters", "2", "-c", "copy", "-c:s", "mov_text", "-disposition:v:1", "attached_pic", "v.mp4",
            ]);
            let target = Target::new(video, A::Auto, container);
            let job = convert::prepare(&full.join("v.mp4"), &target, "x", &bins).await.unwrap().unwrap();
            let run = binaries::command(bins.ffmpeg.as_ref().unwrap(), &bins).args(&job.args).output().await.unwrap();
            assert!(run.status.success(), "{video:?}: {}", String::from_utf8_lossy(&run.stderr));
            let done = job.finish(&bins).await.unwrap();
            let show = std::process::Command::new("ffprobe")
                .args(["-v", "error", "-show_streams", "-show_chapters", "-of", "json"])
                .arg(&done)
                .output()
                .unwrap();
            let info: Value = serde_json::from_slice(&show.stdout).unwrap();
            let streams = info["streams"].as_array().unwrap();
            assert!(streams.iter().any(|s| s["codec_name"] == subs), "{video:?}: {info}");
            assert_eq!(info["chapters"][0]["tags"]["title"], "One", "{video:?}");
            let covers = streams.iter().filter(|s| s["disposition"]["attached_pic"] == 1).count();
            assert_eq!(covers, usize::from(container != C::Webm), "{video:?}: {info}");
            drop(job);
            std::fs::remove_file(done).unwrap();
            assert_eq!(std::fs::read_dir(&full).unwrap().count(), 3, "{video:?}: nothing temporary is left");
        }
        r.close();
    });
}

#[test]
fn downloads_for_a_followed_account_say_so() {
    let item = |sub: Option<&str>| {
        let mut item = QueueItem::new(DownloadOptions::default(), Vec::new(), None, None);
        item.followed = sub.map(str::to_string);
        item.filepaths.push("/x/a.mp4".into());
        item.status = Status::Completed;
        item
    };
    assert_eq!(item(None).to_record().unwrap().followed, None);
    // Also after a restart.
    let saved = serde_json::to_vec(&item(Some("s")).to_saved()).unwrap();
    let mut item = QueueItem::from_saved(serde_json::from_slice(&saved).unwrap()).unwrap();
    assert_eq!(item.to_record().unwrap().followed.as_deref(), Some("s"));
    item.reset();
    assert_eq!(item.followed.as_deref(), Some("s"), "a retry is still for the account");
}

#[test]
fn a_file_that_was_there_before_is_not_the_accounts() {
    run(async {
        let r = rig("existing", None, 12);
        let id = r.add("a");
        {
            let mut g = r.queue.lock();
            let item = g.items.get_mut(&id).unwrap();
            item.followed = Some("s".into());
            item.filepaths.push("/x/a.mp4".into());
        }
        r.queue.handle_line(&id, "[download] /x/a.mp4 has already been downloaded", &mut None);
        r.finish_downloads();
        r.wait_for(&id, "completed").await;
        assert_eq!(r.queue.records()[0].followed, None);
        r.close();
    });
}
