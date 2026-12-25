//! The chosen codec: what a finished file must look like, and the conversion
//! when the site had no such version.
//!
//! The formats are sorted so that yt-dlp takes a stream in the chosen codec if
//! there is one in the best resolution the quality allows. What it saved is
//! then looked at with ffprobe, and only a file that differs is converted. The
//! result is written next to it under another name, checked, and only then takes
//! its place, so a failure costs nothing but time.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;

use crate::binaries::{self, Binaries};
use crate::error::{ApiError, ApiResult};
use crate::options::{AudioCodec, Container, VideoCodec};

/// What the file must have. Auto leaves things as they are.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub video: VideoCodec,
    pub audio: AudioCodec,
    pub container: Container,
}

impl VideoCodec {
    /// As in file names and lists.
    pub fn label(self) -> &'static str {
        match self {
            VideoCodec::Auto => "",
            VideoCodec::H264 => "H.264",
            VideoCodec::H265 => "H.265",
            VideoCodec::Vp9 => "VP9",
            VideoCodec::Av1 => "AV1",
        }
    }

    /// ffprobe's name.
    fn probed(self) -> &'static str {
        match self {
            VideoCodec::H265 => "hevc",
            other => other.as_str(),
        }
    }

    /// Encoders in order of preference.
    fn encoders(self) -> &'static [&'static str] {
        match self {
            VideoCodec::Auto => &[],
            VideoCodec::H264 => &["libx264"],
            VideoCodec::H265 => &["libx265"],
            VideoCodec::Vp9 => &["libvpx-vp9"],
            VideoCodec::Av1 => &["libsvtav1", "libaom-av1"],
        }
    }
}

impl AudioCodec {
    pub fn label(self) -> &'static str {
        match self {
            AudioCodec::Auto => "",
            AudioCodec::Aac => "AAC",
            AudioCodec::Opus => "Opus",
            AudioCodec::Mp3 => "MP3",
            AudioCodec::Flac => "FLAC",
        }
    }

    fn encoder(self) -> &'static [&'static str] {
        match self {
            AudioCodec::Auto => &[],
            AudioCodec::Aac => &["aac"],
            AudioCodec::Opus => &["libopus"],
            AudioCodec::Mp3 => &["libmp3lame"],
            AudioCodec::Flac => &["flac"],
        }
    }
}

/// Whether players can expect these codecs in this container.
fn fits(container: Container, video: VideoCodec, audio: AudioCodec) -> bool {
    match container {
        Container::Mp4 => video != VideoCodec::Vp9 && audio != AudioCodec::Flac,
        Container::Webm => {
            !matches!(video, VideoCodec::H264 | VideoCodec::H265) && matches!(audio, AudioCodec::Auto | AudioCodec::Opus)
        }
        Container::Mkv | Container::Auto => true,
    }
}

impl Target {
    /// The chosen codecs in the chosen container, or in the nearest one that
    /// can hold them.
    pub fn new(video: VideoCodec, audio: AudioCodec, chosen: Container) -> Self {
        let first = match chosen {
            Container::Auto if video == VideoCodec::Vp9 => Container::Webm,
            Container::Auto if video != VideoCodec::Auto => Container::Mp4,
            other => other,
        };
        let container = [first, Container::Mp4, Container::Webm, Container::Mkv]
            .into_iter()
            .find(|c| fits(*c, video, audio) && (*c == first || video != VideoCodec::Auto || *c == Container::Mkv))
            .unwrap_or(Container::Mkv);
        Self { video, audio, container }
    }

