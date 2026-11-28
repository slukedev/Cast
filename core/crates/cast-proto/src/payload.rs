//! Typed JSON payloads for the namespaces Cast uses.

use serde::{Deserialize, Serialize};

/// Outgoing request bodies.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Request<'a> {
    /// Open a virtual connection.
    Connect,
    /// Close a virtual connection.
    Close,
    /// Keep-alive probe.
    Ping,
    /// Keep-alive answer.
    Pong,
    /// Ask for receiver status.
    GetStatus {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
    },
    /// Launch an application.
    Launch {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Receiver application id.
        #[serde(rename = "appId")]
        app_id: &'a str,
    },
    /// Stop an application session.
    Stop {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Session to stop.
        #[serde(rename = "sessionId")]
        session_id: &'a str,
    },
    /// Set device volume or mute.
    SetVolume {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Volume change.
        volume: VolumeChange,
    },
    /// Load media on the Default Media Receiver.
    Load {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Start playing as soon as possible.
        autoplay: bool,
        /// What to play.
        media: MediaInfo<'a>,
        /// Start position in seconds, used when reloading after a network change.
        #[serde(rename = "currentTime", skip_serializing_if = "Option::is_none")]
        current_time: Option<f64>,
    },
    /// Stop the media session without stopping the receiver application.
    #[serde(rename = "STOP")]
    StopMedia {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Media session id from `MEDIA_STATUS`.
        #[serde(rename = "mediaSessionId")]
        media_session_id: i64,
    },
    /// Pause playback.
    Pause {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Media session id from `MEDIA_STATUS`.
        #[serde(rename = "mediaSessionId")]
        media_session_id: i64,
    },
    /// Resume playback.
    Play {
        /// Correlation id.
        #[serde(rename = "requestId")]
        request_id: u32,
        /// Media session id from `MEDIA_STATUS`.
        #[serde(rename = "mediaSessionId")]
        media_session_id: i64,
    },
}

/// Serializes a request to its JSON payload.
pub fn to_json(request: &Request<'_>) -> Result<String, serde_json::Error> {
    serde_json::to_string(request)
}

/// Partial volume update. Unset fields are left alone by the device.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct VolumeChange {
    /// Level from 0.0 to 1.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub level: Option<f32>,
    /// Mute state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub muted: Option<bool>,
}

/// Media description for `LOAD`.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct MediaInfo<'a> {
    /// URL the receiver fetches.
    #[serde(rename = "contentId")]
    pub content_id: &'a str,
    /// MIME type, for example `application/x-mpegURL`.
    #[serde(rename = "contentType")]
    pub content_type: &'a str,
    /// `LIVE` or `BUFFERED`.
    #[serde(rename = "streamType")]
    pub stream_type: &'a str,
}

/// Incoming message envelope. Unknown fields are ignored.
#[derive(Debug, Clone, Deserialize, Default)]
pub struct Incoming {
    /// Message type.
    #[serde(rename = "type", default)]
    pub kind: String,
    /// Correlation id echoed by the device.
    #[serde(rename = "requestId", default)]
    pub request_id: Option<u32>,
    /// Present on `RECEIVER_STATUS`.
    #[serde(default)]
    pub status: Option<serde_json::Value>,
    /// Failure reason on `LAUNCH_ERROR` and similar.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A running receiver application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppSession {
    /// Application id.
    pub app_id: String,
    /// Session id, needed to stop the app.
    pub session_id: String,
    /// Destination for media-namespace messages.
    pub transport_id: String,
}

/// Whether an application shows up in a `RECEIVER_STATUS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppPresence {
    /// The application is listed.
    Running,
    /// Other applications are listed and this one is not: something else took the device.
    Replaced,
    /// No applications are listed: the app ended, or the status only reports volume.
    Unlisted,
}

/// Device volume as reported by `RECEIVER_STATUS`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Volume {
    /// Level from 0.0 to 1.0.
    pub level: f32,
    /// Mute state.
    pub muted: bool,
}

impl Incoming {
    /// Parses a payload, treating malformed JSON as an empty message.
    pub fn parse(text: &str) -> Self {
        serde_json::from_str(text).unwrap_or_default()
    }

    /// Finds a running application by id in a `RECEIVER_STATUS`.
    pub fn app(&self, app_id: &str) -> Option<AppSession> {
        let apps = self.status.as_ref()?.get("applications")?.as_array()?;
        apps.iter().find_map(|a| {
            if a.get("appId")?.as_str()? != app_id {
                return None;
            }
            Some(AppSession {
                app_id: app_id.to_owned(),
                session_id: a.get("sessionId")?.as_str()?.to_owned(),
                transport_id: a.get("transportId")?.as_str()?.to_owned(),
            })
        })
    }

    /// What a `RECEIVER_STATUS` says about application `app_id`. A status that lists no applications
    /// at all is also what a volume change looks like, so it cannot by itself prove the app ended.
    pub fn presence(&self, app_id: &str) -> AppPresence {
        let listed = self
            .status
            .as_ref()
            .and_then(|s| s.get("applications"))
            .and_then(serde_json::Value::as_array);
        match listed {
            Some(apps)
                if apps.iter().any(|a| {
                    a.get("appId").and_then(serde_json::Value::as_str) == Some(app_id)
                }) =>
            {
                AppPresence::Running
            }
            Some(apps) if !apps.is_empty() => AppPresence::Replaced,
            _ => AppPresence::Unlisted,
        }
    }

