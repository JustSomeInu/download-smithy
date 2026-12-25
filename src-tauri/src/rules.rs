//! Rules of a followed account: which of its new videos are wanted.

use serde::{Deserialize, Serialize};

use super::Video;
use crate::error::{ApiError, ApiResult};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rules {
    /// Words or parts of words, separated by commas: the title has one of them.
    pub words: String,
    /// The title has none of these.
    pub not_words: String,
    /// Length in minutes.
    pub min_minutes: Option<f64>,
    pub max_minutes: Option<f64>,
    pub skip_shorts: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Verdict {
    Wanted,
    Unwanted,
    /// Title or length is not known. The user decides.
    Unknown,
}

fn words(list: &str) -> Vec<String> {
    list.split(',').map(|w| w.trim().to_lowercase()).filter(|w| !w.is_empty()).collect()
}

/// What YouTube calls a Short, as yt-dlp's listings show it.
fn is_short(url: &str) -> bool {
    url.contains("youtube.com/shorts/")
}

impl Rules {
    pub fn validate(&mut self) -> ApiResult<()> {
        for list in [&mut self.words, &mut self.not_words] {
            *list = list.split_whitespace().collect::<Vec<_>>().join(" ");
            if list.chars().count() > 1000 {
                return Err(ApiError::new("The rules for titles are too long"));
            }
        }
        for minutes in [&mut self.min_minutes, &mut self.max_minutes] {
            *minutes = minutes.filter(|m| m.is_finite() && *m > 0.0);
        }
        if let (Some(min), Some(max)) = (self.min_minutes, self.max_minutes) {
            if min > max {
                return Err(ApiError::new("The shortest length is above the longest"));
            }
        }
        Ok(())
    }

    /// Whether the length of a video matters.
    pub fn need_length(&self) -> bool {
        self.min_minutes.is_some() || self.max_minutes.is_some()
    }

    /// `account`: the followed page. One that lists only Shorts keeps them.
    pub fn judge(&self, video: &Video, account: &str) -> Verdict {
        if self.skip_shorts && is_short(&video.url) && !account.trim_end_matches('/').ends_with("/shorts") {
            return Verdict::Unwanted;
        }
        let (wanted, unwanted) = (words(&self.words), words(&self.not_words));
        let by_title = !wanted.is_empty() || !unwanted.is_empty();
        if by_title && !video.untitled() {
            let title = video.title.to_lowercase();
            let has = |words: &[String]| words.iter().any(|w| title.contains(w.as_str()));
            if has(&unwanted) || (!wanted.is_empty() && !has(&wanted)) {
                return Verdict::Unwanted;
            }
        }
        // Some lists say 0 for a length they do not know.
        let length = video.duration.filter(|d| *d > 0.0);
        if let Some(seconds) = length {
            let minutes = seconds / 60.0;
            if self.min_minutes.is_some_and(|min| minutes < min) || self.max_minutes.is_some_and(|max| minutes > max) {
                return Verdict::Unwanted;
            }
        }
        if (by_title && video.untitled()) || (self.need_length() && length.is_none()) {
            return Verdict::Unknown;
        }
        Verdict::Wanted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn video(title: &str, minutes: Option<f64>) -> Video {
        Video {
            key: "youtube:x".into(),
            url: "https://www.youtube.com/watch?v=x".into(),
            title: title.into(),
            duration: minutes.map(|m| m * 60.0),
            restricted: false,
            found: 0.0,
            tries: 0,
        }
    }

    #[test]
    fn titles_and_lengths() {
        let page = "https://www.youtube.com/@a/videos";
        let mut r = Rules { words: " Interview,, ÜBER  uns ,".into(), not_words: "trailer".into(), ..Default::default() };
        r.validate().unwrap();
        let judge = |r: &Rules, title: &str, minutes| r.judge(&video(title, minutes), page);
        assert_eq!(judge(&r, "Das große INTERVIEW", None), Verdict::Wanted);
        assert_eq!(judge(&r, "Alles über uns", None), Verdict::Wanted);
        assert_eq!(judge(&r, "Interview (Trailer)", None), Verdict::Unwanted);
        assert_eq!(judge(&r, "Something else", None), Verdict::Unwanted);
        assert_eq!(judge(&r, "x", None), Verdict::Unknown, "only the ID is known");

        let r = Rules { min_minutes: Some(5.0), max_minutes: Some(60.0), ..Default::default() };
        for (minutes, verdict) in [
            (Some(4.9), Verdict::Unwanted),
            (Some(5.0), Verdict::Wanted),
            (Some(60.0), Verdict::Wanted),
            (Some(61.0), Verdict::Unwanted),
            (Some(0.0), Verdict::Unknown),
            (None, Verdict::Unknown),
        ] {
            assert_eq!(judge(&r, "T", minutes), verdict, "{minutes:?}");
        }
        assert_eq!(judge(&Rules::default(), "x", None), Verdict::Wanted, "no rules, no questions");
    }

    #[test]
    fn shorts() {
        let r = Rules { skip_shorts: true, ..Default::default() };
        let short = Video { url: "https://www.youtube.com/shorts/x".into(), ..video("T", None) };
        assert_eq!(r.judge(&short, "https://www.youtube.com/playlist?list=PL1"), Verdict::Unwanted);
        assert_eq!(r.judge(&short, "https://www.youtube.com/@a/shorts"), Verdict::Wanted);
        assert_eq!(r.judge(&video("T", None), "https://www.youtube.com/@a/videos"), Verdict::Wanted);
    }

    #[test]
    fn impossible_rules_are_refused() {
        assert!(Rules { min_minutes: Some(9.0), max_minutes: Some(3.0), ..Default::default() }.validate().is_err());
        let mut none = Rules { min_minutes: Some(0.0), max_minutes: Some(-1.0), ..Default::default() };
        none.validate().unwrap();
        assert_eq!(none, Rules::default());
    }
}
