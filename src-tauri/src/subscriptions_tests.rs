use super::*;

const CHANNEL: &str = "https://www.youtube.com/@chan/videos";

fn entry(id: &str) -> Value {
    json!({ "_type": "url", "ie_key": "Youtube", "id": id, "title": format!("Title {id}"),
            "url": format!("https://www.youtube.com/watch?v={id}"), "duration": 60.0 })
}

fn listing(ids: &[&str], limit: usize) -> Listing {
    let entries: Vec<Value> = ids.iter().map(|id| entry(id)).collect();
    parse_listing(&json!({ "_type": "playlist", "title": "Chan", "entries": entries }), limit).unwrap()
}

fn sub(url: &str, baseline: &[&str], limit: usize) -> Subscription {
    let base = listing(baseline, limit);
    Subscription {
        id: "s".into(),
        url: url.into(),
        title: "Chan".into(),
        auto: false,
        opts: DownloadOptions::default(),
        seen: base.videos.into_iter().map(|v| v.key).collect(),
        new: Vec::new(),
        last_checked: None,
        error: None,
        failed: None,
        note: None,
        waiting: 0,
        truncated: base.truncated,
        account: None,
        rules: Rules::default(),
        limit_gb: 0.0,
        left_out: Vec::new(),
    }
}

fn new_ids(s: &Subscription) -> Vec<&str> {
    s.new.iter().map(|v| v.key.strip_prefix("youtube:").unwrap()).collect()
}

#[test]
fn only_videos_since_the_last_check_are_new() {
    let mut s = sub(CHANNEL, &["c", "b", "a"], 60);
    s.merge(listing(&["c", "b", "a"], 60), 1.0);
    assert!(s.new.is_empty(), "the back catalogue is not news");
    s.merge(listing(&["e", "d", "c", "b", "a"], 60), 2.0);
    s.merge(listing(&["f", "e", "d", "c", "b", "a"], 60), 3.0);
    assert_eq!(new_ids(&s), ["f", "e", "d"]);
    s.new.clear();
    s.merge(listing(&["f", "e", "d", "c", "b", "a"], 60), 4.0);
    assert!(s.new.is_empty(), "skipped or queued videos do not come back");
}

#[test]
fn deleting_videos_does_not_make_old_ones_new() {
    // The list is cut off after 3 entries; "d" is deleted, so "a" moves up.
    let mut s = sub(CHANNEL, &["d", "c", "b"], 3);
    s.merge(listing(&["c", "b", "a"], 3), 1.0);
    assert!(s.new.is_empty());
    // The same for a cut-off list of unknown order.
    let mut s = sub("https://example.com/list", &["d", "c", "b"], 3);
    s.merge(listing(&["c", "b", "a"], 3), 1.0);
    assert!(s.new.is_empty());
    // A playlist that was read completely can grow at its end.
    let mut s = sub("https://example.com/list", &["a", "b"], 200);
    s.merge(listing(&["a", "b", "c"], 200), 1.0);
    assert_eq!(new_ids(&s), ["c"]);
}

#[test]
fn a_channel_cut_short_by_the_site_is_not_a_back_catalogue() {
    let mut s = sub(CHANNEL, &["d", "c"], 60);
    s.merge(listing(&["e", "d", "c", "b", "a"], 60), 1.0);
    assert_eq!(new_ids(&s), ["e"]);
}

#[test]
fn hidden_videos_do_not_hide_new_ones_at_the_end_of_a_playlist() {
    let info = |ids: &[&str], count: usize| {
        let entries: Vec<Value> = ids.iter().map(|id| entry(id)).collect();
        parse_listing(&json!({ "_type": "playlist", "entries": entries, "playlist_count": count }), 200).unwrap()
    };
    let mut s = sub("https://www.youtube.com/playlist?list=PL1", &["a", "b"], 200);
    s.merge(info(&["a", "b"], 5), 1.0);
    s.merge(info(&["a", "b", "c"], 6), 2.0);
    assert_eq!(new_ids(&s), ["c"]);
}

#[test]
fn automatic_downloads_have_brakes() {
    let mut s = sub(CHANNEL, &["a"], 60);
    s.auto = true;
    assert_eq!(s.merge(listing(&["c", "b", "a"], 60), 1.0), ["youtube:c", "youtube:b"]);

    // Too many at once.
    let many: Vec<String> = (0..AUTO_MAX + 1).map(|i| format!("n{i}")).chain(["a".to_string()]).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut s = sub(CHANNEL, &["a"], 60);
    s.auto = true;
    assert!(s.merge(listing(&many, 60), 1.0).is_empty());
    assert_eq!(s.new.len(), AUTO_MAX + 1);
    assert!(s.note.is_some());

    // Nothing known is left in the list: another catalogue?
    let mut s = sub(CHANNEL, &["a", "b"], 60);
    s.auto = true;
    assert!(s.merge(listing(&["x", "y"], 60), 1.0).is_empty());
    assert_eq!((s.new.len(), s.note.is_some()), (2, true));

    // Members-only videos wait for the user.
    let mut s = sub(CHANNEL, &["a"], 60);
    s.auto = true;
    let mut paid = entry("p");
    paid["availability"] = json!("subscriber_only");
    let info = json!({ "_type": "playlist", "entries": [paid, entry("b"), entry("a")] });
    assert_eq!(s.merge(parse_listing(&info, 60).unwrap(), 1.0), ["youtube:b"]);
    assert_eq!(new_ids(&s), ["p", "b"]);
}

#[test]
fn rules_sort_out_new_videos_and_can_be_changed() {
    let mut s = sub(CHANNEL, &["a"], 60);
    s.auto = true;
    s.set_rules(Rules { not_words: "title c".into(), ..Default::default() });
    assert_eq!(s.merge(listing(&["c", "b", "a"], 60), 1.0), ["youtube:b"]);
    assert_eq!((new_ids(&s), s.left_out.len()), (vec!["b"], 1));
    s.merge(listing(&["c", "b", "a"], 60), 2.0);
    assert_eq!((new_ids(&s), s.left_out.len()), (vec!["b"], 1), "left out once");
    s.set_rules(Rules { words: "TITLE C".into(), ..Default::default() });
    assert_eq!((new_ids(&s), s.left_out.len()), (vec!["c"], 1), "both looked at again");
    s.set_rules(Rules::default());
    assert_eq!((s.new.len(), s.left_out.len()), (2, 0));

    // The brakes count what is wanted only.
    let many: Vec<String> = (0..AUTO_MAX + 9).map(|i| format!("n{i}")).chain(["a".to_string()]).collect();
    let many: Vec<&str> = many.iter().map(String::as_str).collect();
    let mut s = sub(CHANNEL, &["a"], 60);
    s.auto = true;
    s.set_rules(Rules { words: "n20".into(), ..Default::default() });
    assert_eq!(s.merge(listing(&many, 60), 1.0), ["youtube:n20"]);
    assert_eq!(s.note, None);
}

