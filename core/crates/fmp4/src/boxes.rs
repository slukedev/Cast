//! ISO BMFF box serialization.

// Four character codes are written as byte string literals, which are references.
#![allow(clippy::trivially_copy_pass_by_ref)]

use bytes::{BufMut, Bytes, BytesMut};

use crate::{
    AUDIO_TRACK, AudioConfig, MuxError, Sample, VIDEO_TIMESCALE, VIDEO_TRACK, VideoConfig,
};

fn boxed(buf: &mut BytesMut, fourcc: &[u8; 4], body: impl FnOnce(&mut BytesMut)) {
    let start = buf.len();
    buf.put_u32(0);
    buf.put_slice(fourcc);
    body(buf);
    let len = u32::try_from(buf.len() - start).unwrap_or(u32::MAX);
    if let Some(dst) = buf.get_mut(start..start + 4) {
        dst.copy_from_slice(&len.to_be_bytes());
    }
}

fn full(
    buf: &mut BytesMut,
    fourcc: &[u8; 4],
    version: u8,
    flags: u32,
    body: impl FnOnce(&mut BytesMut),
) {
    boxed(buf, fourcc, |b| {
        b.put_u32(u32::from(version) << 24 | flags);
        body(b);
    });
}

const MATRIX: [u32; 9] = [0x0001_0000, 0, 0, 0, 0x0001_0000, 0, 0, 0, 0x4000_0000];

pub fn init_segment(video: &VideoConfig, audio: Option<&AudioConfig>) -> Bytes {
    let mut b = BytesMut::new();
    boxed(&mut b, b"ftyp", |b| {
        b.put_slice(b"isom");
        b.put_u32(512);
        for brand in [b"isom", b"iso6", b"avc1", b"mp41"] {
            b.put_slice(brand);
        }
    });
    boxed(&mut b, b"moov", |b| {
        full(b, b"mvhd", 0, 0, |b| {
            b.put_u32(0);
            b.put_u32(0);
            b.put_u32(1000);
            b.put_u32(0);
            b.put_u32(0x0001_0000);
            b.put_u16(0x0100);
            b.put_bytes(0, 10);
            for m in MATRIX {
                b.put_u32(m);
            }
            b.put_bytes(0, 24);
            b.put_u32(if audio.is_some() { 3 } else { 2 });
        });
        video_trak(b, video);
        if let Some(a) = audio {
            audio_trak(b, a);
        }
        boxed(b, b"mvex", |b| {
            for id in std::iter::once(VIDEO_TRACK).chain(audio.map(|_| AUDIO_TRACK)) {
                full(b, b"trex", 0, 0, |b| {
                    b.put_u32(id);
                    b.put_u32(1);
                    b.put_u32(0);
                    b.put_u32(0);
                    b.put_u32(0);
                });
            }
        });
    });
    b.freeze()
}

fn tkhd(b: &mut BytesMut, id: u32, volume: u16, width: u16, height: u16) {
    full(b, b"tkhd", 0, 3, |b| {
        b.put_u32(0);
        b.put_u32(0);
        b.put_u32(id);
        b.put_u32(0);
        b.put_u32(0);
        b.put_u64(0);
        b.put_u16(0);
        b.put_u16(0);
        b.put_u16(volume);
        b.put_u16(0);
        for m in MATRIX {
            b.put_u32(m);
        }
        b.put_u32(u32::from(width) << 16);
        b.put_u32(u32::from(height) << 16);
    });
}

fn mdhd_hdlr(b: &mut BytesMut, timescale: u32, handler: &[u8; 4], name: &[u8]) {
    full(b, b"mdhd", 0, 0, |b| {
        b.put_u32(0);
        b.put_u32(0);
        b.put_u32(timescale);
        b.put_u32(0);
        b.put_u16(0x55c4);
        b.put_u16(0);
    });
    full(b, b"hdlr", 0, 0, |b| {
        b.put_u32(0);
        b.put_slice(handler);
        b.put_bytes(0, 12);
        b.put_slice(name);
        b.put_u8(0);
    });
}

