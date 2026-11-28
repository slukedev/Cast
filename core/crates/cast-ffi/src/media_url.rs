//! Validation for URLs and content types that are handed to the device unchanged.

use std::str::FromStr;

use http::Uri;

use crate::error::CastError;

const MAX_URL_LEN: usize = 2048;
const MAX_CONTENT_TYPE_LEN: usize = 128;

fn bad(message: &str) -> CastError {
    CastError::BadUrl {
        message: message.into(),
    }
}

/// Accepts only absolute `http` or `https` URLs without credentials, control characters or
/// whitespace. The device, not this Mac, fetches the URL; the checks keep malformed input and
/// other schemes (`file:`, `javascript:`) away from the receiver.
pub fn validate_url(url: &str) -> Result<String, CastError> {
    let url = url.trim();
    if url.is_empty() || url.len() > MAX_URL_LEN {
        return Err(bad("empty or longer than 2048 bytes"));
    }
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(bad("contains whitespace or control characters"));
    }
    let uri = Uri::from_str(url).map_err(|_| bad("not a valid URL"))?;
    match uri.scheme_str() {
        Some(s) if s.eq_ignore_ascii_case("http") || s.eq_ignore_ascii_case("https") => {}
        _ => return Err(bad("only http and https are supported")),
    }
    let authority = uri.authority().ok_or_else(|| bad("missing host"))?;
    if authority.as_str().contains('@') {
        return Err(bad("credentials in the URL are not allowed"));
    }
    if authority.host().is_empty() {
        return Err(bad("missing host"));
    }
    Ok(url.to_owned())
}

fn guess(path: &str) -> &'static str {
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|name| name.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "m3u8" | "m3u" => "application/x-mpegURL",
        "mpd" => "application/dash+xml",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "oga" | "opus" => "audio/ogg",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => "video/mp4",
    }
}

/// The content type to send: the caller's when it is well formed, otherwise a guess from the
/// URL's extension (`video/mp4` when there is nothing to go on).
pub fn content_type_for(url: &str, given: &str) -> Result<String, CastError> {
    let given = given.trim();
    if given.is_empty() {
        let path = Uri::from_str(url)
            .map(|u| u.path().to_owned())
            .unwrap_or_default();
        return Ok(guess(&path).to_owned());
    }
    let well_formed = given.len() <= MAX_CONTENT_TYPE_LEN
        && given
            .split_once('/')
            .is_some_and(|(kind, sub)| !kind.is_empty() && !sub.is_empty())
        && given.bytes().all(|b| b.is_ascii_graphic() || b == b' ');
    if well_formed {
        Ok(given.to_owned())
    } else {
        Err(bad("malformed content type"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_http_and_https() {
        assert!(validate_url("http://192.168.1.5:8080/a/b.mp4?x=1").is_ok());
        assert!(validate_url("HTTPS://example.com/live.m3u8").is_ok());
        assert_eq!(
            validate_url("  https://e.com/x  ").unwrap(),
            "https://e.com/x"
        );
    }

    #[test]
    fn rejects_other_schemes_and_malformed_input() {
        for bad in [
            "",
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ftp://e.com/x",
            "//e.com/x",
            "/relative/path",
            "https://",
            "https://user:pw@e.com/x",
            "https://e.com/a b",
            "https://e.com/\u{7}",
            "https://e.com/\nHost: x",
            "not a url",
        ] {
            assert!(validate_url(bad).is_err(), "{bad:?}");
        }
        assert!(validate_url(&format!("https://e.com/{}", "a".repeat(3000))).is_err());
    }

    #[test]
    fn guesses_content_types_from_the_extension() {
        let t = |u: &str| content_type_for(u, "").unwrap();
        assert_eq!(
            t("https://e.com/live/index.m3u8?token=1"),
            "application/x-mpegURL"
        );
        assert_eq!(t("https://e.com/a.WEBM"), "video/webm");
        assert_eq!(t("https://e.com/song.mp3"), "audio/mpeg");
        assert_eq!(t("https://e.com/noext"), "video/mp4");
        assert_eq!(t("https://e.com/dir.v2/noext"), "video/mp4");
    }

    #[test]
    fn explicit_content_types_are_checked_not_guessed() {
        assert_eq!(
            content_type_for("https://e.com/a.mp4", "video/webm").unwrap(),
            "video/webm"
        );
        for bad in [
            "video",
            "/mp4",
            "video/",
            "video/mp4\r\nX: y",
            &"a/".repeat(100),
        ] {
            assert!(
                content_type_for("https://e.com/a.mp4", bad).is_err(),
                "{bad:?}"
            );
        }
    }
}
