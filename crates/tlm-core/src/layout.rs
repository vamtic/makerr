//! Output folder layout and finished-video naming.
//!
//! The folder configured by the user is the *root*. Working artifacts (PNG
//! frames, `metadata.json`, partial ffmpeg output) live in `<root>/temp`, and
//! finished videos go to `<root>/videos`. Finished videos are never
//! overwritten: a collision gets a `_2`, `_3`, ... suffix.

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use chrono::{Local, NaiveDate};

/// Default video filename template (without extension).
pub const DEFAULT_VIDEO_NAME_TEMPLATE: &str = "timelapse_{date}_{time}";

/// Upper bound for the generated filename stem, in characters.
const MAX_VIDEO_STEM_CHARS: usize = 150;

/// Paths derived from the configured output folder.
#[derive(Debug, Clone)]
pub struct OutputLayout {
    root: PathBuf,
}

impl OutputLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The folder the user configured.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Folder for finished videos.
    pub fn videos_dir(&self) -> PathBuf {
        self.root.join("videos")
    }

    /// Folder for frames, metadata and partial encodes.
    pub fn temp_dir(&self) -> PathBuf {
        self.root.join("temp")
    }

    /// Frame folder used when compiling: `temp/` when it holds frames, else
    /// the root itself for frame sets created by older versions.
    pub fn frames_dir_for_compile(&self) -> PathBuf {
        let temp = self.temp_dir();
        if dir_has_frames(&temp) {
            return temp;
        }
        if dir_has_frames(&self.root) {
            return self.root.clone();
        }
        temp
    }

    /// Frame folder used by `relink`: `temp/` when it holds frames, otherwise
    /// the root (legacy frame location).
    pub fn relink_dir(&self) -> PathBuf {
        let temp = self.temp_dir();
        if dir_has_frames(&temp) {
            temp
        } else {
            self.root.clone()
        }
    }

    /// Final path for a video, avoiding overwrites of existing files.
    pub fn unique_video_path(
        &self,
        template: &str,
        ctx: &VideoNameContext,
        extension: &str,
    ) -> PathBuf {
        let videos = self.videos_dir();
        let stem = render_video_stem(template, ctx);
        let mut n = 1u32;
        loop {
            let candidate = videos.join(candidate_name(&stem, extension, n));
            if !candidate.exists() {
                return candidate;
            }
            n = n.saturating_add(1);
        }
    }

    /// Moves a finished partial video into `videos/` under a unique name.
    /// The partial file is removed on success. Existing videos are never
    /// overwritten.
    pub fn finalize_video(
        &self,
        partial: &Path,
        template: &str,
        ctx: &VideoNameContext,
        extension: &str,
    ) -> io::Result<PathBuf> {
        let videos = self.videos_dir();
        fs::create_dir_all(&videos)?;
        let stem = render_video_stem(template, ctx);
        let mut n = 1u32;
        loop {
            let candidate = videos.join(candidate_name(&stem, extension, n));
            match move_no_replace(partial, &candidate) {
                Ok(()) => {
                    let _ = fs::remove_file(partial);
                    return Ok(candidate);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    n = n.checked_add(1).ok_or_else(|| {
                        io::Error::new(ErrorKind::AlreadyExists, "no free video filename")
                    })?;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

fn candidate_name(stem: &str, extension: &str, n: u32) -> String {
    if n <= 1 {
        format!("{stem}.{extension}")
    } else {
        format!("{stem}_{n}.{extension}")
    }
}

/// True when `dir` directly contains a `t<number>.png` frame.
pub fn dir_has_frames(dir: &Path) -> bool {
    let Ok(read) = fs::read_dir(dir) else {
        return false;
    };
    read.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with('t')
            && name.ends_with(".png")
            && name.len() > 5
            && name[1..name.len() - 4].parse::<i64>().is_ok_and(|n| n > 0)
    })
}

/// Values substituted into a video filename template.
#[derive(Debug, Clone)]
pub struct VideoNameContext {
    /// Canvas identifier (e.g. `wplace`).
    pub canvas: String,
    /// First snapshot date, `YYYY-MM-DD`.
    pub start: String,
    /// Last snapshot date, `YYYY-MM-DD`.
    pub end: String,
    /// Current local date, `YYYYMMDD`.
    pub date: String,
    /// Current local time, `HHMMSS`.
    pub time: String,
}

impl VideoNameContext {
    /// Builds a context for a run with the current local date/time.
    pub fn now(canvas: impl Into<String>, start: NaiveDate, end: NaiveDate) -> Self {
        let now = Local::now();
        Self {
            canvas: canvas.into(),
            start: start.format("%Y-%m-%d").to_string(),
            end: end.format("%Y-%m-%d").to_string(),
            date: now.format("%Y%m%d").to_string(),
            time: now.format("%H%M%S").to_string(),
        }
    }

    /// Builds a context from `metadata.json` in `frames_dir`, falling back to
    /// safe defaults when the file is missing or malformed.
    pub fn from_frames_dir(frames_dir: &Path) -> Self {
        let value = fs::read_to_string(frames_dir.join("metadata.json"))
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
        let field = |name: &str| -> Option<String> {
            value
                .as_ref()
                .and_then(|v| v.get(name))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        };
        let today = Local::now().date_naive();
        let start = field("startDate")
            .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
            .unwrap_or(today);
        let end = field("endDate")
            .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok())
            .unwrap_or(start);
        let canvas = field("canvasId")
            .or_else(|| field("canvas"))
            .unwrap_or_else(|| "canvas".to_string());
        Self::now(canvas, start, end)
    }
}

/// Replaces template placeholders with context values.
pub fn expand_video_template(template: &str, ctx: &VideoNameContext) -> String {
    template
        .replace("{date}", &ctx.date)
        .replace("{time}", &ctx.time)
        .replace("{start}", &ctx.start)
        .replace("{end}", &ctx.end)
        .replace("{canvas}", &ctx.canvas)
}

/// Renders and sanitizes a video filename stem (without extension).
pub fn render_video_stem(template: &str, ctx: &VideoNameContext) -> String {
    let template = template.trim();
    let template = if template.is_empty() {
        DEFAULT_VIDEO_NAME_TEMPLATE
    } else {
        template
    };
    let stem = sanitize_video_stem(&expand_video_template(template, ctx));
    if !stem.is_empty() {
        return stem;
    }
    let fallback = sanitize_video_stem(&expand_video_template(DEFAULT_VIDEO_NAME_TEMPLATE, ctx));
    if fallback.is_empty() {
        "timelapse".to_string()
    } else {
        fallback
    }
}

/// Makes a string safe to use as a filename stem on all supported platforms.
pub fn sanitize_video_stem(input: &str) -> String {
    let mut cleaned = String::with_capacity(input.len());
    for ch in input.chars() {
        let invalid =
            ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*');
        if invalid {
            cleaned.push('_');
        } else {
            cleaned.push(ch);
        }
    }
    let mut stem = trimmed_stem(&cleaned);
    if stem.chars().count() > MAX_VIDEO_STEM_CHARS {
        stem = stem.chars().take(MAX_VIDEO_STEM_CHARS).collect();
        stem = trimmed_stem(&stem);
    }
    if stem.is_empty() {
        return String::new();
    }
    if is_windows_reserved(&stem) {
        stem = format!("_{stem}");
    }
    stem
}

fn trimmed_stem(s: &str) -> String {
    s.trim_matches(|c: char| c == ' ' || c == '.').to_string()
}

fn is_windows_reserved(stem: &str) -> bool {
    let base = stem
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") {
        return true;
    }
    let bytes = base.as_bytes();
    bytes.len() == 4
        && (base.starts_with("COM") || base.starts_with("LPT"))
        && (b'1'..=b'9').contains(&bytes[3])
}