#[test]
fn premieres_wait_until_they_are_videos() {
    let mut s = sub(CHANNEL, &["a"], 60);
    let mut soon = entry("s");
    soon["live_status"] = json!("is_upcoming");
    let info = json!({ "_type": "playlist", "entries": [soon, entry("a")] });
    s.merge(parse_listing(&info, 60).unwrap(), 1.0);
    assert_eq!((s.new.len(), s.waiting), (0, 1));
    s.merge(listing(&["s", "a"], 60), 2.0);
    assert_eq!((new_ids(&s), s.waiting), (vec!["s"], 0));
}

#[test]
fn reads_listings() {
    assert!(parse_listing(&json!({ "id": "x", "title": "One video" }), 60).is_err());
    let info = json!({ "_type": "playlist", "title": "Feed", "entries": [
        null,
        { "_type": "playlist", "entries": [entry("a"), entry("a")] },
        { "_type": "url", "ie_key": "YoutubeTab", "id": "PL1", "url": "https://www.youtube.com/playlist?list=PL1" },
        { "_type": "url", "ie_key": "Youtube", "id": "p", "title": "[Private video]", "url": "https://www.youtube.com/watch?v=p" },
        { "_type": "url", "url": "internal:thing", "title": "Not a link" },
        { "_type": "url_transparent", "title": "Pod 1", "url": "http://h/1.mp3?token=5#__youtubedl_smuggle=%7B%22force_videoid%22%3A+%22g1%22%7D" },
        { "_type": "url", "url": "http://h/2.mp3" },
    ]});
    let l = parse_listing(&info, 60).unwrap();
    let got: Vec<(&str, &str, &str)> = l.videos.iter().map(|v| (&*v.key, &*v.url, &*v.title)).collect();
    assert_eq!(got, [
        ("youtube:a", "https://www.youtube.com/watch?v=a", "Title a"),
        ("guid:g1", "http://h/1.mp3?token=5", "Pod 1"),
        ("url:h/2.mp3", "http://h/2.mp3", "http://h/2.mp3"),
    ]);
    assert_eq!((l.playlists, l.truncated), (1, false));
}

#[test]
fn channel_links() {
    let n = |u: &str| normalize(u).unwrap();
    assert_eq!(n("https://youtube.com/@Chan"), "https://www.youtube.com/@Chan/videos");
    assert_eq!(n("https://m.youtube.com/channel/UC1/featured?x=1"), "https://www.youtube.com/channel/UC1/videos");
    assert_eq!(n("https://www.youtube.com/@Chan/shorts"), "https://www.youtube.com/@Chan/shorts");
    assert_eq!(n("https://www.youtube.com/playlist?list=PL1"), "https://www.youtube.com/playlist?list=PL1");
    assert!(normalize("ftp://x").is_err());
    assert!(newest_first("https://www.youtube.com/@Chan/streams"));
    assert!(!newest_first("https://www.youtube.com/@Chan/videos?sort=da"));
    assert_eq!(limit("https://www.youtube.com/@Chan/videos"), CHANNEL_LIMIT);
    assert_eq!(limit("https://www.youtube.com/playlist?list=PL1"), YOUTUBE_LIST_LIMIT);
    assert_eq!(limit("https://example.com/feed"), OTHER_LIMIT);
}