    /// `--merge-output-format`: where the downloaded streams go. They may be of
    /// another codec, which webm would refuse.
    pub fn merge_format(&self) -> Option<&'static str> {
        match self.container {
            Container::Auto => None,
            Container::Webm => Some("webm/mkv"),
            other => Some(other.as_str()),
        }
    }

    /// `-S`: what yt-dlp looks at first anyway, down to the resolution, and only
    /// then the codec, so that no smaller picture is taken for its sake. Without
    /// a chosen audio codec, one that suits the container.
    pub fn sort(&self) -> String {
        let video = match self.video {
            VideoCodec::Auto => "fps,hdr:12,vcodec".to_string(),
            VideoCodec::Av1 => "vcodec:av01".to_string(),
            other => format!("vcodec:{}", other.as_str()),
        };
        let audio = match (self.audio, self.container) {
            (AudioCodec::Auto, Container::Webm) => "opus",
            (AudioCodec::Auto, _) => "aac",
            (other, _) => other.as_str(),
        };
        format!("lang,quality,res,{video},acodec:{audio}")
    }

    /// "H.264", "H.264 AAC": files in another codec get another name, or yt-dlp
    /// would take the earlier one for this one.
    pub fn label(&self) -> String {
        format!("{} {}", self.video.label(), self.audio.label()).trim().to_string()
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
struct Stream {
    index: u64,
    codec: String,
}

/// What ffprobe says about a file.
#[derive(Debug, Clone, Default, PartialEq)]
struct Probe {
    video: Option<Stream>,
    ten_bit: bool,
    odd_size: bool,
    audio: Vec<Stream>,
    subtitles: Vec<Stream>,
    /// Embedded pictures.
    covers: Vec<Stream>,
    duration: Option<f64>,
}

impl Probe {
    fn parse(info: &Value) -> Self {
        let mut p = Probe { duration: info["format"]["duration"].as_str().and_then(|d| d.parse().ok()), ..Default::default() };
        for s in info["streams"].as_array().into_iter().flatten() {
            let stream =
                Stream { index: s["index"].as_u64().unwrap_or(0), codec: s["codec_name"].as_str().unwrap_or("").to_string() };
            match s["codec_type"].as_str() {
                Some("video") if s["disposition"]["attached_pic"] == 1 => p.covers.push(stream),
                Some("video") if p.video.is_none() => {
                    p.ten_bit = s["pix_fmt"].as_str().is_some_and(|f| f.contains("10") || f.contains("12"));
                    p.odd_size = ["width", "height"].iter().any(|k| s[*k].as_u64().unwrap_or(0) % 2 == 1);
                    p.video = Some(stream);
                }
                Some("audio") => p.audio.push(stream),
                Some("subtitle") => p.subtitles.push(stream),
                _ => {}
            }
        }
        p
    }

    async fn of(path: &Path, bins: &Binaries) -> ApiResult<Self> {
        let failed = || ApiError::new("ffprobe could not read the downloaded file");
        let mut cmd = binaries::command(bins.ffprobe.as_ref().ok_or_else(no_ffmpeg)?, bins);
        cmd.args(["-v", "error", "-show_streams", "-show_format", "-of", "json", "-i"]).arg(input(path));
        cmd.stdin(Stdio::null()).kill_on_drop(true);
        let out = tokio::time::timeout(Duration::from_secs(60), cmd.output()).await;
        let out = out.map_err(|_| failed())?.map_err(|_| failed())?;
        Ok(Self::parse(&serde_json::from_slice(&out.stdout).map_err(|_| failed())?))
    }
}

fn no_ffmpeg() -> ApiError {
    ApiError::new("Converting needs ffmpeg and ffprobe")
}

/// `file:` keeps ffmpeg from reading a name such as "a:b.mp4" as a protocol.
fn input(path: &Path) -> std::ffi::OsString {
    let mut s = std::ffi::OsString::from("file:");
    s.push(path);
    s
}

/// The steps for one file: what is encoded, the rest being copied.
#[derive(Debug, Clone, PartialEq)]
struct Plan {
    video: VideoCodec,
    audio: AudioCodec,
    container: Container,
}

/// None if the file is as wanted, or has no video at all.
fn plan(p: &Probe, target: &Target, path: &Path) -> Option<Plan> {
    let video = p.video.as_ref()?;
    let ext = path.extension().unwrap_or_default().to_string_lossy().to_lowercase();
    let now = Container::ALL.iter().copied().find(|c| c.as_str() == ext);
    let container = match target.container {
        // Any will do, if it can hold what is chosen.
        Container::Auto => now.filter(|c| fits(*c, target.video, target.audio)).unwrap_or(Container::Mkv),
        other => other,
    };
    let differs = |want: AudioCodec| p.audio.iter().any(|a| a.codec != want.as_str());
    let fitting: Option<&[&str]> = match container {
        Container::Webm => Some(&["opus", "vorbis"]),
        Container::Mp4 => Some(&["aac", "mp3", "ac3", "eac3", "opus", "flac", "alac"]),
        _ => None,
    };
    let audio = if target.audio != AudioCodec::Auto {
        Some(target.audio).filter(|a| differs(*a))
    } else if fitting.is_some_and(|f| p.audio.iter().any(|a| !f.contains(&a.codec.as_str()))) {
        Some(if container == Container::Webm { AudioCodec::Opus } else { AudioCodec::Aac })
    } else {
        None
    };
    let encode = target.video != VideoCodec::Auto && video.codec != target.video.probed();
    if !encode && audio.is_none() && now == Some(container) {
        return None;
    }
    Some(Plan {
        video: if encode { target.video } else { VideoCodec::Auto },
        audio: audio.unwrap_or_default(),
        container,
    })
}

/// ffmpeg's arguments. The quality settings aim at no visible loss; the speed
/// settings at a wait that is bearable.
fn arguments(
    from: &Path,
    to: &Path,
    p: &Probe,
    plan: &Plan,
    encoders: &[String],
    cover: Option<&Path>,
) -> ApiResult<Vec<std::ffi::OsString>> {
    let encoder = |all: &'static [&'static str], label: &str| {
        let found = all.iter().find(|e| encoders.iter().any(|have| have == *e)).copied();
        found.ok_or_else(|| ApiError::new(format!("The installed ffmpeg cannot write {label}")))
    };
    let mut args: Vec<String> = Vec::new();
    let mut add = |more: &[&str]| args.extend(more.iter().map(|s| s.to_string()));

    let same = from.extension() == to.extension();
    let picture = |s: &&Stream| matches!(s.codec.as_str(), "dvd_subtitle" | "hdmv_pgs_subtitle" | "dvb_subtitle");
    let subtitles: Vec<&Stream> = p.subtitles.iter().filter(|s| plan.container == Container::Mkv || !picture(s)).collect();
    let covers: &[Stream] = if plan.container == Container::Mp4 { &p.covers } else { &[] };
    for s in p.video.iter().chain(&p.audio).chain(subtitles.iter().copied()).chain(covers) {
        add(&["-map", &format!("0:{}", s.index)]);
    }
    add(&["-c", "copy"]);
    for i in 0..covers.len() {
        add(&[&format!("-disposition:v:{}", i + 1), "attached_pic"]);
    }
    if !same && !subtitles.is_empty() {
        let codec = match plan.container {
            Container::Mp4 => "mov_text",
            Container::Webm => "webvtt",
            _ if subtitles.iter().any(|s| s.codec == "mov_text") => "srt",
            _ => "copy",
        };
        add(&["-c:s", codec]);
    }

    if plan.video != VideoCodec::Auto {
        let name = encoder(plan.video.encoders(), plan.video.label())?;
        add(&["-c:v:0", name]);
        add(match name {
            "libx264" => &["-preset:v:0", "fast", "-crf:v:0", "19"],
            "libx265" => &["-preset:v:0", "fast", "-crf:v:0", "22", "-x265-params:v:0", "log-level=error"],
            "libvpx-vp9" => &["-deadline:v:0", "good", "-cpu-used:v:0", "4", "-row-mt:v:0", "1", "-crf:v:0", "30", "-b:v:0", "0"],
            "libsvtav1" => &["-preset:v:0", "8", "-crf:v:0", "28"],
            _ => &["-cpu-used:v:0", "6", "-row-mt:v:0", "1", "-crf:v:0", "28", "-b:v:0", "0"],
        });
        // Every device plays 8-bit H.264 only; the others keep 10 bits.
        let deep = p.ten_bit && matches!(plan.video, VideoCodec::H265 | VideoCodec::Av1);
        add(&["-pix_fmt:v:0", if deep { "yuv420p10le" } else { "yuv420p" }]);
        if p.odd_size {
            add(&["-filter:v:0", "pad=ceil(iw/2)*2:ceil(ih/2)*2"]);
        }
        if plan.video == VideoCodec::H265 && plan.container == Container::Mp4 {
            add(&["-tag:v:0", "hvc1"]); // or Apple's players refuse it
        }
    }
    if plan.audio != AudioCodec::Auto {
        add(&["-c:a", encoder(plan.audio.encoder(), plan.audio.label())?]);
        add(match plan.audio {
            AudioCodec::Aac => &["-b:a", "192k"],
            AudioCodec::Mp3 => &["-q:a", "0"],
            // The encoder knows no other layouts, such as "5.1(side)".
            AudioCodec::Opus => &["-b:a", "160k", "-filter:a", "aformat=channel_layouts=7.1|5.1|stereo|mono"],
            _ => &[],
        });
    }
    if plan.container == Container::Mp4 {
        add(&["-movflags", "+faststart"]);
    }

    let mut all: Vec<std::ffi::OsString> =
        ["-hide_banner", "-nostdin", "-v", "error", "-nostats", "-progress", "pipe:1", "-y", "-i"].map(Into::into).into();
    all.push(input(from));
    all.extend(args.into_iter().map(Into::into));
    if let Some(cover) = cover {
        // mkv keeps covers as attached files, recognised by their name.
        let png = cover.extension().is_some_and(|e| e == "png");
        let (mime, name) = if png { ("image/png", "cover.png") } else { ("image/jpeg", "cover.jpg") };
        all.push("-attach".into());
        all.push(input(cover));
        all.extend(["-metadata:s:t:0".into(), format!("mimetype={mime}").into()]);
        all.extend(["-metadata:s:t:0".into(), format!("filename={name}").into()]);
    }
    all.push(input(to));
    Ok(all)
}