fn empty_sample_tables(b: &mut BytesMut) {
    for fourcc in [b"stts", b"stsc", b"stco"] {
        full(b, fourcc, 0, 0, |b| b.put_u32(0));
    }
    full(b, b"stsz", 0, 0, |b| {
        b.put_u32(0);
        b.put_u32(0);
    });
}

fn dinf(b: &mut BytesMut) {
    boxed(b, b"dinf", |b| {
        full(b, b"dref", 0, 0, |b| {
            b.put_u32(1);
            full(b, b"url ", 0, 1, |_| {});
        });
    });
}

fn video_trak(b: &mut BytesMut, v: &VideoConfig) {
    boxed(b, b"trak", |b| {
        tkhd(b, VIDEO_TRACK, 0, v.width, v.height);
        boxed(b, b"mdia", |b| {
            mdhd_hdlr(b, VIDEO_TIMESCALE, b"vide", b"VideoHandler");
            boxed(b, b"minf", |b| {
                full(b, b"vmhd", 0, 1, |b| b.put_bytes(0, 8));
                dinf(b);
                boxed(b, b"stbl", |b| {
                    full(b, b"stsd", 0, 0, |b| {
                        b.put_u32(1);
                        boxed(b, b"avc1", |b| {
                            b.put_bytes(0, 6);
                            b.put_u16(1);
                            b.put_bytes(0, 16);
                            b.put_u16(v.width);
                            b.put_u16(v.height);
                            b.put_u32(0x0048_0000);
                            b.put_u32(0x0048_0000);
                            b.put_u32(0);
                            b.put_u16(1);
                            b.put_bytes(0, 32);
                            b.put_u16(0x0018);
                            b.put_i16(-1);
                            boxed(b, b"avcC", |b| {
                                b.put_u8(1);
                                b.put_slice(v.sps.get(1..4).unwrap_or(&[0x64, 0x00, 0x1f]));
                                b.put_u8(0xff);
                                b.put_u8(0xe1);
                                b.put_u16(u16::try_from(v.sps.len()).unwrap_or(u16::MAX));
                                b.put_slice(&v.sps);
                                b.put_u8(1);
                                b.put_u16(u16::try_from(v.pps.len()).unwrap_or(u16::MAX));
                                b.put_slice(&v.pps);
                            });
                        });
                    });
                    empty_sample_tables(b);
                });
            });
        });
    });
}

fn audio_trak(b: &mut BytesMut, a: &AudioConfig) {
    boxed(b, b"trak", |b| {
        tkhd(b, AUDIO_TRACK, 0x0100, 0, 0);
        boxed(b, b"mdia", |b| {
            mdhd_hdlr(b, a.sample_rate, b"soun", b"SoundHandler");
            boxed(b, b"minf", |b| {
                full(b, b"smhd", 0, 0, |b| b.put_u32(0));
                dinf(b);
                boxed(b, b"stbl", |b| {
                    full(b, b"stsd", 0, 0, |b| {
                        b.put_u32(1);
                        boxed(b, b"mp4a", |b| {
                            b.put_bytes(0, 6);
                            b.put_u16(1);
                            b.put_bytes(0, 8);
                            b.put_u16(u16::from(a.channels));
                            b.put_u16(16);
                            b.put_u32(0);
                            b.put_u32(a.sample_rate.min(u32::from(u16::MAX)) << 16);
                            esds(b, a);
                        });
                    });
                    empty_sample_tables(b);
                });
            });
        });
    });
}

fn esds(b: &mut BytesMut, a: &AudioConfig) {
    let rate_index: u16 = match a.sample_rate {
        96_000 => 0,
        88_200 => 1,
        64_000 => 2,
        48_000 => 3,
        44_100 => 4,
        32_000 => 5,
        24_000 => 6,
        22_050 => 7,
        12_000 => 9,
        11_025 => 10,
        _ => 8,
    };
    let asc: u16 = (2 << 11) | (rate_index << 7) | (u16::from(a.channels) << 3);
    full(b, b"esds", 0, 0, |b| {
        b.put_slice(&[0x03, 0x19, 0x00, 0x00, 0x00]);
        b.put_slice(&[0x04, 0x11, 0x40, 0x15, 0x00, 0x00, 0x00]);
        b.put_u32(0);
        b.put_u32(0);
        b.put_slice(&[0x05, 0x02]);
        b.put_u16(asc);
        b.put_slice(&[0x06, 0x01, 0x02]);
    });
}

