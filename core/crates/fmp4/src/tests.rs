use bytes::Bytes;

use super::*;

fn muxer(audio: bool) -> Muxer {
    Muxer::new(
        VideoConfig {
            width: 1920,
            height: 1080,
            sps: vec![0x67, 0x64, 0x00, 0x1f, 0xac],
            pps: vec![0x68, 0xee, 0x3c],
        },
        audio.then_some(AudioConfig {
            sample_rate: 48_000,
            channels: 2,
        }),
    )
    .unwrap()
}

fn sample(pts_us: i64, key: bool, len: usize) -> Sample {
    Sample {
        data: Bytes::from(vec![0xab; len]),
        pts_us,
        duration_us: 33_333,
        is_keyframe: key,
    }
}

fn top_level(mut data: &[u8]) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    while data.len() >= 8 {
        let len = u32::from_be_bytes(data[..4].try_into().unwrap()) as usize;
        out.push((String::from_utf8_lossy(&data[4..8]).into_owned(), len));
        data = &data[len..];
    }
    assert!(data.is_empty(), "boxes must tile the buffer exactly");
    out
}

#[test]
fn init_segment_is_ftyp_then_moov() {
    let init = muxer(true).init_segment();
    let names: Vec<_> = top_level(&init).into_iter().map(|b| b.0).collect();
    assert_eq!(names, ["ftyp", "moov"]);
}

#[test]
fn rejects_missing_parameter_sets() {
    let video = VideoConfig {
        width: 1,
        height: 1,
        sps: vec![],
        pps: vec![1],
    };
    assert_eq!(
        Muxer::new(video, None).unwrap_err(),
        MuxError::MissingParameterSets
    );
}

#[test]
fn media_segment_is_moof_then_mdat_sized_to_samples() {
    let segment = muxer(false)
        .media_segment(1, &[sample(0, true, 100), sample(33_333, false, 50)], &[])
        .unwrap();
    let boxes = top_level(&segment);
    assert_eq!(boxes[0].0, "moof");
    assert_eq!(boxes[1], ("mdat".to_owned(), 8 + 150));
}

#[test]
fn trun_data_offset_points_at_mdat_payload() {
    let segment = muxer(false)
        .media_segment(1, &[sample(0, true, 10)], &[])
        .unwrap();
    let moof_len = u32::from_be_bytes(segment[..4].try_into().unwrap()) as usize;
    let trun = segment.windows(4).position(|w| w == b"trun").unwrap();
    let offset = u32::from_be_bytes(segment[trun + 12..trun + 16].try_into().unwrap()) as usize;
    assert_eq!(offset, moof_len + 8);
}

#[test]
fn empty_segment_is_an_error() {
    assert_eq!(
        muxer(false).media_segment(1, &[], &[]).unwrap_err(),
        MuxError::EmptySegment
    );
}

#[test]
fn segmenter_cuts_on_the_first_keyframe_past_the_target() {
    let mut seg = LiveSegmenter::new(muxer(true), SegmenterConfig::default());
    assert!(seg.push_video(sample(0, true, 10)).unwrap().is_none());
    assert!(
        seg.push_video(sample(500_000, false, 10))
            .unwrap()
            .is_none()
    );
    assert!(
        seg.push_video(sample(900_000, true, 10)).unwrap().is_none(),
        "too early to cut"
    );
    seg.push_audio(Sample {
        data: Bytes::from_static(&[1, 2]),
        pts_us: 100_000,
        duration_us: 21_333,
        is_keyframe: true,
    });
    let done = seg
        .push_video(sample(1_100_000, true, 10))
        .unwrap()
        .unwrap();
    assert_eq!((done.sequence, done.duration_us), (1, 1_100_000));
}

fn segmenter() -> LiveSegmenter {
    LiveSegmenter::new(muxer(false), SegmenterConfig::default())
}

#[test]
fn samples_before_the_first_keyframe_are_discarded() {
    let mut seg = segmenter();
    assert!(seg.push_video(sample(0, false, 10)).unwrap().is_none());
    assert!(seg.push_video(sample(30_000, false, 10)).unwrap().is_none());
    assert_eq!(seg.discarded_video(), 2);
    seg.push_video(sample(60_000, true, 10)).unwrap();
    let done = seg
        .push_video(sample(1_100_000, true, 10))
        .unwrap()
        .unwrap();
    assert_eq!(done.duration_us, 1_040_000);
}

