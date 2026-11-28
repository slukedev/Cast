//! Fragmented MP4 for HLS: one init segment, then `moof` + `mdat` media segments.
//!
//! Video is H.264 in AVCC form (length-prefixed NAL units) as `VideoToolbox` emits it; audio is raw
//! AAC-LC access units. Timestamps are microseconds on the caller side and converted to each
//! track's timescale here.

mod boxes;
mod segmenter;

pub use segmenter::{LiveSegmenter, Segment, SegmenterConfig};

use bytes::Bytes;

/// Muxer failures.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MuxError {
    /// Parameter sets are required to build the init segment.
    #[error("missing H.264 parameter sets")]
    MissingParameterSets,
    /// A segment needs at least one sample.
    #[error("empty segment")]
    EmptySegment,
    /// A stream parameter is outside what the container can express.
    #[error("invalid stream parameters: {0}")]
    InvalidConfig(&'static str),
    /// A segment would not fit the 32 bit box sizes.
    #[error("segment too large")]
    TooLarge,
}

/// H.264 stream parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoConfig {
    /// Picture width in pixels.
    pub width: u16,
    /// Picture height in pixels.
    pub height: u16,
    /// Sequence parameter set NAL unit without start code or length.
    pub sps: Vec<u8>,
    /// Picture parameter set NAL unit without start code or length.
    pub pps: Vec<u8>,
}

/// AAC-LC stream parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioConfig {
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// Channel count.
    pub channels: u8,
}

/// One encoded access unit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sample {
    /// Encoded bytes (AVCC for video, raw AAC for audio).
    pub data: Bytes,
    /// Presentation time in microseconds.
    pub pts_us: i64,
    /// Duration in microseconds.
    pub duration_us: u32,
    /// Sync sample flag.
    pub is_keyframe: bool,
}

/// Largest H.264 parameter set accepted, far above anything an encoder produces.
const MAX_PARAMETER_SET: usize = 1024;

/// Track ids used in every segment.
pub const VIDEO_TRACK: u32 = 1;
/// Audio track id.
pub const AUDIO_TRACK: u32 = 2;
/// Video timescale (90 kHz).
pub const VIDEO_TIMESCALE: u32 = 90_000;

/// Builds init and media segments.
#[derive(Debug, Clone)]
pub struct Muxer {
    video: VideoConfig,
    audio: Option<AudioConfig>,
}

impl Muxer {
    /// Creates a muxer. Audio is optional.
    pub fn new(video: VideoConfig, audio: Option<AudioConfig>) -> Result<Self, MuxError> {
        if video.sps.is_empty() || video.pps.is_empty() {
            return Err(MuxError::MissingParameterSets);
        }
        if video.sps.len() < 4
            || video.sps.len() > MAX_PARAMETER_SET
            || video.pps.len() > MAX_PARAMETER_SET
        {
            return Err(MuxError::InvalidConfig("parameter set size"));
        }
        if video.width == 0 || video.height == 0 {
            return Err(MuxError::InvalidConfig("picture size"));
        }
        if let Some(a) = &audio
            && (a.sample_rate == 0 || a.sample_rate > 192_000 || !(1..=8).contains(&a.channels))
        {
            return Err(MuxError::InvalidConfig("audio format"));
        }
        Ok(Self { video, audio })
    }

    /// `ftyp` + `moov` for the stream.
    pub fn init_segment(&self) -> Bytes {
        boxes::init_segment(&self.video, self.audio.as_ref())
    }

    /// One `moof` + `mdat` fragment holding the given samples, which must be in decode order.
    pub fn media_segment(
        &self,
        sequence: u32,
        video: &[Sample],
        audio: &[Sample],
    ) -> Result<Bytes, MuxError> {
        if video.is_empty() && audio.is_empty() {
            return Err(MuxError::EmptySegment);
        }
        let audio_rate = self.audio.as_ref().map_or(0, |a| a.sample_rate);
        boxes::media_segment(sequence, video, audio, audio_rate)
    }

    /// Audio parameters, if any.
    pub fn audio(&self) -> Option<&AudioConfig> {
        self.audio.as_ref()
    }
}

#[cfg(test)]
mod tests;
