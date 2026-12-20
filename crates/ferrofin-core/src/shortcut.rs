//! `.strm` shortcut files: the media target a library item stands for.
//!
//! Ports `BaseVideoResolver`/`AudioResolver` (`IsShortcut` is the `.strm`
//! extension), `ProbeProvider.FetchShortcutInfo` (the first line that is not
//! blank or a `#` comment, and only when it is an `http`, `https`, `rtsp` or
//! `rtp` URL). Local media files require an explicit administrator-approved
//! root and canonical path validation to prevent arbitrary server file reads.
//! The target's protocol is
//! [`path_protocol`](ferrofin_model::media_info::path_protocol).

use std::path::Path;

/// The schemes a `.strm` target may use (`ProbeProvider.FetchShortcutInfo`).
const REMOTE_SCHEMES: [&str; 4] = ["http", "https", "rtsp", "rtp"];

/// `IsShortcut`: the item's file is a `.strm`.
#[must_use]
pub(crate) fn is_strm(path: &str) -> bool {
    Path::new(path)
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("strm"))
}

/// `ProbeProvider.NormalizeStrmLine`: tabs and line breaks removed, then trimmed.
fn normalize_line(line: &str) -> String {
    line.replace(['\t', '\r', '\n'], "").trim().to_owned()
}

/// The target a `.strm`'s text names: its first line that is not blank or a
/// `#` comment, when that line is an absolute remote URL. `None` when the file
/// has no such line (the item keeps what it had) or the line is not remote
/// (`Ignoring invalid or non-remote .strm path`).
#[must_use]
pub(crate) fn remote_target(contents: &str) -> Option<String> {
    let line = contents
        .split(['\r', '\n'])
        .map(normalize_line)
        .find(|line| !line.trim().is_empty() && !line.starts_with('#'))?;
    let remote = reqwest::Url::parse(&line)
        .is_ok_and(|url| REMOTE_SCHEMES.contains(&url.scheme().to_ascii_lowercase().as_str()));
    if !remote {
        // A URL the line names can carry an account, like any media URL.
        tracing::warn!(
            target = %ferrofin_util::source_url::redact_url(&line),
            "ignoring invalid or non-remote .strm path"
        );
        return None;
    }
    Some(line)
}

#[must_use]
pub(crate) fn local_target(contents: &str, roots: &[std::path::PathBuf]) -> Option<String> {
    let line = contents
        .split(['\r', '\n'])
        .map(normalize_line)
        .find(|line| !line.trim().is_empty() && !line.starts_with('#'))?;
    validate_local_target(&line, roots)
}

#[must_use]
pub(crate) fn validate_local_target(target: &str, roots: &[std::path::PathBuf]) -> Option<String> {
    let path = Path::new(target);
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    if ![
        "3g2", "3gp", "asf", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg",
        "mts", "ogv", "ts", "vob", "webm", "wmv", "aac", "ac3", "aiff", "alac", "ape", "flac",
        "m4a", "mka", "mp3", "ogg", "opus", "wav", "wma",
    ]
    .contains(&extension.as_str())
    {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    if !canonical.is_file() {
        return None;
    }
    roots
        .iter()
        .any(|root| {
            root.canonicalize()
                .is_ok_and(|root| canonical.starts_with(root))
        })
        .then(|| canonical.to_string_lossy().into_owned())
}

#[must_use]
pub(crate) fn target(contents: &str, roots: &[std::path::PathBuf]) -> Option<String> {
    remote_target(contents).or_else(|| local_target(contents, roots))
}

/// Reads an approved local target, or a remote target when probing allows it.
pub(crate) async fn read_target(
    path: &str,
    roots: &[std::path::PathBuf],
    allow_remote: bool,
) -> Option<String> {
    match tokio::fs::read_to_string(path).await {
        Ok(contents) if allow_remote => target(&contents, roots),
        Ok(contents) => local_target(&contents, roots),
        Err(error) => {
            tracing::warn!(%error, path, "cannot read .strm file");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("http://host/a.mkv", Some("http://host/a.mkv"))]
    #[case(
        "# comment\n\n  https://host/b.mp4\t\r\nignored",
        Some("https://host/b.mp4")
    )]
    #[case("RTSP://cam/stream", Some("RTSP://cam/stream"))]
    #[case("rtp://239.0.0.1:5000", Some("rtp://239.0.0.1:5000"))]
    #[case("/etc/passwd", None)]
    #[case("file:///etc/passwd", None)]
    #[case("ftp://host/a.mkv", None)]
    #[case("# only a comment\n   \n", None)]
    // The first usable line decides: a later URL is never reached.
    #[case("/etc/passwd\nhttp://host/a.mkv", None)]
    fn the_first_usable_line_must_be_a_remote_url(
        #[case] contents: &str,
        #[case] expected: Option<&str>,
    ) {
        assert_eq!(remote_target(contents).as_deref(), expected);
    }

    /// A target refused for its scheme is logged by its scheme and host: it can
    /// carry an account like any URL (gl-1121).
    #[test]
    fn a_refused_target_is_logged_by_its_host() {
        let logs = crate::test_support::CapturedLogs::default();
        let _guard = tracing::subscriber::set_default(
            tracing_subscriber::fmt()
                .with_writer(logs.clone())
                .with_ansi(false)
                .finish(),
        );
        let line =
            "ftp://acct-user:info-secret@origin.example/path-secret/a.mkv?password=query-secret";
        assert_eq!(remote_target(line), None);

        let text = logs.text();
        assert!(text.contains("ftp://origin.example"), "{text}");
        for secret in ["acct-user", "info-secret", "path-secret", "query-secret"] {
            assert!(!text.contains(secret), "{secret} logged: {text}");
        }
    }

    #[test]
    fn only_the_strm_extension_is_a_shortcut() {
        assert!(is_strm("/lib/Movie.STRM"));
        assert!(!is_strm("/lib/Movie.mkv"));
    }

    #[test]
    fn local_targets_must_be_media_files_beneath_an_explicit_root() {
        let dir = tempfile::tempdir().expect("temporary media root");
        let media = dir.path().join("movie.mp4");
        std::fs::write(&media, b"media").expect("media file");
        let secrets = dir.path().join("notes.txt");
        std::fs::write(&secrets, b"not media").expect("non-media file");
        let roots = vec![dir.path().to_path_buf()];

        assert_eq!(
            local_target(&format!("{}\n", media.display()), &roots),
            Some(media.canonicalize().unwrap().to_string_lossy().into_owned())
        );
        assert!(local_target("/etc/passwd", &roots).is_none());
        assert!(local_target(&format!("{}\n", secrets.display()), &roots).is_none());
        assert!(local_target(&format!("{}\n", media.display()), &[]).is_none());
    }
}
