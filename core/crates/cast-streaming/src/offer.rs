//! `OFFER` and `ANSWER` messages of the `urn:x-cast:com.google.cast.webrtc` namespace.
//!
//! The sender offers one H.264 video stream and optionally one audio stream, each with its own
//! SSRC, AES key and IV mask. The receiver answers with the streams it accepts (`sendIndexes`),
//! the UDP port to send to and its own SSRCs.

use serde::{Deserialize, Serialize};

use crate::{Error, crypto::FrameCipher, crypto::parse_hex16};

/// Payload type the Chrome sender uses for video.
pub const VIDEO_PAYLOAD_TYPE: u8 = 96;
/// Payload type the Chrome sender uses for audio.
pub const AUDIO_PAYLOAD_TYPE: u8 = 127;
/// RTP clock rate of video.
pub const VIDEO_CLOCK_RATE: u32 = 90_000;
/// RTP clock rate of Opus audio.
pub const AUDIO_CLOCK_RATE: u32 = 48_000;

/// Audio codecs a mirroring receiver accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    /// Opus at 48 kHz.
    Opus,
    /// AAC Enhanced Low Delay.
    AacEld,
}

impl AudioCodec {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Opus => "opus",
            Self::AacEld => "aac_eld",
        }
    }
}

/// Video the sender will produce.
#[derive(Debug, Clone)]
pub struct VideoOffer {
    /// Largest frame width.
    pub width: u32,
    /// Largest frame height.
    pub height: u32,
    /// Maximum frame rate.
    pub fps: u32,
    /// Peak bitrate in bits per second.
    pub max_bitrate: u32,
}

/// Audio the sender will produce.
#[derive(Debug, Clone)]
pub struct AudioOffer {
    /// Codec of the frames.
    pub codec: AudioCodec,
    /// Channel count.
    pub channels: u8,
    /// Sample rate, also the RTP clock rate.
    pub sample_rate: u32,
    /// Bitrate in bits per second, 0 for unspecified.
    pub bitrate: u32,
}

/// Builder for an OFFER.
#[derive(Debug, Clone)]
pub struct OfferBuilder {
    /// Video stream to offer.
    pub video: Option<VideoOffer>,
    /// Audio stream to offer.
    pub audio: Option<AudioOffer>,
    /// Playout buffer the receiver should start with, milliseconds.
    pub target_delay_ms: u32,
    /// Offer the adaptive playout delay RTP extension.
    pub adaptive_delay: bool,
}