#[test]
fn unreadable_file_is_kept() {
    let dir = std::env::temp_dir().join(format!("ytdlp-gui-broken-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("subscriptions.json");
    std::fs::write(&path, "[{\"id\": 1").unwrap();
    assert!(load(&path).is_empty());
    assert_eq!(std::fs::read_to_string(dir.join("subscriptions.broken.json")).unwrap(), "[{\"id\": 1");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn requests_from_the_ui() {
    let json = json!({ "url": CHANNEL, "output_dir": "/x", "preset": "720p", "mode": "advanced", "auto": true,
                       "container": "mkv", "playlist": true, "format_id": "22", "clip_start": "5" });
    let req: AddRequest = serde_json::from_value(json.clone()).unwrap();
    assert!(req.auto && req.opts.is_playlist());
    let mut s = sub(CHANNEL, &[], 60);
    let mut opts = req.opts;
    opts.output_dir = std::env::temp_dir().to_string_lossy().into_owned();
    s.set_opts(opts).unwrap();
    assert_eq!(options::describe(&s.opts), "720p · mkv", "nothing that belongs to one video stays");
    let update: UpdateRequest = serde_json::from_value(json!({ "preset": "audio", "opts": json })).unwrap();
    assert_eq!((update.preset, update.auto), (Some(Preset::Audio), None));
}

#[test]
fn check_arguments_stay_small() {
    let mut o = DownloadOptions { mode: options::Mode::Advanced, ..Default::default() };
    o.adv.extra_flags = "--no-flat-playlist --playlist-items 1:9999 --proxy socks5://h".into();
    let bins = Binaries { js_runtime: Some(("deno", "/d/deno".into())), ..Default::default() };
    let args = info_args(CHANNEL, false, &o, &bins).unwrap();
    assert!(args.windows(2).any(|w| w == ["--js-runtimes", "deno:/d/deno"]));
    let last = |flag: &str| args.iter().rposition(|a| a == flag).unwrap();
    assert!(last("--flat-playlist") > last("--no-flat-playlist"));
    assert_eq!(args[last("--playlist-items") + 1], "1:60");
    assert_eq!(args[args.len() - 2..], ["--", CHANNEL]);
}

#[test]
fn seen_list_is_capped_without_forgetting_the_current_listing() {
    let mut s = sub(CHANNEL, &["a"], 60);
    s.seen.extend((0..MAX_SEEN).map(|i| format!("youtube:old{i}")));
    s.merge(listing(&["b", "a"], 60), 1.0);
    assert_eq!(s.seen.len(), MAX_SEEN);
    assert!(s.seen.ends_with(&["youtube:b".into(), "youtube:a".into()]));
}

// --------------------------------------------------------------------------
// Accounts, with a script in place of yt-dlp that prints prepared answers
// --------------------------------------------------------------------------

#[test]
fn reads_a_bilibili_account_and_leaves_out_collections() {
    // What yt-dlp prints for an account whose uploads contain a hidden collection.
    let info = json!({ "_type": "playlist", "id": "7", "title": "7", "extractor_key": "BilibiliSpaceVideo", "entries": [
        { "_type": "url", "ie_key": "BiliBili", "id": "BV1", "url": "https://www.bilibili.com/video/BV1" },
        { "_type": "url", "ie_key": "BilibiliCollectionList", "id": "7_9", "url": "https://space.bilibili.com/7/lists/9?type=season" },
        { "_type": "url", "id": null, "title": "An album", "url": "https://a.bandcamp.com/album/x" },
    ]});
    let listing = parse_listing(&info, 60).unwrap();
    assert_eq!(listing.videos.iter().map(|v| v.key.as_str()).collect::<Vec<_>>(), ["bilibili:BV1"]);
    assert!(listing.videos[0].untitled());
    assert_eq!((listing.playlists, listing.playlist_url.as_deref()), (2, Some("https://space.bilibili.com/7/lists/9?type=season")));
}

#[test]
fn sites_that_list_the_newest_first() {
    for (url, first, count) in [
        ("https://space.bilibili.com/7/video", true, 60),
        ("https://www.tiktok.com/@a", true, 45),
        ("https://soundcloud.com/a/tracks", false, 200),
        ("https://space.bilibili.com/7/video?order=click", false, 60),
        ("https://example.com/list", false, 200),
    ] {
        assert_eq!((newest_first(url), limit(url)), (first, count), "{url}");
    }
}

#[test]
fn names_without_what_ytdlp_adds() {
    for (title, want) in [
        ("chan - All Videos sorted by Date", "chan"),
        ("DJ - Live (Tracks)", "DJ - Live"),
        ("Discography of artist", "artist"),
        ("Sorted by hand - Season 2", "Sorted by hand - Season 2"),
    ] {
        assert_eq!(tidy_title(title), want);
    }
}

#[test]
fn a_file_of_an_earlier_version_loads_and_reports_nothing_old() {
    let path = std::env::temp_dir().join(format!("ytdlp-gui-subs-old-{}.json", std::process::id()));
    let video = |key: &str| json!({ "key": key, "url": "https://space.bilibili.com/x", "title": key, "duration": null });
    let old = json!([{
        "id": "s", "url": "https://space.bilibili.com/7", "title": "7", "auto": true, "opts": { "url": "" },
        "seen": ["bilibili:BV2", "bilibili:BV1", "bilibilicollectionlist:7_9"],
        "new": [video("bilibilicollectionlist:7_9"), video("bilibili:BV2")],
    }]);
    std::fs::write(&path, old.to_string()).unwrap();
    let mut subs = load(&path);
    let _ = std::fs::remove_file(&path);
    let s = &mut subs[0];
    assert_eq!(s.new.iter().map(|v| v.key.as_str()).collect::<Vec<_>>(), ["bilibili:BV2"], "a list is not a video");
    let entries: Vec<Value> = ["BV2", "BV1", "BV0"]
        .iter()
        .map(|id| json!({ "ie_key": "BiliBili", "id": id, "url": format!("https://www.bilibili.com/video/{id}") }))
        .collect();
    let auto = s.merge(parse_listing(&json!({ "_type": "playlist", "entries": entries }), 60).unwrap(), 1.0);
    assert!(auto.is_empty() && s.new.len() == 1);
    assert!(s.nameless().is_some(), "the name is looked up later");
}

#[cfg(unix)]
mod accounts {
    use super::*;

    struct Rig {
        subs: Arc<Subscriptions>,
        queue: Arc<Queue>,
        dir: PathBuf,
        bins: Binaries,
    }

    fn rig(name: &str) -> Rig {
        let dir = std::env::temp_dir().join(format!("ytdlp-gui-accounts-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("yt-dlp");
        let d = dir.display();
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nfor url; do :; done\necho \"$*\" >> '{d}/log'\n\
                 f='{d}'/$(printf %s \"$url\" | tr -c 'A-Za-z0-9' _)\n\
                 [ -e \"$f.slow\" ] && sleep 30\n\
                 [ -e \"$f\" ] && exec cat \"$f\"\n\
                 cat \"$f.err\" >&2 || echo \"ERROR: no answer for $url\" >&2\nexit 1\n"
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bins = Binaries { ytdlp: Some(script), path_env: std::env::var_os("PATH").unwrap(), ..Default::default() };
        // The night never comes, so that queued downloads stay where they are.
        let night = crate::schedule::tests::window("01:00", "06:00");
        let noon = |w: crate::schedule::Window| w.gate(&chrono::DateTime::from_timestamp(12 * 3600, 0).unwrap());
        let queue = Queue::start(Box::new(|_, _| {}), None, Some(night), Box::new(noon));
        let subs = Subscriptions::new(queue.clone(), Arc::new(History::open(None)), Box::new(|_, _| {}), Box::new(|_| Err("no trash here".into())), None);
        Rig { subs, queue, dir, bins }
    }

    fn file(url: &str) -> String {
        url.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect()
    }

    impl Rig {
        fn answer(&self, url: &str, info: Value) {
            std::fs::write(self.dir.join(file(url)), info.to_string()).unwrap();
        }
        fn fail(&self, url: &str, error: &str) {
            let _ = std::fs::remove_file(self.dir.join(file(url)));
            std::fs::write(self.dir.join(file(url) + ".err"), format!("ERROR: {error}\n")).unwrap();
        }
        fn list(&self, account: &str, ids: &[&str]) {
            let entries: Vec<Value> = ids
                .iter()
                .map(|id| match id.strip_prefix("list") {
                    Some(n) => json!({ "_type": "url", "ie_key": "BilibiliCollectionList", "id": id,
                        "url": format!("https://space.bilibili.com/{account}/lists/{n}?type=season") }),
                    None => json!({ "_type": "url", "ie_key": "BiliBili", "id": id, "url": video(id) }),
                })
                .collect();
            let url = space(account);
            self.answer(&url, json!({ "_type": "playlist", "id": account, "title": account, "webpage_url": url,
                "extractor_key": "BilibiliSpaceVideo", "entries": entries }));
        }
        fn video(&self, id: &str, account: &str) {
            self.answer(&video(id), json!({ "_type": "video", "extractor_key": "BiliBili", "id": id, "title": format!("Title {id}"),
                "duration": 61.5, "uploader": format!("Name {account}"), "uploader_id": account, "webpage_url": video(id) }));
        }
        async fn follow(&self, url: &str, auto: bool) -> ApiResult<Value> {
            let opts = DownloadOptions {
                url: url.into(),
                output_dir: self.dir.join("out").to_string_lossy().into_owned(),
                ..Default::default()
            };
            self.subs.add(AddRequest { opts, auto }, &self.bins).await
        }
        async fn check(&self) -> Value {
            let _ = std::fs::remove_file(self.dir.join("log"));
            self.subs.check(None, self.bins.clone()).unwrap();
            until("the check", || self.subs.lock().cancel_check.is_none()).await;
            self.subs.snapshot()
        }
        /// The links yt-dlp was called with.
        fn asked(&self) -> Vec<String> {
            let log = std::fs::read_to_string(self.dir.join("log")).unwrap_or_default();
            log.lines().map(|l| l.rsplit(' ').next().unwrap().to_string()).collect()
        }
        fn queued(&self) -> Vec<(String, Value)> {
            let items = self.queue.snapshot()["items"].as_array().unwrap().clone();
            items.iter().map(|i| (i["url"].as_str().unwrap().to_string(), i["title"].clone())).collect()
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn space(account: &str) -> String {
        format!("https://space.bilibili.com/{account}/video")
    }
    fn video(id: &str) -> String {
        format!("https://www.bilibili.com/video/{id}")
    }
    fn run(test: impl std::future::Future<Output = ()>) {
        tauri::async_runtime::block_on(test)
    }

    #[test]
    fn follows_an_account_and_looks_up_only_what_is_new() {
        run(async {
            let r = rig("new");
            r.list("7", &["BV2", "list9", "BV1"]);
            r.video("BV2", "7");
            let sub = r.follow("https://m.bilibili.com/space/7?from=share", true).await.unwrap();
            assert_eq!((sub["title"].as_str(), sub["site"].as_str()), (Some("Name 7"), Some("Bilibili")));
            assert_eq!(sub["url"], space("7"));
            assert_eq!(sub["new"], json!([]));
            assert!(sub["note"].as_str().unwrap().contains("Left out 1 collection"), "{sub}");
            assert_eq!(r.asked(), [space("7"), video("BV2")]);

            r.list("7", &["BV4", "BV3", "list8", "BV2", "list9", "BV1"]);
            r.video("BV4", "7");
            r.fail(&video("BV3"), "[BiliBili] BV3: Unable to extract initial state");
            let result = r.check().await;
            assert_eq!(r.asked(), [space("7"), video("BV4"), video("BV3")]);
            assert_eq!((&result["check"]["found"], &result["check"]["queued"]), (&json!(2), &json!(2)));
            assert_eq!(r.queued(), [(video("BV3"), json!(video("BV3"))), (video("BV4"), json!("Title BV4"))], "no title is no obstacle");
            let result = r.check().await;
            assert_eq!((r.asked().len(), &result["check"]["found"]), (1, &json!(0)));
        });
    }

    #[test]
    fn a_video_or_short_link_leads_to_its_account() {
        run(async {
            let r = rig("link");
            r.list("7", &["BV1"]);
            r.video("BV1", "7");
            let sub = r.follow("https://m.bilibili.com/video/BV1?p=1", false).await;
            assert!(sub.is_err(), "no answer prepared for ?p=1");
            assert_eq!(r.follow(&video("BV1"), false).await.unwrap()["title"], "Name 7");
            for link in [video("BV1"), "https://space.bilibili.com/7/dynamic".into()] {
                assert!(r.follow(&link, false).await.unwrap_err().message.contains("Already following Name 7"), "{link}");
            }
            r.fail("https://b23.tv/x", "Unsupported URL: https://m.bilibili.com/space/8?a=b");
            r.list("8", &["BV8"]);
            let sub = r.follow("https://b23.tv/x", false).await.unwrap();
            assert_eq!((&sub["url"], &sub["title"]), (&json!(space("8")), &json!("Bilibili 8")), "nameless, but followed");

            r.answer("https://e.com/v", json!({ "_type": "video", "extractor_key": "Generic", "id": "v" }));
            assert!(r.follow("https://e.com/v", false).await.unwrap_err().message.contains("single video"));
            for (link, part) in [
                ("https://www.instagram.com/someone/", "Instagram cannot be followed"),
                ("https://x.com/someone", "X cannot be followed"),
                ("https://www.youtube.com/feed/subscriptions", "your own YouTube feed"),
            ] {
                assert!(r.follow(link, false).await.unwrap_err().message.contains(part), "{link}");
            }
        });
    }

    #[test]
    fn a_site_that_blocks_is_left_alone() {
        run(async {
            let r = rig("block");
            for (account, id) in [("1", "BVa"), ("2", "BVb")] {
                r.list(account, &[id]);
                r.video(id, account);
                r.follow(&space(account), false).await.unwrap();
            }
            let other = "https://example.com/list";
            r.answer(other, json!({ "_type": "playlist", "title": "Other", "entries": [entry("a")] }));
            r.follow(other, false).await.unwrap();
            r.fail(&space("1"), "[BilibiliSpaceVideo] 1: Request failed (-799): slow down; please report this issue on x");
            let result = r.check().await;
            assert_eq!(r.asked(), [space("1"), other.to_string()]);
            assert_eq!((&result["check"]["failed"], &result["check"]["unchecked"]), (&json!(1), &json!(1)));
            let error = |i: usize| result["items"][i]["error"].as_str().unwrap_or("").to_string();
            assert!(error(0).contains("(-799): slow down. Bilibili is") && error(0).contains("browser cookies"), "{}", error(0));
            assert!(error(1).starts_with("Not checked."), "{}", error(1));
            assert_eq!(error(2), "");
        });
    }

    #[test]
    fn a_length_the_list_lacks_is_looked_up_and_never_loses_a_video() {
        run(async {
            let r = rig("rules");
            r.list("1", &["BVa"]);
            r.video("BVa", "1");
            r.follow(&space("1"), true).await.unwrap();
            let id = r.subs.snapshot()["items"][0]["id"].as_str().unwrap().to_string();
            let rules = Rules { min_minutes: Some(1.0), max_minutes: Some(2.0), ..Default::default() };
            r.subs.update(&id, UpdateRequest { rules: Some(rules), ..Default::default() }).unwrap();
            r.list("1", &["BVd", "BVc", "BVb", "BVa"]);
            r.video("BVb", "1");
            r.answer(&video("BVc"), json!({ "extractor_key": "BiliBili", "id": "BVc", "title": "Long", "duration": 900 }));
            r.answer(&video("BVd"), json!({ "extractor_key": "BiliBili", "id": "BVd", "title": "No length" }));
            let result = r.check().await;
            assert_eq!(r.queued(), [(video("BVb"), json!("Title BVb"))]);
            let item = &result["items"][0];
            assert_eq!((item["new"].as_array().unwrap().len(), &item["new"][0]["unsure"]), (1, &json!(true)));
            assert_eq!((&item["left_out"], &item["left_out_titles"]), (&json!(1), &json!(["Long"])));
            assert!(item["note"].as_str().unwrap().contains("unknown"), "{item}");
            assert_eq!(result["check"]["found"], 2);
        });
    }

    #[test]
    fn a_changed_site_asks_for_an_update_until_a_check_works() {
        run(async {
            let r = rig("outdated");
            r.list("1", &["BVa"]);
            r.video("BVa", "1");
            r.follow(&space("1"), false).await.unwrap();
            let before = queue::now();
            r.fail(&space("1"), "[Bilibili] 1: Unable to extract x; please report this issue on x . Confirm you are on the latest version using  yt-dlp -U");
            let result = r.check().await;
            assert_eq!(result["items"][0]["outdated"], true, "{result}");
            assert!(result["items"][0]["failed"].as_f64().unwrap() >= before);
            r.fail(&space("1"), "[Bilibili] 1: HTTP Error 404: Not Found");
            assert_eq!(r.check().await["items"][0]["outdated"], false);
            r.list("1", &["BVa"]);
            let result = r.check().await;
            assert_eq!((&result["items"][0]["outdated"], &result["items"][0]["error"]), (&json!(false), &Value::Null));
        });
    }

    #[test]
    fn a_block_during_the_lookup_loses_no_video() {
        run(async {
            let r = rig("block-lookup");
            r.list("1", &["BVa"]);
            r.video("BVa", "1");
            r.follow(&space("1"), true).await.unwrap();
            r.list("1", &["BVc", "BVb", "BVa"]);
            r.fail(&video("BVc"), "[BiliBili] BVc: You have exceeded the rate limit. Try again later");
            r.check().await;
            assert_eq!(r.asked(), [space("1"), video("BVc")]);
            assert_eq!(r.queued().len(), 2);
        });
    }

    #[test]
    fn a_lookup_can_reveal_a_list_or_a_paid_video() {
        run(async {
            let r = rig("reveal");
            r.list("1", &["BVa"]);
            r.video("BVa", "1");
            r.follow(&space("1"), true).await.unwrap();
            r.list("1", &["BVc", "BVb", "BVa"]);
            r.answer(&video("BVc"), json!({ "_type": "playlist", "extractor_key": "SomeShow", "id": "x", "title": "All of it", "entries": [] }));
            r.fail(&video("BVb"), "[BiliBili] BVb: This is a supporter-only video: join");
            let result = r.check().await;
            assert_eq!(r.queued(), []);
            let new = result["items"][0]["new"].as_array().unwrap();
            assert_eq!((new.len(), &new[0]["key"], &new[0]["restricted"]), (1, &json!("bilibili:BVb"), &json!(true)));
            assert_eq!(result["check"]["found"], 1);
        });
    }

    #[test]
    fn cancelling_a_lookup_keeps_the_videos_for_review() {
        run(async {
            let r = rig("cancel");
            r.list("1", &["BVa"]);
            r.video("BVa", "1");
            r.follow(&space("1"), true).await.unwrap();
            r.list("1", &["BVb", "BVa"]);
            std::fs::write(r.dir.join(file(&video("BVb")) + ".slow"), "").unwrap();
            let _ = std::fs::remove_file(r.dir.join("log"));
            r.subs.check(None, r.bins.clone()).unwrap();
            until("the lookup", || r.asked().len() == 2).await;
            assert!(r.subs.cancel_check());
            until("the cancel", || r.subs.lock().cancel_check.is_none()).await;
            let result = r.subs.snapshot();
            assert_eq!(r.queued(), []);
            assert_eq!(result["items"][0]["new"][0]["key"], "bilibili:BVb");
            assert!(result["items"][0]["note"].as_str().unwrap().contains("cancelled"));
        });
    }

    #[test]
    fn one_youtube_channel_has_many_links() {
        run(async {
            let r = rig("youtube");
            let info = |url: &str| json!({ "_type": "playlist", "extractor_key": "YoutubeTab", "title": "Chan", "channel_id": "UC1",
                "webpage_url": url, "entries": [entry("a")] });
            for url in [CHANNEL, "https://www.youtube.com/channel/UC1/videos", "https://www.youtube.com/@chan/shorts"] {
                r.answer(url, info(url));
            }
            r.follow(CHANNEL, false).await.unwrap();
            assert!(r.follow("https://www.youtube.com/channel/UC1", false).await.unwrap_err().message.contains("Already following"));
            r.follow("https://www.youtube.com/@chan/shorts", false).await.unwrap();
        });
    }
}

// --------------------------------------------------------------------------
// The whole path with a real yt-dlp against a local feed
// --------------------------------------------------------------------------

pub fn serve(root: PathBuf) -> u16 {
    use std::io::{BufRead, BufReader, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for mut stream in server.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || {
                let mut line = String::new();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let _ = reader.read_line(&mut line);
                let head = line.starts_with("HEAD");
                let path = line.split(' ').nth(1).unwrap_or("/").trim_start_matches('/').to_string();
                while line.trim() != "" {
                    line.clear();
                    let _ = reader.read_line(&mut line);
                }
                if path == "slow.xml" {
                    std::thread::sleep(Duration::from_secs(60));
                }
                let kind = match path.rsplit('.').next() {
                    Some("xml") => "text/xml",
                    Some("mpd") => "application/dash+xml",
                    _ => "video/mp4",
                };
                let _ = match std::fs::read(root.join(&path)) {
                    Ok(body) => {
                        let _ = write!(stream, "HTTP/1.0 200 OK\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n", body.len());
                        if head { Ok(()) } else { stream.write_all(&body) }
                    }
                    Err(_) => stream.write_all(b"HTTP/1.0 404 Not Found\r\nContent-Length: 0\r\n\r\n"),
                };
            });
        }
    });
    port
}

fn write_feed(root: &Path, port: u16, name: &str, ids: &[u32]) {
    let items: String = ids
        .iter()
        .map(|i| format!("<item><title>{name} {i}</title><guid>{name}-{i}</guid><enclosure url=\"http://127.0.0.1:{port}/{name}{i}.mp4\"/></item>"))
        .collect();
    let xml = format!("<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Feed {name}</title>{items}</channel></rss>");
    std::fs::write(root.join(format!("{name}.xml")), xml).unwrap();
}

#[test]
fn automatic_downloads_wait_for_the_night() {
    tauri::async_runtime::block_on(async {
        let night = crate::schedule::tests::window("01:00", "06:00");
        let noon = |w: crate::schedule::Window| w.gate(&chrono::DateTime::from_timestamp(12 * 3600, 0).unwrap());
        let queue = Queue::start(Box::new(|_, _| {}), None, Some(night), Box::new(noon));
        let subs = Subscriptions::new(queue.clone(), Arc::new(History::open(None)), Box::new(|_, _| {}), Box::new(|_| Err("no trash here".into())), None);
        let mut s = sub(CHANNEL, &["a"], 60);
        s.auto = true;
        s.opts.output_dir = std::env::temp_dir().to_string_lossy().into_owned();
        subs.lock().subs.push(s);
        let (found, auto) = subs.apply("s", listing(&["b", "a"], 60));
        assert_eq!((found, subs.start("s", &auto, &Binaries::default())), (1, 1));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(queue.snapshot()["items"][0]["status"], "queued");
    });
}

async fn until(what: &str, done: impl Fn() -> bool) {
    for _ in 0..600 {
        if done() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("timed out waiting for: {what}");
}

/// Needs yt-dlp and ffmpeg on PATH: `cargo test -- --ignored`.
#[test]
#[ignore = "runs the installed yt-dlp and ffmpeg against a local server"]
fn real_ytdlp_checks_and_downloads() {
    tauri::async_runtime::block_on(async {
        let tmp = std::env::temp_dir().join(format!("ytdlp-gui-subs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let (web, conf) = (tmp.join("web"), tmp.join("conf"));
        std::fs::create_dir_all(&web).unwrap();
        let clip = web.join("a1.mp4");
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "testsrc=s=160x90:d=1", "-f", "lavfi", "-i", "sine=d=1", "-shortest"])
            .arg(&clip)
            .status();
        assert!(made.unwrap().success());
        for name in ["a2", "a3", "a4", "b1", "b2"] {
            std::fs::copy(&clip, web.join(format!("{name}.mp4"))).unwrap();
        }
        let port = serve(web.clone());
        write_feed(&web, port, "a", &[1]);
        write_feed(&web, port, "b", &[1]);
        write_feed(&web, port, "slow", &[1]);

        let bins = binaries::get(false).await;
        let history = Arc::new(History::open(Some(conf.join("history.jsonl"))));
        let recorder = history.clone();
        let queue = Queue::start(
            Box::new(move |event, payload| {
                if event == "queue:done" {
                    recorder.record(serde_json::from_value(payload["record"].clone()).unwrap());
                }
            }),
            None,
            None,
            Box::new(|window| window.gate(&chrono::Local::now())),
        );
        let store = conf.join("subscriptions.json");
        let open = || Subscriptions::new(queue.clone(), history.clone(), Box::new(|_, _| {}), Box::new(|_| Err("no trash here".into())), Some(store.clone()));
        let subs = open();
        let request = |name: &str, auto: bool| AddRequest {
            opts: DownloadOptions {
                url: format!("http://127.0.0.1:{port}/{name}"),
                output_dir: tmp.join(format!("out-{name}")).to_string_lossy().into_owned(),
                ..Default::default()
            },
            auto,
        };
        let queued = || queue.snapshot()["items"].as_array().unwrap().len();
        let checked = |s: &Arc<Subscriptions>| s.lock().cancel_check.is_none();

        // Subscribing downloads nothing, and refuses what is not a list.
        let a = subs.add(request("a.xml", false), &bins).await.unwrap();
        let b = subs.add(request("b.xml", true), &bins).await.unwrap();
        assert_eq!((a["title"].as_str(), a["new"].as_array().unwrap().len()), (Some("Feed a"), 0));
        assert!(subs.add(request("a.xml", false), &bins).await.unwrap_err().message.contains("Already following"));
        assert!(subs.add(request("a1.mp4", false), &bins).await.unwrap_err().message.contains("single video"));
        assert!(subs.add(request("none.xml", false), &bins).await.is_err());
        let (a, b) = (a["id"].as_str().unwrap().to_string(), b["id"].as_str().unwrap().to_string());

        // A broken subscription in front does not stop the others.
        let mut broken = subs.lock().subs[0].clone();
        broken.id = "broken".into();
        broken.url = format!("http://127.0.0.1:{port}/gone.xml");
        subs.lock().subs.insert(0, broken);
        write_feed(&web, port, "a", &[4, 3, 2, 1]);
        write_feed(&web, port, "b", &[2, 1]);
        subs.check(None, bins.clone()).unwrap();
        assert!(subs.check(None, bins.clone()).is_err(), "one check at a time");
        until("the check", || checked(&subs)).await;
        let result = subs.snapshot();
        assert_eq!(result["check"]["failed"], 1, "{result}");
        assert_eq!(result["check"]["queued"], 1);
        assert!(result["items"][0]["error"].is_string());
        assert_eq!(result["items"][1]["new"].as_array().unwrap().len(), 3, "for review");
        assert_eq!(result["items"][2]["new"].as_array().unwrap().len(), 0, "downloaded automatically");
        assert_eq!(queued(), 1);
        subs.remove("broken").unwrap();

        // Restart: nothing is forgotten. Queue one, skip the rest, undo that.
        let subs = open();
        let new: Vec<String> = subs.lock().find(&a).unwrap().new.iter().map(|v| v.key.clone()).collect();
        assert_eq!(new, ["guid:a-4", "guid:a-3", "guid:a-2"]);
        assert_eq!(subs.enqueue(&a, &new[..1], &bins).unwrap().0, 1);
        assert_eq!(subs.enqueue(&a, &new[..1], &bins).unwrap().0, 0, "a second click queues nothing");
        subs.skip(&a, &new).unwrap();
        assert!(subs.lock().find(&a).unwrap().new.is_empty());
        subs.undo().unwrap();
        assert_eq!(subs.lock().find(&a).unwrap().new.len(), 2);
        until("the downloads", || history.list("", 0, 9)["total"] == 2).await;
        for (dir, file) in [("out-a.xml", "a4 [a4].mp4"), ("out-b.xml", "b2 [b2].mp4")] {
            assert_eq!(std::fs::read(tmp.join(dir).join(file)).unwrap(), std::fs::read(&clip).unwrap(), "{file}");
        }
        assert_eq!(std::fs::read_dir(tmp.join("out-a.xml")).unwrap().count(), 1);

        // Checking again finds nothing.
        subs.check(Some(vec![a.clone(), b]), bins.clone()).unwrap();
        until("the second check", || checked(&subs)).await;
        assert_eq!((&subs.snapshot()["check"]["found"], queued()), (&json!(0), 2));

        // Cancelling stops yt-dlp promptly and changes nothing.
        subs.lock().find(&a).unwrap().url = format!("http://127.0.0.1:{port}/slow.xml");
        subs.check(None, bins.clone()).unwrap();
        until("yt-dlp to start", || !subs.pids.lock().unwrap().is_empty()).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        let started = std::time::Instant::now();
        assert!(subs.cancel_check());
        until("the cancel", || checked(&subs)).await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(subs.snapshot()["check"]["cancelled"], true);
        assert!(subs.pids.lock().unwrap().is_empty());
        assert_eq!(subs.lock().find(&a).unwrap().error, None);
        let _ = std::fs::remove_dir_all(&tmp);
    });
}

#[test]
fn a_restored_backup_brings_no_old_videos_and_changes_nobody() {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let _entered = runtime.enter();
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("accounts.json");
    let manager = |name: &str| {
        let queue = Queue::start(Box::new(|_, _| {}), None, None, Box::new(|w| w.gate(&chrono::Local::now())));
        let store = Some(tmp.path().join(format!("{name}.json")));
        Subscriptions::new(queue, Arc::new(History::open(None)), Box::new(|_, _| {}), Box::new(|_| Err("no trash here".into())), store)
    };
    let old = manager("old");
    let mut a = sub(CHANNEL, &["c", "b", "a"], 3);
    a.merge(listing(&["d", "c", "b"], 3), 1.0);
    a.auto = true;
    a.account = Some("youtube:UC1".into());
    a.set_rules(Rules { not_words: "c,zzz".into(), max_minutes: Some(30.0), ..Default::default() });
    a.left_out = vec![Video { title: "zzz".into(), ..a.new[0].clone() }];
    let mut b = sub("https://www.youtube.com/playlist?list=PL1", &["x"], 200);
    b.id = "b".into();
    b.opts.preset = Preset::P720;
    old.lock().subs = vec![a, b];
    assert_eq!(old.back_up(&file).unwrap(), 2);

    let new = manager("new");
    let mut mine = sub("https://www.youtube.com/channel/UC1/videos", &["z"], 60);
    mine.account = Some("youtube:UC1".into());
    mine.title = "Mine".into();
    new.lock().subs = vec![mine];
    let mut current = DownloadOptions { output_dir: tmp.path().to_string_lossy().into_owned(), ..Default::default() };
    current.cookies_browser = options::CookieBrowser::Firefox;
    assert_eq!(new.restore(&file, &current).unwrap(), (1, 1), "one channel under two links is one");
    assert_eq!(new.restore(&file, &current).unwrap(), (0, 2));
    {
        let g = new.lock();
        assert_eq!((g.subs[0].title.as_str(), g.subs[0].seen.len()), ("Mine", 1));
        let o = &g.subs[1].opts;
        assert_eq!((o.preset, o.cookies_browser, &o.output_dir), (Preset::P720, options::CookieBrowser::Firefox, &current.output_dir));
    }

    // Into an empty app: what waited still waits, and only later videos are new.
    let empty = manager("empty");
    assert_eq!(empty.restore(&file, &current).unwrap(), (2, 0));
    let mut a = empty.lock().subs[0].clone();
    assert_eq!((new_ids(&a), a.auto), (vec!["d"], true));
    assert_eq!((a.rules.not_words.as_str(), a.rules.max_minutes, a.left_out.len()), ("c,zzz", Some(30.0), 1));
    assert_eq!(a.merge(listing(&["e", "d", "c"], 3), 2.0), ["youtube:e"]);
    assert_eq!(new_ids(&a), ["e", "d"]);
    assert_eq!(load(&tmp.path().join("empty.json")).len(), 2, "saved");
}

/// Needs yt-dlp, ffmpeg and ffprobe on PATH: `cargo test -- --ignored`.
#[test]
#[ignore = "runs the installed yt-dlp and ffmpeg against a local server"]
fn real_ytdlp_saves_an_album() {
    tauri::async_runtime::block_on(async {
        let tmp = tempfile::tempdir().unwrap();
        let web = tmp.path().join("web");
        std::fs::create_dir_all(&web).unwrap();
        let made = std::process::Command::new("ffmpeg")
            .args(["-v", "error", "-f", "lavfi", "-i", "sine=d=1", "-c:a", "aac"])
            .arg(web.join("one.m4a"))
            .status();
        assert!(made.unwrap().success());
        std::fs::copy(web.join("one.m4a"), web.join("two.m4a")).unwrap();
        let port = serve(web.clone());
        let item = |title: &str, file: &str| format!("<item><title>{title}</title><guid>{file}</guid><enclosure url=\"http://127.0.0.1:{port}/{file}.m4a\"/></item>");
        let feed = format!(
            "<?xml version=\"1.0\"?><rss version=\"2.0\"><channel><title>Album - Best/of</title>{}{}</channel></rss>",
            item("The Foos - One", "one"),
            item("The Foos – Two", "two")
        );
        std::fs::write(web.join("album.xml"), feed).unwrap();
        let bins = binaries::get(false).await;
        let queue = Queue::start(Box::new(|_, _| {}), None, None, Box::new(|w| w.gate(&chrono::Local::now())));
        let out = tmp.path().join("out");
        let get = |file: &str| DownloadOptions {
            url: format!("http://127.0.0.1:{port}/{file}"),
            output_dir: out.to_string_lossy().into_owned(),
            preset: Preset::Music,
            ..Default::default()
        };
        let looked_up = metadata::fetch(&get("album.xml"), &bins).await.unwrap();
        assert_eq!((&looked_up["is_playlist"], &looked_up["entry_count"]), (&json!(true), &json!(2)));
        queue.add(get("album.xml"), None, None, &bins).unwrap();
        queue.add(get("one.m4a"), None, None, &bins).unwrap();
        let done = || queue.snapshot()["items"].as_array().unwrap().iter().all(|i| ["completed", "failed"].contains(&i["status"].as_str().unwrap()));
        until("the album", done).await;
        let items = queue.snapshot()["items"].clone();
        let files: Vec<&str> = items[0]["filepaths"].as_array().unwrap().iter().map(|f| f.as_str().unwrap()).collect();
        let folder = out.join("The Foos").join("Best⧸of");
        assert_eq!(files, [folder.join("01 - One.mp3").to_str().unwrap(), folder.join("02 - Two.mp3").to_str().unwrap()], "{items}");
        assert_eq!(items[1]["filepaths"], json!([out.join("Unknown artist").join("one.mp3")]), "{items}");
        let tags = std::process::Command::new("ffprobe").args(["-v", "error", "-show_entries", "format_tags", "-of", "json", files[1]]).output();
        let tags: Value = serde_json::from_slice(&tags.unwrap().stdout).unwrap();
        let tags = &tags["format"]["tags"];
        for (key, value) in [("title", "Two"), ("artist", "The Foos"), ("album", "Best/of"), ("album_artist", "The Foos"), ("track", "2")] {
            assert_eq!(tags[key], value, "{key}: {tags}");
        }
    });
}

// --------------------------------------------------------------------------
// The storage limit
// --------------------------------------------------------------------------

mod storage {
    use super::*;
    use crate::history::Record;

    const MB: usize = 1024 * 1024;

    struct Rig {
        subs: Arc<Subscriptions>,
        history: Arc<History>,
        events: Arc<Mutex<Vec<(String, Value)>>>,
        tmp: tempfile::TempDir,
    }

    /// The "trash" is a folder; a file called "stuck…" cannot go there.
    fn rig(limit_mb: f64) -> Rig {
        let tmp = tempfile::tempdir().unwrap();
        let bin = tmp.path().join("trash");
        std::fs::create_dir(&bin).unwrap();
        let history = Arc::new(History::open(None));
        let events = Arc::new(Mutex::new(Vec::new()));
        let log = events.clone();
        let queue = Queue::start(Box::new(|_, _| {}), None, None, Box::new(|w| w.gate(&chrono::Local::now())));
        let subs = Subscriptions::new(
            queue,
            history.clone(),
            Box::new(move |event, payload| log.lock().unwrap().push((event.to_string(), payload))),
            Box::new(move |file| {
                let name = file.file_name().unwrap();
                if name.to_string_lossy().starts_with("stuck") {
                    return Err("no trash on this drive".into());
                }
                std::fs::rename(file, bin.join(name)).map_err(|err| err.to_string())
            }),
            None,
        );
        let mut s = sub(CHANNEL, &[], 60);
        s.limit_gb = limit_mb / 1024.0;
        s.opts.output_dir = tmp.path().to_string_lossy().into_owned();
        subs.lock().subs.push(s);
        Rig { subs, history, events, tmp }
    }

    impl Rig {
        fn download(&self, name: &str, mb: usize, followed: Option<&str>) {
            let file = self.tmp.path().join(name);
            std::fs::write(&file, vec![0; mb * MB]).unwrap();
            self.history.record(Record {
                id: name.into(),
                title: name.into(),
                finished: queue::now(),
                output_dir: String::new(),
                files: vec![file.to_string_lossy().into_owned()],
                videos: Vec::new(),
                partial: false,
                account: None,
                followed: followed.map(str::to_string),
                trashed: false,
                opts: DownloadOptions { url: format!("https://e.com/{name}"), ..Default::default() },
            });
        }
        fn files(&self, dir: &str) -> Vec<String> {
            let all = std::fs::read_dir(self.tmp.path().join(dir)).unwrap().flatten().filter(|e| e.path().is_file());
            let mut names: Vec<String> = all.map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            names.sort();
            names
        }
        fn note(&self) -> Option<String> {
            self.subs.lock().subs[0].note.clone()
        }
    }

    #[test]
    fn the_oldest_videos_go_to_the_trash_until_the_rest_fits() {
        let r = rig(3.0);
        r.download("0-hand", 2, None);
        r.download("0-other", 2, Some("other"));
        for name in ["1", "2", "3", "4"] {
            r.download(name, 1, Some("s"));
        }
        r.download("5", 1, Some("s"));
        r.subs.tidy("s");
        assert_eq!(r.files("trash"), ["1", "2"]);
        assert_eq!(r.files("."), ["0-hand", "0-other", "3", "4", "5"]);
        let event = r.events.lock().unwrap().iter().find(|(e, _)| e == "subs:trashed").unwrap().1.clone();
        assert_eq!((&event["title"], &event["count"], &event["bytes"]), (&json!("Chan"), &json!(2), &json!(2 * MB)));
        assert_eq!(r.subs.snapshot()["items"][0]["used"], json!(3 * MB));
        assert_eq!(r.note(), None);
        r.subs.tidy("s");
        assert_eq!(r.files("trash").len(), 2, "exactly at the limit is fine");
    }

    #[test]
    fn without_a_limit_nothing_is_touched() {
        let r = rig(0.0);
        r.download("1", 1, Some("s"));
        r.download("2", 1, Some("s"));
        r.subs.tidy("s");
        r.subs.tidy("gone");
        assert!(r.files("trash").is_empty());
        assert_eq!(r.subs.snapshot()["items"][0]["used"], Value::Null);
    }

    #[test]
    fn the_newest_video_always_stays() {
        let r = rig(1.0);
        r.download("1", 1, Some("s"));
        r.download("2", 3, Some("s"));
        r.subs.tidy("s");
        assert_eq!((r.files("trash"), r.files(".")), (vec!["1".to_string()], vec!["2".to_string()]));
    }

    #[test]
    fn a_file_the_trash_refuses_stays_and_the_user_is_told() {
        let r = rig(1.0);
        r.download("stuck", 1, Some("s"));
        r.download("2", 1, Some("s"));
        r.download("3", 1, Some("s"));
        r.subs.tidy("s");
        r.subs.tidy("s");
        assert_eq!(r.files("."), ["2", "3", "stuck"], "no younger one goes in its place");
        assert_eq!(r.note().unwrap().matches("no trash on this drive").count(), 1, "said once");
        assert!(r.events.lock().unwrap().iter().all(|(e, _)| e != "subs:trashed"));
    }

    #[test]
    fn the_limit_is_changed_like_the_other_settings() {
        let r = rig(0.0);
        let set = |json: Value| r.subs.update("s", serde_json::from_value(json).unwrap()).unwrap()["limit_gb"].clone();
        r.download("1", 1, Some("s"));
        r.download("2", 1, Some("s"));
        assert_eq!(set(json!({ "limit_gb": 0.0001 })), 0.0001);
        assert_eq!(r.files("."), ["1", "2"], "a slip can still be corrected: only the next download applies it");
        assert_eq!(set(json!({ "auto": true })), 0.0001);
        assert_eq!(set(json!({ "limit_gb": -5 })), 0.0);
    }

    #[test]
    fn a_backup_keeps_the_limit() {
        let r = rig(2048.0);
        let file = r.tmp.path().join("backup.json");
        r.subs.back_up(&file).unwrap();
        let other = rig(0.0);
        other.subs.lock().subs.clear();
        let opts = DownloadOptions { output_dir: other.tmp.path().to_string_lossy().into_owned(), ..Default::default() };
        other.subs.restore(&file, &opts).unwrap();
        assert_eq!(other.subs.lock().subs[0].limit_gb, 2.0);
    }
}