/// Take the cover out of the file. Without one the conversion still goes on.
async fn extract_cover(from: &Path, p: &Probe, id: &str, bins: &Binaries) -> Option<PathBuf> {
    let cover = p.covers.first()?;
    let ext = match cover.codec.as_str() {
        "png" => "png",
        "mjpeg" => "jpg",
        _ => return None,
    };
    let to = from.with_file_name(format!(".converting-{id}.{ext}"));
    let mut cmd = binaries::command(bins.ffmpeg.as_ref()?, bins);
    cmd.args(["-v", "error", "-nostdin", "-y", "-i"]).arg(input(from));
    cmd.args(["-map", &format!("0:{}", cover.index), "-c", "copy", "-frames:v", "1", "-f", "image2", "-update", "1"]);
    cmd.arg(input(&to)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let done = tokio::time::timeout(Duration::from_secs(60), cmd.status()).await;
    if matches!(done, Ok(Ok(status)) if status.success()) {
        return Some(to);
    }
    let _ = std::fs::remove_file(&to);
    None
}

/// ffmpeg's encoders that matter here.
pub async fn encoders(bins: &Binaries) -> Vec<String> {
    let Some(ffmpeg) = &bins.ffmpeg else { return Vec::new() };
    let mut cmd = binaries::command(ffmpeg, bins);
    cmd.args(["-hide_banner", "-encoders"]).stdin(Stdio::null()).stderr(Stdio::null()).kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(60), cmd.output()).await else { return Vec::new() };
    let known = |name: &&str| {
        VideoCodec::ALL.iter().any(|c| c.encoders().contains(name)) || AudioCodec::ALL.iter().any(|c| c.encoder().contains(name))
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().filter_map(|l| l.split_whitespace().nth(1)).filter(known).map(str::to_string).collect()
}

/// Codecs that can be offered with these encoders, as the frontend names them.
pub fn offered(encoders: &[String]) -> Value {
    let any = |names: &[&str]| names.is_empty() || names.iter().any(|n| encoders.iter().any(|e| e == n));
    serde_json::json!({
        "video": VideoCodec::ALL.iter().filter(|c| any(c.encoders())).collect::<Vec<_>>(),
        "audio": AudioCodec::ALL.iter().filter(|c| any(c.encoder())).collect::<Vec<_>>(),
    })
}

/// A conversion ready to run.
pub struct Job {
    pub args: Vec<std::ffi::OsString>,
    pub duration: Option<f64>,
    from: PathBuf,
    temp: PathBuf,
    cover: Option<PathBuf>,
    plan: Plan,
}

/// What a downloaded file needs, or None. `id` makes the temporary name unique.
pub async fn prepare(path: &Path, target: &Target, id: &str, bins: &Binaries) -> ApiResult<Option<Job>> {
    let probe = Probe::of(path, bins).await?;
    let Some(plan) = plan(&probe, target, path) else { return Ok(None) };
    let temp = path.with_file_name(format!(".converting-{id}.{}", plan.container.as_str()));
    let cover = match plan.container {
        Container::Mkv => extract_cover(path, &probe, id, bins).await,
        _ => None,
    };
    let mut job = Job { args: Vec::new(), duration: probe.duration, from: path.into(), temp, cover, plan };
    job.args = arguments(path, &job.temp, &probe, &job.plan, &encoders(bins).await, job.cover.as_deref())?;
    Ok(Some(job))
}

impl Job {
    /// Check the result and put it in place of the original.
    pub async fn finish(&self, bins: &Binaries) -> ApiResult<PathBuf> {
        let result = Probe::of(&self.temp, bins).await?;
        let right = self.plan.video == VideoCodec::Auto
            || result.video.as_ref().is_some_and(|v| v.codec == self.plan.video.probed());
        let whole = match (self.duration, result.duration) {
            (Some(want), Some(got)) => got > want * 0.95 - 1.0,
            _ => true,
        };
        if !right || !whole {
            return Err(ApiError::new("the converted file is incomplete"));
        }
        let failed = |err: std::io::Error| ApiError::new(err.to_string());
        let to = self.destination();
        std::fs::rename(&self.temp, &to).map_err(failed)?;
        if to != self.from {
            let _ = std::fs::remove_file(&self.from);
        }
        Ok(to)
    }

    /// The original's name, with another number if someone else's file has it.
    fn destination(&self) -> PathBuf {
        let ext = self.plan.container.as_str();
        let to = self.from.with_extension(ext);
        if to == self.from || !to.exists() {
            return to;
        }
        let stem = self.from.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        (2..).map(|n| self.from.with_file_name(format!("{stem} ({n}).{ext}"))).find(|p| !p.exists()).unwrap_or(to)
    }
}

impl Drop for Job {
    /// Whatever is left of a conversion that did not work out.
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.temp);
        if let Some(cover) = &self.cover {
            let _ = std::fs::remove_file(cover);
        }
    }
}

