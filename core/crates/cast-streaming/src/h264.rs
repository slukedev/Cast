//! `AVCC` (length prefixed) to Annex B (start code) conversion for H.264 access units.

use crate::Error;

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const NAL_IDR: u8 = 5;
const NAL_SPS: u8 = 7;
const NAL_PPS: u8 = 8;

/// Converts `VideoToolbox` style access units to the Annex B frames Cast Streaming carries.
#[derive(Debug, Clone)]
pub struct AnnexBConverter {
    sps: Vec<u8>,
    pps: Vec<u8>,
    length_size: usize,
}

impl AnnexBConverter {
    /// `sps` and `pps` are bare NAL units without start codes or length prefixes.
    /// `length_size` is the size of the length prefix in the incoming samples (4 for
    /// `VideoToolbox`).
    pub fn new(sps: &[u8], pps: &[u8], length_size: usize) -> Result<Self, Error> {
        if !(1..=4).contains(&length_size) {
            return Err(Error::Avcc("length prefix size must be 1 to 4"));
        }
        if sps.first().map(|b| b & 0x1f) != Some(NAL_SPS) {
            return Err(Error::Avcc("not an SPS NAL unit"));
        }
        if pps.first().map(|b| b & 0x1f) != Some(NAL_PPS) {
            return Err(Error::Avcc("not a PPS NAL unit"));
        }
        Ok(Self {
            sps: sps.to_vec(),
            pps: pps.to_vec(),
            length_size,
        })
    }

    /// Converts one access unit. Key frames are prefixed with SPS and PPS unless the sample
    /// already carries its own parameter sets.
    pub fn convert(&self, avcc: &[u8], keyframe: bool) -> Result<Vec<u8>, Error> {
        let mut nals: Vec<&[u8]> = Vec::new();
        let mut rest = avcc;
        let mut has_sps = false;
        let mut has_idr = false;
        while !rest.is_empty() {
            let (prefix, tail) = rest
                .split_at_checked(self.length_size)
                .ok_or(Error::Avcc("truncated length prefix"))?;
            let len = prefix
                .iter()
                .fold(0usize, |n, b| (n << 8) | usize::from(*b));
            if len == 0 {
                return Err(Error::Avcc("empty NAL unit"));
            }
            let (nal, tail) = tail
                .split_at_checked(len)
                .ok_or(Error::Avcc("NAL unit longer than the sample"))?;
            let kind = nal.first().map_or(0, |b| b & 0x1f);
            has_sps |= kind == NAL_SPS;
            has_idr |= kind == NAL_IDR;
            nals.push(nal);
            rest = tail;
        }
        if nals.is_empty() {
            return Err(Error::Avcc("no NAL units"));
        }
        let prefix_sets = (keyframe || has_idr) && !has_sps;
        let mut out = Vec::with_capacity(
            avcc.len()
                + nals.len() * 4
                + if prefix_sets {
                    self.sps.len() + self.pps.len() + 8
                } else {
                    0
                },
        );
        if prefix_sets {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(&self.sps);
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(&self.pps);
        }
        for nal in nals {
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(nal);
        }
        Ok(out)
    }
}

/// Splits an Annex B buffer into NAL units without start codes. Test and tooling helper.
pub fn split_annex_b(data: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while let Some(window) = data.get(i..i + 3) {
        if window == [0, 0, 1] {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .filter_map(|(n, &(_, begin))| {
            let next = starts.get(n + 1).map(|&(start, _)| start);
            let mut end = next.unwrap_or(data.len());
            if next.is_some() {
                while end > begin && data.get(end - 1) == Some(&0) {
                    end -= 1;
                }
            }
            data.get(begin..end)
        })
        .collect()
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

    fn conv() -> AnnexBConverter {
        AnnexBConverter::new(&[0x67, 1, 2], &[0x68, 3], 4).unwrap()
    }

    fn avcc(nals: &[&[u8]]) -> Vec<u8> {
        nals.iter()
            .flat_map(|n| {
                let mut v = (n.len() as u32).to_be_bytes().to_vec();
                v.extend_from_slice(n);
                v
            })
            .collect()
    }

    #[test]
    fn delta_frames_are_converted_in_place() {
        let out = conv().convert(&avcc(&[&[0x41, 9, 9]]), false).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x41, 9, 9]);
    }

    #[test]
    fn keyframes_get_parameter_sets_in_front() {
        let out = conv().convert(&avcc(&[&[0x65, 7, 7]]), true).unwrap();
        let nals = split_annex_b(&out);
        assert_eq!(nals, [&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 7, 7]]);
    }

    #[test]
    fn parameter_sets_already_in_the_sample_are_not_duplicated() {
        let sample = avcc(&[&[0x67, 5], &[0x68, 6], &[0x65, 1]]);
        let out = conv().convert(&sample, true).unwrap();
        let nals = split_annex_b(&out);
        assert_eq!(nals.len(), 3);
        assert_eq!(nals[0], [0x67, 5]);
    }

    #[test]
    fn malformed_samples_are_refused() {
        let c = conv();
        assert!(c.convert(&[], false).is_err());
        assert!(c.convert(&[0, 0], false).is_err());
        assert!(c.convert(&[0, 0, 0, 9, 1], false).is_err());
        assert!(c.convert(&[0, 0, 0, 0], false).is_err());
    }

    #[test]
    fn bad_parameter_sets_are_refused() {
        assert!(AnnexBConverter::new(&[0x68], &[0x68], 4).is_err());
        assert!(AnnexBConverter::new(&[0x67], &[0x67], 4).is_err());
        assert!(AnnexBConverter::new(&[0x67], &[0x68], 5).is_err());
        assert!(AnnexBConverter::new(&[], &[0x68], 4).is_err());
    }

    #[test]
    fn two_byte_length_prefixes_work() {
        let c = AnnexBConverter::new(&[0x67], &[0x68], 2).unwrap();
        let out = c.convert(&[0, 2, 0x41, 5], false).unwrap();
        assert_eq!(out, [0, 0, 0, 1, 0x41, 5]);
    }
}