    /// Device volume from a `RECEIVER_STATUS`.
    #[allow(clippy::cast_possible_truncation)]
    pub fn volume(&self) -> Option<Volume> {
        let v = self.status.as_ref()?.get("volume")?;
        Some(Volume {
            level: v.get("level")?.as_f64()? as f32,
            muted: v
                .get("muted")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false),
        })
    }

    /// Why the player went idle, from a `MEDIA_STATUS`.
    pub fn idle_reason(&self) -> Option<String> {
        let entry = self.status.as_ref()?.as_array()?.first()?;
        Some(entry.get("idleReason")?.as_str()?.to_owned())
    }

    /// Playback position in seconds from a `MEDIA_STATUS`.
    pub fn current_time(&self) -> Option<f64> {
        let t = self
            .status
            .as_ref()?
            .as_array()?
            .first()?
            .get("currentTime")?
            .as_f64()?;
        (t.is_finite() && t >= 0.0).then_some(t)
    }

    /// Player state and media session id from a `MEDIA_STATUS`.
    pub fn player_state(&self) -> Option<(String, i64)> {
        let entry = self.status.as_ref()?.as_array()?.first()?;
        Some((
            entry.get("playerState")?.as_str()?.to_owned(),
            entry.get("mediaSessionId")?.as_i64()?,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_launch() {
        let json = serde_json::to_string(&Request::Launch {
            request_id: 7,
            app_id: "CC1AD845",
        })
        .unwrap();
        assert_eq!(
            json,
            r#"{"type":"LAUNCH","requestId":7,"appId":"CC1AD845"}"#
        );
    }

    #[test]
    fn omits_unset_volume_fields() {
        let json = serde_json::to_string(&VolumeChange {
            level: Some(0.5),
            muted: None,
        })
        .unwrap();
        assert_eq!(json, r#"{"level":0.5}"#);
    }

    #[test]
    fn finds_the_launched_app() {
        let msg = Incoming::parse(
            r#"{"type":"RECEIVER_STATUS","requestId":2,"status":{"applications":[{"appId":"CC1AD845","sessionId":"s1","transportId":"t1"}],"volume":{"level":0.3,"muted":false}}}"#,
        );
        let app = msg.app("CC1AD845").unwrap();
        assert_eq!(
            (app.session_id.as_str(), app.transport_id.as_str()),
            ("s1", "t1")
        );
        assert!((msg.volume().unwrap().level - 0.3).abs() < f32::EPSILON);
    }

    #[test]
    fn a_volume_only_status_does_not_say_the_app_ended() {
        let volume = Incoming::parse(
            r#"{"type":"RECEIVER_STATUS","status":{"volume":{"level":0.3,"muted":true}}}"#,
        );
        assert_eq!(volume.presence("0F5096E8"), AppPresence::Unlisted);
        assert!(volume.volume().unwrap().muted);
        let empty = Incoming::parse(r#"{"type":"RECEIVER_STATUS","status":{"applications":[]}}"#);
        assert_eq!(empty.presence("0F5096E8"), AppPresence::Unlisted);
        let other = Incoming::parse(
            r#"{"type":"RECEIVER_STATUS","status":{"applications":[{"appId":"CC1AD845","sessionId":"s","transportId":"t"}]}}"#,
        );
        assert_eq!(other.presence("0F5096E8"), AppPresence::Replaced);
        assert_eq!(other.presence("CC1AD845"), AppPresence::Running);
    }

    #[test]
    fn malformed_json_is_an_empty_message() {
        assert_eq!(Incoming::parse("not json").kind, "");
    }

    #[test]
    fn serializes_load_with_and_without_position() {
        let media = MediaInfo {
            content_id: "http://x/y",
            content_type: "video/mp4",
            stream_type: "BUFFERED",
        };
        let plain = to_json(&Request::Load {
            request_id: 1,
            autoplay: true,
            media: media.clone(),
            current_time: None,
        })
        .unwrap();
        assert!(!plain.contains("currentTime"));
        let resumed = to_json(&Request::Load {
            request_id: 1,
            autoplay: true,
            media,
            current_time: Some(12.5),
        })
        .unwrap();
        assert!(resumed.contains(r#""currentTime":12.5"#));
    }

    #[test]
    fn media_stop_uses_the_stop_tag() {
        let json = to_json(&Request::StopMedia {
            request_id: 3,
            media_session_id: 9,
        })
        .unwrap();
        assert_eq!(json, r#"{"type":"STOP","requestId":3,"mediaSessionId":9}"#);
    }

    #[test]
    fn rejects_hostile_positions() {
        let msg = Incoming::parse(
            r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":4,"playerState":"PLAYING","currentTime":-5}]}"#,
        );
        assert_eq!(msg.current_time(), None);
        let msg = Incoming::parse(
            r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":4,"playerState":"PLAYING","currentTime":3.25}]}"#,
        );
        assert_eq!(msg.current_time(), Some(3.25));
    }

    #[test]
    fn wrong_shapes_never_panic() {
        for text in [
            "",
            "null",
            "[]",
            r#"{"type":5}"#,
            r#"{"type":"RECEIVER_STATUS","status":{"applications":"x"}}"#,
            r#"{"type":"MEDIA_STATUS","status":[1,2,3]}"#,
            r#"{"type":"MEDIA_STATUS","status":{"mediaSessionId":"a"}}"#,
        ] {
            let msg = Incoming::parse(text);
            let _ = (
                msg.app("CC1AD845"),
                msg.volume(),
                msg.player_state(),
                msg.idle_reason(),
                msg.current_time(),
            );
        }
    }

    #[test]
    fn reads_media_status() {
        let msg = Incoming::parse(
            r#"{"type":"MEDIA_STATUS","status":[{"mediaSessionId":4,"playerState":"BUFFERING"}]}"#,
        );
        assert_eq!(msg.player_state(), Some(("BUFFERING".into(), 4)));
    }
}
