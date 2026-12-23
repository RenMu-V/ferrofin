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

/// Media file extensions a local `.strm` target may point to.
const LOCAL_MEDIA_EXTENSIONS: [&str; 31] = [
    "3g2", "3gp", "asf", "avi", "flv", "m2ts", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "mts",
    "ogv", "ts", "vob", "webm", "wmv", "aac", "ac3", "aiff", "alac", "ape", "flac", "m4a", "mka",
    "mp3", "ogg", "opus", "wav", "wma",
];

/// `ProbeProvider.NormalizeStrmLine`: tabs and line breaks removed, then trimmed.
fn normalize_line(line: &str) -> String {
    line.replace(['\t', '\r', '\n'], "").trim().to_owned()
}

fn first_usable_line(contents: &str) -> Option<String> {
    contents
        .split(['\r', '\n'])
        .map(normalize_line)
        .find(|line| !line.trim().is_empty() && !line.starts_with('#'))
}

fn has_local_media_extension(path: &Path) -> bool {
    path.extension()
        .and_then(std::ffi::OsStr::to_str)
        .is_some_and(|ext| LOCAL_MEDIA_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

fn clean_absolute_path(path: &Path) -> Option<std::path::PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let mut out = std::path::PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            std::path::Component::RootDir => out.push(component.as_os_str()),
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => return None,
            std::path::Component::Normal(part) => out.push(part),
        }
    }
    Some(out)
}

/// The target a `.strm`'s text names: its first line that is not blank or a
/// `#` comment, when that line is an absolute remote URL. `None` when the file
/// has no such line (the item keeps what it had) or the line is not remote
/// (`Ignoring invalid or non-remote .strm path`).
#[must_use]
pub(crate) fn remote_target(contents: &str) -> Option<String> {
    let line = first_usable_line(contents)?;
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
    let line = first_usable_line(contents)?;
    validate_local_target(&line, roots)
}

/// Validates a local `.strm` target lexically without touching the filesystem
/// (no `stat`/`readlink`/`canonicalize` against FUSE/cloud mounts). Playback
/// and on-demand probes still run [`validate_local_target`] before opening the
/// target file.
#[must_use]
pub(crate) fn validate_local_target_lexical(
    target: &str,
    roots: &[std::path::PathBuf],
) -> Option<String> {
    if roots.is_empty() {
        return None;
    }
    let clean = clean_absolute_path(Path::new(target))?;
    if !has_local_media_extension(&clean) {
        return None;
    }
    roots
        .iter()
        .filter_map(|root| clean_absolute_path(root))
        .any(|root| clean.starts_with(&root))
        .then(|| clean.to_string_lossy().into_owned())
}

#[must_use]
pub(crate) fn local_target_lexical(contents: &str, roots: &[std::path::PathBuf]) -> Option<String> {
    let line = first_usable_line(contents)?;
    validate_local_target_lexical(&line, roots)
}

#[must_use]
pub(crate) fn validate_local_target(target: &str, roots: &[std::path::PathBuf]) -> Option<String> {
    if roots.is_empty() {
        return None;
    }
    let path = Path::new(target);
    if !has_local_media_extension(path) {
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
    local_target(contents, roots).or_else(|| remote_target(contents))
}

/// Reads an approved local target, or a remote target when probing allows it.
pub(crate) async fn read_target(
    path: &str,
    roots: &[std::path::PathBuf],
    allow_remote: bool,
) -> Option<String> {
    read_target_for_scan(path, roots, allow_remote, true).await
}

/// Reads a `.strm` target during library scanning. When `verify_local` is
/// `false`, local paths are validated lexically against `roots` so scanning a
/// library of cloud-mount `.strm` shortcuts never blocks on FUSE syscalls.
pub(crate) async fn read_target_for_scan(
    path: &str,
    roots: &[std::path::PathBuf],
    allow_remote: bool,
    verify_local: bool,
) -> Option<String> {
    match tokio::fs::read_to_string(path).await {
        Ok(contents) => {
            let local = if verify_local {
                local_target(&contents, roots)
            } else {
                local_target_lexical(&contents, roots)
            };
            local.or_else(|| allow_remote.then(|| remote_target(&contents)).flatten())
        }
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

    #[test]
    fn lexical_local_target_validates_without_touching_disk() {
        let roots = vec![std::path::PathBuf::from("/mnt/cloud/115")];
        assert_eq!(
            local_target_lexical("/mnt/cloud/115/movies/sample.mp4\n", &roots).as_deref(),
            Some("/mnt/cloud/115/movies/sample.mp4")
        );
        assert!(local_target_lexical("/mnt/cloud/115/../etc/passwd.mp4", &roots).is_none());
        assert!(local_target_lexical("/mnt/cloud/115/readme.txt", &roots).is_none());
        assert!(local_target_lexical("/etc/other/sample.mp4", &roots).is_none());
        assert!(local_target_lexical("/mnt/cloud/115/movies/sample.mp4", &[]).is_none());
    }
}