#[test]
fn a_stalled_keyframe_stream_does_not_grow_memory() {
    let mut seg = segmenter();
    seg.push_video(sample(0, true, 10)).unwrap();
    for i in 1..=400 {
        assert!(
            seg.push_video(sample(i * 33_333, false, 10))
                .unwrap()
                .is_none()
        );
    }
    assert!(seg.discarded_video() > 0, "the open segment was dropped");
    let recovered = seg.push_video(sample(20_000_000, true, 10)).unwrap();
    assert!(
        recovered.is_none(),
        "nothing finished, the old segment was dropped"
    );
    let next = seg
        .push_video(sample(21_100_000, true, 10))
        .unwrap()
        .unwrap();
    assert_eq!(next.sequence, 1);
}

#[test]
fn byte_budget_bounds_the_open_segment() {
    let mut seg = LiveSegmenter::new(
        muxer(false),
        SegmenterConfig {
            max_pending_bytes: 1000,
            ..SegmenterConfig::default()
        },
    );
    seg.push_video(sample(0, true, 600)).unwrap();
    seg.push_video(sample(10, false, 600)).unwrap();
    assert_eq!(seg.discarded_video(), 2);
}

#[test]
fn audio_buffered_without_video_is_capped() {
    let mut seg = segmenter();
    for i in 0..10_000 {
        seg.push_audio(Sample {
            data: Bytes::from_static(&[1]),
            pts_us: i * 21_333,
            duration_us: 21_333,
            is_keyframe: true,
        });
    }
    seg.push_video(sample(300_000_000, true, 1)).unwrap();
    let done = seg
        .push_video(sample(301_100_000, true, 1))
        .unwrap()
        .unwrap();
    assert!(done.data.len() < 40_000);
}

#[test]
fn tiny_targets_are_clamped() {
    let mut seg = LiveSegmenter::new(
        muxer(false),
        SegmenterConfig {
            target_us: 1,
            ..SegmenterConfig::default()
        },
    );
    seg.push_video(sample(0, true, 1)).unwrap();
    assert!(seg.push_video(sample(33_333, true, 1)).unwrap().is_none());
}

#[test]
fn rejects_unrepresentable_parameters() {
    let good = VideoConfig {
        width: 64,
        height: 64,
        sps: vec![0x67, 0x64, 0x00, 0x1f],
        pps: vec![0x68],
    };
    for bad in [
        VideoConfig {
            width: 0,
            ..good.clone()
        },
        VideoConfig {
            sps: vec![1, 2],
            ..good.clone()
        },
        VideoConfig {
            sps: vec![0; 5000],
            ..good.clone()
        },
    ] {
        assert!(matches!(
            Muxer::new(bad, None),
            Err(MuxError::InvalidConfig(_))
        ));
    }
    for audio in [
        AudioConfig {
            sample_rate: 0,
            channels: 2,
        },
        AudioConfig {
            sample_rate: 48_000,
            channels: 0,
        },
        AudioConfig {
            sample_rate: 48_000,
            channels: 200,
        },
    ] {
        assert!(matches!(
            Muxer::new(good.clone(), Some(audio)),
            Err(MuxError::InvalidConfig(_))
        ));
    }
}

#[test]
fn high_sample_rates_do_not_overflow_the_sample_entry() {
    let mux = Muxer::new(
        VideoConfig {
            width: 64,
            height: 64,
            sps: vec![0x67, 0x64, 0, 0x1f],
            pps: vec![0x68],
        },
        Some(AudioConfig {
            sample_rate: 96_000,
            channels: 2,
        }),
    )
    .unwrap();
    assert!(mux.init_segment().len() > 100);
}

#[test]
fn extreme_timestamps_do_not_overflow() {
    let seg = muxer(false)
        .media_segment(
            1,
            &[sample(i64::MAX, true, 4), sample(i64::MIN, false, 4)],
            &[],
        )
        .unwrap();
    assert!(!seg.is_empty());
}

#[test]
fn avcc_carries_the_parameter_sets() {
    let init = muxer(false).init_segment();
    let pos = init.windows(4).position(|w| w == b"avcC").unwrap();
    assert_eq!(&init[pos + 4..pos + 8], &[1, 0x64, 0x00, 0x1f]);
}