/// Seconds done and speed from one of ffmpeg's `-progress` lines.
pub fn parse_progress(line: &str, state: &mut (f64, Option<f64>)) -> bool {
    match line.split_once('=') {
        Some(("out_time_us", v)) => state.0 = v.parse::<f64>().map_or(state.0, |us| us / 1e6),
        Some(("speed", v)) => state.1 = v.trim().trim_end_matches('x').parse().ok().filter(|s| *s > 0.0),
        Some(("progress", _)) => return true, // the end of a block
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    use AudioCodec as A;
    use Container as C;
    use VideoCodec as V;

    #[test]
    fn a_container_that_cannot_hold_the_codec_is_replaced() {
        for (video, audio, chosen, want) in [
            (V::H264, A::Auto, C::Mp4, C::Mp4),
            (V::H264, A::Auto, C::Webm, C::Mp4),
            (V::H265, A::Flac, C::Webm, C::Mkv),
            (V::Vp9, A::Auto, C::Mp4, C::Webm),
            (V::Vp9, A::Auto, C::Auto, C::Webm),
            (V::Vp9, A::Aac, C::Mp4, C::Mkv),
            (V::Av1, A::Auto, C::Webm, C::Webm),
            (V::Av1, A::Auto, C::Auto, C::Mp4),
            (V::H264, A::Auto, C::Mkv, C::Mkv),
            (V::Auto, A::Aac, C::Webm, C::Mkv),
            (V::Auto, A::Opus, C::Auto, C::Auto),
            (V::Auto, A::Flac, C::Mp4, C::Mkv),
        ] {
            assert_eq!(Target::new(video, audio, chosen).container, want, "{video:?} {audio:?} {chosen:?}");
        }
    }

    fn probe(video: &str, audio: &str) -> Probe {
        Probe::parse(&serde_json::json!({ "format": { "duration": "12.5" }, "streams": [
            { "index": 0, "codec_type": "video", "codec_name": video, "pix_fmt": "yuv420p10le", "width": 641, "height": 360 },
            { "index": 1, "codec_type": "audio", "codec_name": audio },
            { "index": 2, "codec_type": "subtitle", "codec_name": "mov_text" },
            { "index": 3, "codec_type": "data", "codec_name": "bin_data" },
            { "index": 4, "codec_type": "video", "codec_name": "png", "disposition": { "attached_pic": 1 } },
        ] }))
    }

    #[test]
    fn only_what_differs_is_converted() {
        let h264 = Target::new(V::H264, A::Auto, C::Mp4);
        let steps = |p: &Probe, t: &Target, name: &str| plan(p, t, Path::new(name)).map(|p| (p.video, p.audio, p.container));
        assert_eq!(steps(&probe("h264", "aac"), &h264, "a.mp4"), None);
        assert_eq!(steps(&probe("vp9", "aac"), &h264, "a.mp4"), Some((V::H264, A::Auto, C::Mp4)), "audio is copied");
        assert_eq!(steps(&probe("h264", "aac"), &h264, "a.mkv"), Some((V::Auto, A::Auto, C::Mp4)), "only the container");
        let vp9 = Target::new(V::Vp9, A::Auto, C::Mp4);
        assert_eq!(steps(&probe("h264", "aac"), &vp9, "a.mkv"), Some((V::Vp9, A::Opus, C::Webm)), "webm takes no AAC");
        assert_eq!(steps(&probe("hevc", "aac"), &Target::new(V::H265, A::Auto, C::Mp4), "a.mp4"), None);
        let any = Target::new(V::Auto, A::Opus, C::Auto);
        assert_eq!(steps(&probe("vp9", "opus"), &any, "a.webm"), None);
        assert_eq!(steps(&probe("vp9", "aac"), &any, "a.mp4"), Some((V::Auto, A::Opus, C::Mp4)));
        assert_eq!(steps(&Probe::default(), &h264, "a.m4a"), None, "no video");
    }

    #[test]
    fn everything_else_in_the_file_is_kept() {
        let p = probe("vp9", "aac");
        let have = ["libx265", "libaom-av1", "aac"].map(String::from);
        let text = |to: &str, target: Target| {
            let plan = plan(&p, &target, Path::new("/v/a.mp4")).unwrap();
            arguments(Path::new("/v/a.mp4"), Path::new(to), &p, &plan, &have, None)
                .map(|a| a.iter().map(|s| s.to_string_lossy().into_owned()).collect::<Vec<_>>().join(" "))
        };
        let same = text("/v/t.mp4", Target::new(V::H265, A::Auto, C::Mp4)).unwrap();
        assert!(same.contains("-map 0:0 -map 0:1 -map 0:2 -map 0:4 -c copy -disposition:v:1 attached_pic -c:v:0 libx265"), "{same}");
        assert!(same.contains("yuv420p10le") && same.contains("pad=") && same.contains("hvc1") && !same.contains("-c:s"), "{same}");
        let other = text("/v/t.mkv", Target::new(V::Av1, A::Auto, C::Mkv)).unwrap();
        assert!(other.contains("-c:v:0 libaom-av1") && other.contains("-c:s srt"), "the second choice: {other}");
        assert_eq!(text("/v/t.mp4", Target::new(V::H264, A::Auto, C::Mp4)).unwrap_err().message, "The installed ffmpeg cannot write H.264");
        let offer = offered(&have);
        assert_eq!(offer["video"], serde_json::json!(["auto", "h265", "av1"]));
        assert_eq!(offer["audio"], serde_json::json!(["auto", "aac"]));
    }

    #[test]
    fn progress_lines() {
        let mut state = (0.0, None);
        assert!(!parse_progress("out_time_us=6250000", &mut state) && !parse_progress("speed= 2.5x", &mut state));
        assert!(parse_progress("progress=continue", &mut state));
        assert_eq!(state, (6.25, Some(2.5)));
        parse_progress("out_time_us=N/A", &mut state);
        assert_eq!(state.0, 6.25);
    }

    #[test]
    fn another_file_of_that_name_is_not_touched() {
        let tmp = tempfile::tempdir().unwrap();
        let from = tmp.path().join("a b.mkv");
        let job = Job {
            args: Vec::new(),
            duration: None,
            from: from.clone(),
            temp: tmp.path().join("t"),
            cover: None,
            plan: Plan { video: V::H264, audio: A::Auto, container: C::Mp4 },
        };
        assert_eq!(job.destination(), tmp.path().join("a b.mp4"));
        std::fs::write(tmp.path().join("a b.mp4"), "mine").unwrap();
        assert_eq!(job.destination(), tmp.path().join("a b (2).mp4"));
    }
}
