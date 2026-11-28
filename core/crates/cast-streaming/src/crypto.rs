//! Per frame AES-128-CTR as used by Cast Streaming.
//!
//! The 16 byte counter block of a frame is the stream's IV mask with the 32 bit frame id,
//! big endian, combined by XOR into bytes 8 to 11. The counter then increments over the whole block, so
//! one frame never reuses key stream and the receiver derives the same block from the frame id.

use aes::Aes128;
use ctr::{
    Ctr128BE,
    cipher::{KeyIvInit, StreamCipher},
};

/// Key and IV mask of one stream, both from the OFFER.
#[derive(Clone)]
pub struct FrameCipher {
    key: [u8; 16],
    iv_mask: [u8; 16],
}

impl std::fmt::Debug for FrameCipher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FrameCipher").finish_non_exhaustive()
    }
}

impl FrameCipher {
    /// Builds a cipher from the stream key and IV mask.
    pub fn new(key: [u8; 16], iv_mask: [u8; 16]) -> Self {
        Self { key, iv_mask }
    }

    /// Fresh random key and IV mask from the thread's CSPRNG.
    pub fn random() -> Self {
        Self::new(rand::random(), rand::random())
    }

    /// The key as 32 lowercase hex digits, for the OFFER.
    pub fn key_hex(&self) -> String {
        hex(&self.key)
    }

    /// The IV mask as 32 lowercase hex digits, for the OFFER.
    pub fn iv_mask_hex(&self) -> String {
        hex(&self.iv_mask)
    }

    fn counter_block(&self, frame_id: u32) -> [u8; 16] {
        let mut block = [0u8; 16];
        block[8..12].copy_from_slice(&frame_id.to_be_bytes());
        for (b, m) in block.iter_mut().zip(self.iv_mask) {
            *b ^= m;
        }
        block
    }

    /// Encrypts or decrypts `data` in place; the operation is its own inverse.
    pub fn apply(&self, frame_id: u32, data: &mut [u8]) {
        let block = self.counter_block(frame_id);
        let mut cipher = Ctr128BE::<Aes128>::new(&self.key.into(), &block.into());
        cipher.apply_keystream(data);
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(32), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Parses 32 hex digits into 16 bytes.
pub fn parse_hex16(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 || !text.is_ascii() {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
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

    #[test]
    fn encryption_is_its_own_inverse() {
        let c = FrameCipher::random();
        let original: Vec<u8> = (0..5000u32).map(|i| (i % 251) as u8).collect();
        let mut data = original.clone();
        c.apply(7, &mut data);
        assert_ne!(data, original);
        c.apply(7, &mut data);
        assert_eq!(data, original);
    }

    #[test]
    fn different_frames_use_different_key_streams() {
        let c = FrameCipher::random();
        let mut a = vec![0u8; 64];
        let mut b = vec![0u8; 64];
        c.apply(1, &mut a);
        c.apply(2, &mut b);
        assert_ne!(a, b);
    }

    #[test]
    fn counter_block_xors_the_frame_id_into_bytes_eight_to_eleven() {
        let c = FrameCipher::new([0; 16], [0xff; 16]);
        let block = c.counter_block(0x0102_0304);
        assert_eq!(&block[..8], &[0xff; 8]);
        assert_eq!(&block[8..12], &[0xfe, 0xfd, 0xfc, 0xfb]);
        assert_eq!(&block[12..], &[0xff; 4]);
    }

    #[test]
    fn known_answer_matches_aes_ctr_with_a_zero_iv_mask() {
        // Frame 0 with an all zero mask is plain AES-128-CTR with a zero counter block:
        // the first key stream block is AES-128(key, 0), here for the FIPS-197 style key
        // 000102...0f.
        let key: [u8; 16] = std::array::from_fn(|i| i as u8);
        let c = FrameCipher::new(key, [0; 16]);
        let mut data = [0u8; 16];
        c.apply(0, &mut data);
        assert_eq!(
            data,
            [
                0xc6, 0xa1, 0x3b, 0x37, 0x87, 0x8f, 0x5b, 0x82, 0x6f, 0x4f, 0x81, 0x62, 0xa1, 0xc8,
                0xd8, 0x79
            ]
        );
    }

    #[test]
    fn hex_round_trips() {
        let c = FrameCipher::random();
        assert_eq!(parse_hex16(&c.key_hex()), Some(c.key));
        assert_eq!(parse_hex16(&c.iv_mask_hex()), Some(c.iv_mask));
        assert_eq!(parse_hex16("zz"), None);
        assert_eq!(parse_hex16(&"g".repeat(32)), None);
    }
}