#[derive(Serialize)]
struct Resolution {
    width: u32,
    height: u32,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct VideoStreamJson {
    index: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    codec_name: &'static str,
    rtp_profile: &'static str,
    rtp_payload_type: u8,
    ssrc: u32,
    max_frame_rate: String,
    time_base: String,
    max_bit_rate: u32,
    target_delay: u32,
    aes_key: String,
    aes_iv_mask: String,
    resolutions: Vec<Resolution>,
    receiver_rtcp_event_log: bool,
    rtp_extensions: Vec<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AudioStreamJson {
    index: u32,
    #[serde(rename = "type")]
    kind: &'static str,
    codec_name: &'static str,
    rtp_profile: &'static str,
    rtp_payload_type: u8,
    ssrc: u32,
    bit_rate: u32,
    time_base: String,
    channels: u8,
    target_delay: u32,
    aes_key: String,
    aes_iv_mask: String,
    receiver_rtcp_event_log: bool,
    rtp_extensions: Vec<&'static str>,
}

#[derive(Serialize)]
#[serde(untagged)]
enum StreamJson {
    Video(VideoStreamJson),
    Audio(AudioStreamJson),
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferBody {
    cast_mode: &'static str,
    receiver_get_status: bool,
    supported_streams: Vec<StreamJson>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OfferMessage {
    #[serde(rename = "type")]
    kind: &'static str,
    seq_num: u32,
    offer: OfferBody,
}

/// What the sender chose for one offered stream.
#[derive(Debug, Clone)]
pub struct StreamSecrets {
    /// Position in `supportedStreams`.
    pub index: u32,
    /// Sender SSRC.
    pub ssrc: u32,
    /// Payload type.
    pub payload_type: u8,
    /// RTP clock rate.
    pub clock_rate: u32,
    /// Encryption for this stream.
    pub cipher: FrameCipher,
}

/// An OFFER that has been built and is waiting for its ANSWER.
#[derive(Debug, Clone)]
pub struct PendingOffer {
    seq_num: u32,
    json: String,
    video: Option<StreamSecrets>,
    audio: Option<(StreamSecrets, AudioCodec)>,
}

impl OfferBuilder {
    /// Builds the OFFER JSON with fresh SSRCs and keys. `seq_num` correlates the ANSWER.
    pub fn build(&self, seq_num: u32) -> Result<PendingOffer, Error> {
        if self.video.is_none() && self.audio.is_none() {
            return Err(Error::Config("an offer needs at least one stream"));
        }
        let extensions = if self.adaptive_delay {
            vec!["adaptive_playout_delay"]
        } else {
            vec![]
        };
        let mut streams = Vec::new();
        let mut video = None;
        let mut audio = None;
        let first_ssrc: u32 = rand::random_range(1..0x4000_0000);
        if let Some(v) = &self.video {
            if v.width == 0 || v.height == 0 || v.fps == 0 || v.fps > 120 {
                return Err(Error::Config("video size or frame rate out of range"));
            }
            let secrets = StreamSecrets {
                index: 0,
                ssrc: first_ssrc,
                payload_type: VIDEO_PAYLOAD_TYPE,
                clock_rate: VIDEO_CLOCK_RATE,
                cipher: FrameCipher::random(),
            };
            streams.push(StreamJson::Video(VideoStreamJson {
                index: secrets.index,
                kind: "video_source",
                codec_name: "h264",
                rtp_profile: "cast",
                rtp_payload_type: secrets.payload_type,
                ssrc: secrets.ssrc,
                max_frame_rate: format!("{}/1000", v.fps * 1000),
                time_base: format!("1/{VIDEO_CLOCK_RATE}"),
                max_bit_rate: v.max_bitrate,
                target_delay: self.target_delay_ms,
                aes_key: secrets.cipher.key_hex(),
                aes_iv_mask: secrets.cipher.iv_mask_hex(),
                resolutions: vec![Resolution {
                    width: v.width,
                    height: v.height,
                }],
                receiver_rtcp_event_log: false,
                rtp_extensions: extensions.clone(),
            }));
            video = Some(secrets);
        }
        if let Some(a) = &self.audio {
            if a.channels == 0 || a.sample_rate == 0 {
                return Err(Error::Config("audio channels or rate out of range"));
            }
            let secrets = StreamSecrets {
                index: u32::from(video.is_some()),
                ssrc: first_ssrc.wrapping_add(1),
                payload_type: AUDIO_PAYLOAD_TYPE,
                clock_rate: a.sample_rate,
                cipher: FrameCipher::random(),
            };
            streams.push(StreamJson::Audio(AudioStreamJson {
                index: secrets.index,
                kind: "audio_source",
                codec_name: a.codec.wire_name(),
                rtp_profile: "cast",
                rtp_payload_type: secrets.payload_type,
                ssrc: secrets.ssrc,
                bit_rate: a.bitrate,
                time_base: format!("1/{}", a.sample_rate),
                channels: a.channels,
                target_delay: self.target_delay_ms,
                aes_key: secrets.cipher.key_hex(),
                aes_iv_mask: secrets.cipher.iv_mask_hex(),
                receiver_rtcp_event_log: false,
                rtp_extensions: extensions.clone(),
            }));
            audio = Some((secrets, a.codec));
        }
        let json = serde_json::to_string(&OfferMessage {
            kind: "OFFER",
            seq_num,
            offer: OfferBody {
                cast_mode: "mirroring",
                receiver_get_status: true,
                supported_streams: streams,
            },
        })?;
        Ok(PendingOffer {
            seq_num,
            json,
            video,
            audio,
        })
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerBody {
    udp_port: Option<u32>,
    #[serde(default)]
    send_indexes: Vec<u32>,
    #[serde(default)]
    ssrcs: Vec<u32>,
}

#[derive(Deserialize)]
struct AnswerError {
    code: Option<i64>,
    description: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerMessage {
    #[serde(rename = "type")]
    kind: String,
    seq_num: Option<u32>,
    result: Option<String>,
    answer: Option<AnswerBody>,
    error: Option<AnswerError>,
}

/// A stream the receiver accepted.
#[derive(Debug, Clone)]
pub struct AcceptedStream {
    /// What the sender chose for it.
    pub secrets: StreamSecrets,
    /// The receiver's SSRC for feedback about this stream, when it said.
    pub receiver_ssrc: Option<u32>,
}

/// The outcome of a successful negotiation.
#[derive(Debug, Clone)]
pub struct Negotiated {
    /// UDP port on the receiver for RTP and RTCP.
    pub udp_port: u16,
    /// Accepted video stream.
    pub video: Option<AcceptedStream>,
    /// Accepted audio stream.
    pub audio: Option<(AcceptedStream, AudioCodec)>,
}

/// Quick check of an incoming webrtc namespace message: is it the ANSWER to `seq_num`?
pub fn is_answer_for(text: &str, seq_num: u32) -> bool {
    serde_json::from_str::<AnswerMessage>(text)
        .is_ok_and(|m| m.kind == "ANSWER" && m.seq_num == Some(seq_num))
}

impl PendingOffer {
    /// JSON text to send on the webrtc namespace.
    pub fn json(&self) -> &str {
        &self.json
    }

    /// Correlation number of the offer.
    pub fn seq_num(&self) -> u32 {
        self.seq_num
    }

    /// Interprets the receiver's ANSWER.
    pub fn accept(&self, answer_json: &str) -> Result<Negotiated, Error> {
        let message: AnswerMessage = serde_json::from_str(answer_json)?;
        if message.kind != "ANSWER" || message.seq_num != Some(self.seq_num) {
            return Err(Error::InvalidAnswer("not the answer to this offer".into()));
        }
        if message.result.as_deref() != Some("ok") {
            let e = message.error.unwrap_or(AnswerError {
                code: None,
                description: None,
            });
            return Err(Error::OfferRejected {
                code: e.code.unwrap_or(0),
                description: e.description.unwrap_or_default(),
            });
        }
        let body = message
            .answer
            .ok_or_else(|| Error::InvalidAnswer("missing answer body".into()))?;
        let udp_port = body
            .udp_port
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p != 0)
            .ok_or_else(|| Error::InvalidAnswer("missing or invalid udpPort".into()))?;
        let receiver_ssrc = |slot: usize| body.ssrcs.get(slot).copied();
        let mut video = None;
        let mut audio = None;
        for (slot, index) in body.send_indexes.iter().enumerate() {
            if let Some(v) = self.video.as_ref().filter(|v| v.index == *index) {
                video = Some(AcceptedStream {
                    secrets: v.clone(),
                    receiver_ssrc: receiver_ssrc(slot),
                });
            } else if let Some((a, codec)) = self.audio.as_ref().filter(|(a, _)| a.index == *index)
            {
                audio = Some((
                    AcceptedStream {
                        secrets: a.clone(),
                        receiver_ssrc: receiver_ssrc(slot),
                    },
                    *codec,
                ));
            } else {
                return Err(Error::InvalidAnswer(format!(
                    "receiver chose stream {index} which was not offered"
                )));
            }
        }
        if video.is_none() && audio.is_none() {
            return Err(Error::InvalidAnswer("receiver accepted no stream".into()));
        }
        if self.video.is_some() && video.is_none() {
            return Err(Error::InvalidAnswer(
                "receiver declined the video stream".into(),
            ));
        }
        Ok(Negotiated {
            udp_port,
            video,
            audio,
        })
    }
}

/// Parses the key and IV mask the receiver side of a test needs from an OFFER.
pub fn parse_offer_cipher(stream: &serde_json::Value) -> Option<FrameCipher> {
    Some(FrameCipher::new(
        parse_hex16(stream.get("aesKey")?.as_str()?)?,
        parse_hex16(stream.get("aesIvMask")?.as_str()?)?,
    ))
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::similar_names
)]
mod tests {
    use super::*;

    fn builder() -> OfferBuilder {
        OfferBuilder {
            video: Some(VideoOffer {
                width: 1920,
                height: 1080,
                fps: 30,
                max_bitrate: 8_000_000,
            }),
            audio: Some(AudioOffer {
                codec: AudioCodec::Opus,
                channels: 2,
                sample_rate: 48_000,
                bitrate: 128_000,
            }),
            target_delay_ms: 200,
            adaptive_delay: true,
        }
    }

    fn value(offer: &PendingOffer) -> serde_json::Value {
        serde_json::from_str(offer.json()).unwrap()
    }

    #[test]
    fn the_offer_has_the_documented_shape() {
        let offer = builder().build(42).unwrap();
        let v = value(&offer);
        assert_eq!(v["type"], "OFFER");
        assert_eq!(v["seqNum"], 42);
        assert_eq!(v["offer"]["castMode"], "mirroring");
        assert_eq!(v["offer"]["receiverGetStatus"], true);
        let streams = v["offer"]["supportedStreams"].as_array().unwrap();
        assert_eq!(streams.len(), 2);
        let video = &streams[0];
        assert_eq!(video["type"], "video_source");
        assert_eq!(video["codecName"], "h264");
        assert_eq!(video["rtpProfile"], "cast");
        assert_eq!(video["rtpPayloadType"], 96);
        assert_eq!(video["timeBase"], "1/90000");
        assert_eq!(video["maxFrameRate"], "30000/1000");
        assert_eq!(video["targetDelay"], 200);
        assert_eq!(video["resolutions"][0]["width"], 1920);
        assert_eq!(video["rtpExtensions"][0], "adaptive_playout_delay");
        let audio = &streams[1];
        assert_eq!(audio["type"], "audio_source");
        assert_eq!(audio["codecName"], "opus");
        assert_eq!(audio["rtpPayloadType"], 127);
        assert_eq!(audio["timeBase"], "1/48000");
        assert_eq!(audio["channels"], 2);
        assert_eq!(audio["index"], 1);
    }

    #[test]
    fn keys_are_unique_per_stream_and_per_offer() {
        let a = value(&builder().build(1).unwrap());
        let b = value(&builder().build(1).unwrap());
        let key = |v: &serde_json::Value, i: usize| {
            v["offer"]["supportedStreams"][i]["aesKey"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert_eq!(key(&a, 0).len(), 32);
        assert_ne!(key(&a, 0), key(&a, 1));
        assert_ne!(key(&a, 0), key(&b, 0));
        let ssrc = |i: usize| a["offer"]["supportedStreams"][i]["ssrc"].as_u64().unwrap();
        assert_ne!(ssrc(0), ssrc(1));
    }

    #[test]
    fn video_only_and_audio_only_offers_index_from_zero() {
        let mut b = builder();
        b.video = None;
        let v = value(&b.build(1).unwrap());
        assert_eq!(v["offer"]["supportedStreams"][0]["index"], 0);
        b.audio = None;
        assert!(b.build(1).is_err());
    }

    #[test]
    fn invalid_media_parameters_are_refused() {
        let mut b = builder();
        b.video.as_mut().unwrap().fps = 0;
        assert!(b.build(1).is_err());
        let mut b = builder();
        b.video.as_mut().unwrap().width = 0;
        assert!(b.build(1).is_err());
        let mut b = builder();
        b.audio.as_mut().unwrap().channels = 0;
        assert!(b.build(1).is_err());
    }

    fn answer(seq: u32, body: &str) -> String {
        format!(r#"{{"type":"ANSWER","seqNum":{seq},"result":"ok","answer":{body}}}"#)
    }

    #[test]
    fn an_answer_accepting_both_streams_is_parsed() {
        let offer = builder().build(5).unwrap();
        let n = offer
            .accept(&answer(
                5,
                r#"{"castMode":"mirroring","udpPort":54321,"sendIndexes":[0,1],"ssrcs":[900,901],"receiverGetStatus":true}"#,
            ))
            .unwrap();
        assert_eq!(n.udp_port, 54321);
        let v = n.video.unwrap();
        assert_eq!(v.receiver_ssrc, Some(900));
        assert_eq!(v.secrets.index, 0);
        let (a, codec) = n.audio.unwrap();
        assert_eq!(a.receiver_ssrc, Some(901));
        assert_eq!(codec, AudioCodec::Opus);
    }

    #[test]
    fn a_video_only_answer_drops_the_audio() {
        let offer = builder().build(5).unwrap();
        let n = offer
            .accept(&answer(
                5,
                r#"{"udpPort":1234,"sendIndexes":[0],"ssrcs":[9]}"#,
            ))
            .unwrap();
        assert!(n.video.is_some());
        assert!(n.audio.is_none());
    }

    #[test]
    fn an_answer_declining_video_fails() {
        let offer = builder().build(5).unwrap();
        let err = offer
            .accept(&answer(5, r#"{"udpPort":1234,"sendIndexes":[1]}"#))
            .unwrap_err();
        assert!(matches!(err, Error::InvalidAnswer(_)));
    }

    #[test]
    fn rejections_carry_the_receivers_reason() {
        let offer = builder().build(5).unwrap();
        let err = offer
            .accept(r#"{"type":"ANSWER","seqNum":5,"result":"error","error":{"code":12,"description":"no codec"}}"#)
            .unwrap_err();
        assert!(
            matches!(err, Error::OfferRejected { code: 12, ref description } if description == "no codec")
        );
    }

    #[test]
    fn mismatched_or_malformed_answers_are_refused() {
        let offer = builder().build(5).unwrap();
        assert!(
            offer
                .accept(&answer(6, r#"{"udpPort":1,"sendIndexes":[0]}"#))
                .is_err()
        );
        assert!(offer.accept("{").is_err());
        assert!(offer.accept(&answer(5, r#"{"sendIndexes":[0]}"#)).is_err());
        assert!(
            offer
                .accept(&answer(5, r#"{"udpPort":70000,"sendIndexes":[0]}"#))
                .is_err()
        );
        assert!(
            offer
                .accept(&answer(5, r#"{"udpPort":0,"sendIndexes":[0]}"#))
                .is_err()
        );
        assert!(
            offer
                .accept(&answer(5, r#"{"udpPort":9,"sendIndexes":[7]}"#))
                .is_err()
        );
        assert!(
            offer
                .accept(&answer(5, r#"{"udpPort":9,"sendIndexes":[]}"#))
                .is_err()
        );
        assert!(
            offer
                .accept(r#"{"type":"STATUS_RESPONSE","seqNum":5}"#)
                .is_err()
        );
    }

    #[test]
    fn answers_are_recognised_by_sequence_number() {
        assert!(is_answer_for(&answer(3, "{}"), 3));
        assert!(!is_answer_for(&answer(3, "{}"), 4));
        assert!(!is_answer_for("garbage", 3));
        assert!(!is_answer_for(r#"{"type":"PING","seqNum":3}"#, 3));
    }

    #[test]
    fn the_cipher_in_the_offer_is_recoverable_for_a_receiver() {
        let offer = builder().build(1).unwrap();
        let v = value(&offer);
        let cipher = parse_offer_cipher(&v["offer"]["supportedStreams"][0]).unwrap();
        let mut a = [1u8; 32];
        cipher.apply(3, &mut a);
        let mut b = [1u8; 32];
        offer.video.as_ref().unwrap().cipher.apply(3, &mut b);
        assert_eq!(a, b);
    }
}