#[test]
fn extreme_pts_never_overflow_the_duration() {
    let mut seg = segmenter();
    seg.push_video(sample(i64::MIN, true, 10)).unwrap();
    let out = seg.push_video(sample(5, true, 10)).unwrap();
    assert!(
        out.is_none(),
        "an unrepresentable duration publishes nothing"
    );
    let mut seg = segmenter();
    seg.push_video(sample(i64::MAX - 1, true, 10)).unwrap();
    assert!(
        seg.push_video(sample(i64::MAX, true, 10))
            .unwrap()
            .is_none()
    );
}

#[test]
fn backwards_timestamps_are_discarded() {
    let mut seg = segmenter();
    seg.push_video(sample(1_000_000, true, 10)).unwrap();
    assert!(
        seg.push_video(sample(500_000, false, 10))
            .unwrap()
            .is_none()
    );
    assert_eq!(seg.discarded_video(), 1);
    let done = seg
        .push_video(sample(2_100_000, true, 10))
        .unwrap()
        .unwrap();
    assert_eq!(done.duration_us, 1_100_000);
}

#[test]
fn empty_audio_samples_count_against_the_budget() {
    let mut seg = LiveSegmenter::new(
        muxer(true),
        SegmenterConfig {
            max_pending_bytes: 50,
            ..SegmenterConfig::default()
        },
    );
    seg.push_video(sample(0, true, 1)).unwrap();
    for i in 0..1000 {
        seg.push_audio(Sample {
            data: Bytes::new(),
            pts_us: i,
            duration_us: 1,
            is_keyframe: true,
        });
    }
    let done = seg.push_video(sample(1_100_000, true, 1)).unwrap().unwrap();
    assert!(
        done.data.len() < 50 * 12 + 400,
        "audio entries were capped, got {}",
        done.data.len()
    );
}

#[test]
fn discarding_video_keeps_the_audio_accounting() {
    let mut seg = LiveSegmenter::new(
        muxer(true),
        SegmenterConfig {
            max_pending_bytes: 100,
            ..SegmenterConfig::default()
        },
    );
    for i in 0..40 {
        seg.push_audio(Sample {
            data: Bytes::from_static(&[1; 2]),
            pts_us: i,
            duration_us: 1,
            is_keyframe: true,
        });
    }
    seg.push_video(sample(0, true, 10)).unwrap();
    seg.push_video(sample(1, false, 20)).unwrap();
    assert_eq!(
        seg.discarded_video(),
        2,
        "the open segment was dropped at the cap"
    );
    seg.push_audio(Sample {
        data: Bytes::from_static(&[1; 2]),
        pts_us: 99,
        duration_us: 1,
        is_keyframe: true,
    });
    seg.push_video(sample(2, true, 5)).unwrap();
    assert!(
        seg.push_video(sample(1_100_000, true, 5))
            .unwrap()
            .is_some()
    );
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

#[test]
fn init_segment_declares_avc1_and_mp4a_codecs() {
    let with_audio = muxer(true).init_segment();
    assert!(contains(&with_audio, b"ftyp") && contains(&with_audio, b"moov"));
    assert!(contains(&with_audio, b"avc1") && contains(&with_audio, b"avcC"));
    assert!(contains(&with_audio, b"mp4a") && contains(&with_audio, b"esds"));
    assert!(
        contains(&with_audio, b"mvex"),
        "fragmented movie needs mvex"
    );
    let video_only = muxer(false).init_segment();
    assert!(contains(&video_only, b"avc1") && !contains(&video_only, b"mp4a"));
}

#[test]
fn a_keyframe_slightly_early_still_closes_the_segment() {
    let mut seg = LiveSegmenter::new(muxer(false), SegmenterConfig::default());
    assert!(seg.push_video(sample(0, true, 10)).unwrap().is_none());
    let mut t = 33_333;
    while t < 970_000 {
        assert!(seg.push_video(sample(t, false, 10)).unwrap().is_none());
        t += 33_333;
    }
    let cut = seg.push_video(sample(975_000, true, 10)).unwrap();
    let segment = cut.expect("a keyframe at 0.975 s closes a 1 s segment");
    assert_eq!(segment.duration_us, 975_000);
}