fn to_scale(us: i64, scale: u32) -> u64 {
    let scaled = u128::from(u64::try_from(us.max(0)).unwrap_or(0)) * u128::from(scale) / 1_000_000;
    u64::try_from(scaled).unwrap_or(u64::MAX)
}

struct TrackRun<'a> {
    id: u32,
    samples: &'a [Sample],
    scale: u32,
}

/// Most samples one segment may hold, which keeps `moof` far below the 32 bit size limit.
pub const MAX_SAMPLES: usize = 1 << 17;

pub fn media_segment(
    sequence: u32,
    video: &[Sample],
    audio: &[Sample],
    audio_rate: u32,
) -> Result<Bytes, MuxError> {
    if video.len() > MAX_SAMPLES || audio.len() > MAX_SAMPLES {
        return Err(MuxError::TooLarge);
    }
    let total: usize = video.iter().chain(audio).map(|s| s.data.len()).sum();
    if u32::try_from(total + 8).is_err() {
        return Err(MuxError::TooLarge);
    }
    let runs: Vec<TrackRun> = [
        TrackRun {
            id: VIDEO_TRACK,
            samples: video,
            scale: VIDEO_TIMESCALE,
        },
        TrackRun {
            id: AUDIO_TRACK,
            samples: audio,
            scale: audio_rate,
        },
    ]
    .into_iter()
    .filter(|r| !r.samples.is_empty() && r.scale > 0)
    .collect();

    let mut moof = BytesMut::new();
    let mut offset_fixups = Vec::new();
    boxed(&mut moof, b"moof", |b| {
        full(b, b"mfhd", 0, 0, |b| b.put_u32(sequence));
        for run in &runs {
            boxed(b, b"traf", |b| {
                full(b, b"tfhd", 0, 0x02_0000, |b| b.put_u32(run.id));
                full(b, b"tfdt", 1, 0, |b| {
                    b.put_u64(to_scale(
                        run.samples.first().map_or(0, |s| s.pts_us),
                        run.scale,
                    ));
                });
                full(b, b"trun", 0, 0x0000_0701, |b| {
                    b.put_u32(u32::try_from(run.samples.len()).unwrap_or(u32::MAX));
                    offset_fixups.push(b.len());
                    b.put_u32(0);
                    for s in run.samples {
                        b.put_u32(
                            u32::try_from(to_scale(i64::from(s.duration_us), run.scale))
                                .unwrap_or(0),
                        );
                        b.put_u32(u32::try_from(s.data.len()).unwrap_or(u32::MAX));
                        b.put_u32(if s.is_keyframe {
                            0x0200_0000
                        } else {
                            0x0101_0000
                        });
                    }
                });
            });
        }
    });

    let mut data_offset = u32::try_from(moof.len() + 8).map_err(|_| MuxError::TooLarge)?;
    let mut mdat_len = 0usize;
    for (run, fix) in runs.iter().zip(&offset_fixups) {
        if let Some(dst) = moof.get_mut(*fix..*fix + 4) {
            dst.copy_from_slice(&data_offset.to_be_bytes());
        }
        let size: usize = run.samples.iter().map(|s| s.data.len()).sum();
        data_offset = data_offset.saturating_add(u32::try_from(size).unwrap_or(u32::MAX));
        mdat_len += size;
    }

    let mut out = BytesMut::with_capacity(moof.len() + 8 + mdat_len);
    out.put_slice(&moof);
    out.put_u32(u32::try_from(8 + mdat_len).map_err(|_| MuxError::TooLarge)?);
    out.put_slice(b"mdat");
    for run in &runs {
        for s in run.samples {
            out.put_slice(&s.data);
        }
    }
    Ok(out.freeze())
}