/// Moves/copies `src` to `dst` without ever overwriting an existing `dst`.
fn move_no_replace(src: &Path, dst: &Path) -> io::Result<()> {
    match fs::hard_link(src, dst) {
        Ok(()) => return Ok(()),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {}
    }
    let mut out = OpenOptions::new().write(true).create_new(true).open(dst)?;
    let result = (|| -> io::Result<()> {
        let mut input = File::open(src)?;
        io::copy(&mut input, &mut out)?;
        let _ = out.sync_all();
        Ok(())
    })();
    if let Err(e) = result {
        drop(out);
        let _ = fs::remove_file(dst);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> VideoNameContext {
        VideoNameContext {
            canvas: "wplace".into(),
            start: "2026-01-02".into(),
            end: "2026-01-05".into(),
            date: "20261219".into(),
            time: "153045".into(),
        }
    }

    #[test]
    fn expands_all_placeholders() {
        assert_eq!(
            expand_video_template("{canvas}_{start}_{end}_{date}_{time}", &ctx()),
            "wplace_2026-01-02_2026-01-05_20261219_153045"
        );
    }

    #[test]
    fn default_and_empty_templates_render_default_name() {
        let c = ctx();
        assert_eq!(render_video_stem("", &c), "timelapse_20261219_153045");
        assert_eq!(render_video_stem("   ", &c), "timelapse_20261219_153045");
        assert_eq!(
            render_video_stem(DEFAULT_VIDEO_NAME_TEMPLATE, &c),
            "timelapse_20261219_153045"
        );
    }

    #[test]
    fn sanitizes_invalid_characters_and_reserved_names() {
        let mut c = ctx();
        c.canvas = "a/b:c*?\"<>|".into();
        assert_eq!(render_video_stem("x_{canvas}_y", &c), "x_a_b_c_______y");
        assert_eq!(sanitize_video_stem("CON"), "_CON");
        assert_eq!(sanitize_video_stem("com1.txt"), "_com1.txt");
        assert_eq!(sanitize_video_stem(" ... "), "");
        assert_eq!(sanitize_video_stem("a\u{0001}b"), "a_b");
        assert_eq!(
            render_video_stem("...", &ctx()),
            "timelapse_20261219_153045"
        );
    }

    #[test]
    fn truncates_long_names() {
        let long = "x".repeat(300);
        assert_eq!(
            sanitize_video_stem(&long).chars().count(),
            MAX_VIDEO_STEM_CHARS
        );
    }

    #[test]
    fn finalize_never_overwrites_existing_videos() {
        let root = tempfile::tempdir().unwrap();
        let layout = OutputLayout::new(root.path());
        fs::create_dir_all(layout.videos_dir()).unwrap();
        let existing = layout.videos_dir().join("clip.mp4");
        fs::write(&existing, b"old video").unwrap();

        let partial1 = layout.temp_dir().join("partial1.mp4");
        fs::create_dir_all(layout.temp_dir()).unwrap();
        fs::write(&partial1, b"new video 1").unwrap();
        let final1 = layout
            .finalize_video(&partial1, "clip", &ctx(), "mp4")
            .unwrap();
        assert_eq!(final1, layout.videos_dir().join("clip_2.mp4"));
        assert!(!partial1.exists());
        assert_eq!(fs::read(&existing).unwrap(), b"old video");
        assert_eq!(fs::read(&final1).unwrap(), b"new video 1");

        fs::write(&partial1, b"new video 2").unwrap();
        let final2 = layout
            .finalize_video(&partial1, "clip", &ctx(), "mp4")
            .unwrap();
        assert_eq!(final2, layout.videos_dir().join("clip_3.mp4"));
        assert!(!partial1.exists());
    }

    #[test]
    fn frames_dir_falls_back_to_legacy_root() {
        let root = tempfile::tempdir().unwrap();
        let layout = OutputLayout::new(root.path());
        assert!(!dir_has_frames(&layout.temp_dir()));
        fs::write(root.path().join("t1.png"), b"x").unwrap();
        assert_eq!(layout.frames_dir_for_compile(), root.path());
        assert_eq!(layout.relink_dir(), root.path());

        fs::create_dir_all(layout.temp_dir()).unwrap();
        fs::write(layout.temp_dir().join("t1.png"), b"x").unwrap();
        assert_eq!(layout.frames_dir_for_compile(), layout.temp_dir());
        assert_eq!(layout.relink_dir(), layout.temp_dir());
    }

    #[test]
    fn context_reads_metadata() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("metadata.json"),
            r#"{"canvasId":"wplace","startDate":"2026-02-03","endDate":"2026-02-04"}"#,
        )
        .unwrap();
        let c = VideoNameContext::from_frames_dir(root.path());
        assert_eq!(c.canvas, "wplace");
        assert_eq!(c.start, "2026-02-03");
        assert_eq!(c.end, "2026-02-04");
    }
}
