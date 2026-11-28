//! Bounded sliding window of live segments.

use std::{collections::VecDeque, fmt::Write as _, sync::Mutex};

use bytes::Bytes;

/// A segment held for serving.
#[derive(Debug, Clone)]
pub struct StoredSegment {
    /// Sequence number, also the file name `seg-<n>.m4s`.
    pub sequence: u32,
    /// Duration in microseconds.
    pub duration_us: i64,
    /// Segment bytes.
    pub data: Bytes,
}

#[derive(Debug, Default)]
struct Inner {
    init: Option<Bytes>,
    segments: VecDeque<StoredSegment>,
    bytes: usize,
    start_offset_us: Option<i64>,
    target_secs: u64,
}

/// Window of the most recent segments. Old segments are evicted by count and by total size, so
/// memory use has a hard ceiling regardless of how slowly the device reads.
#[derive(Debug)]
pub struct LiveStore {
    inner: Mutex<Inner>,
    max_segments: usize,
    max_bytes: usize,
}

impl LiveStore {
    /// Creates a store keeping at most `max_segments` segments and `max_bytes` of media.
    pub fn new(max_segments: usize, max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            max_segments: max_segments.max(2),
            max_bytes,
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Asks players to start this far behind the live edge (`EXT-X-START`), shortening the
    /// default of three target durations. `None` leaves the choice to the player.
    pub fn set_start_offset_us(&self, offset_us: Option<i64>) {
        self.lock().start_offset_us = offset_us.map(|o| o.max(0));
    }

    /// Sets the init segment.
    pub fn set_init(&self, init: Bytes) {
        self.lock().init = Some(init);
    }

    /// The init segment, if set.
    pub fn init(&self) -> Option<Bytes> {
        self.lock().init.clone()
    }

    /// Appends a segment, evicting the oldest ones past the limits (the newest is always kept).
    pub fn push(&self, segment: StoredSegment) {
        let mut inner = self.lock();
        inner.bytes += segment.data.len();
        inner.segments.push_back(segment);
        while inner.segments.len() > 1
            && (inner.segments.len() > self.max_segments || inner.bytes > self.max_bytes)
        {
            if let Some(old) = inner.segments.pop_front() {
                inner.bytes -= old.data.len();
            }
        }
    }

    /// Looks up a segment by sequence number.
    pub fn segment(&self, sequence: u32) -> Option<Bytes> {
        self.lock()
            .segments
            .iter()
            .find(|s| s.sequence == sequence)
            .map(|s| s.data.clone())
    }

    /// Total media bytes currently held.
    pub fn bytes(&self) -> usize {
        self.lock().bytes
    }

    /// The live HLS playlist, or `None` before the first segment exists.
    pub fn playlist(&self) -> Option<String> {
        let mut inner = self.lock();
        let first_sequence = inner.segments.front()?.sequence;
        let target = inner
            .segments
            .iter()
            .map(|s| s.duration_us)
            .max()
            .unwrap_or(0);
        let target_secs = u64::try_from((target + 500_000) / 1_000_000)
            .unwrap_or(1)
            .max(1);
        let target_secs = target_secs.max(inner.target_secs);
        inner.target_secs = target_secs;
        let mut out = String::from("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-INDEPENDENT-SEGMENTS\n");
        let _ = writeln!(out, "#EXT-X-TARGETDURATION:{target_secs}");
        let _ = writeln!(out, "#EXT-X-MEDIA-SEQUENCE:{first_sequence}");
        if let Some(offset) = inner.start_offset_us {
            #[allow(clippy::cast_precision_loss)]
            let secs = offset as f64 / 1e6;
            let _ = writeln!(out, "#EXT-X-START:TIME-OFFSET=-{secs:.3},PRECISE=NO");
        }
        out.push_str("#EXT-X-MAP:URI=\"init.mp4\"\n");
        for s in &inner.segments {
            #[allow(clippy::cast_precision_loss)]
            let secs = s.duration_us as f64 / 1e6;
            let _ = writeln!(out, "#EXTINF:{secs:.3},\nseg-{}.m4s", s.sequence);
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seg(n: u32, len: usize) -> StoredSegment {
        StoredSegment {
            sequence: n,
            duration_us: 1_000_000,
            data: Bytes::from(vec![0; len]),
        }
    }

    #[test]
    fn evicts_by_count() {
        let store = LiveStore::new(3, usize::MAX);
        (1..=5).for_each(|n| store.push(seg(n, 10)));
        assert!(store.segment(2).is_none());
        assert!(store.segment(3).is_some());
        assert_eq!(store.bytes(), 30);
    }

    #[test]
    fn evicts_by_bytes_but_keeps_the_newest() {
        let store = LiveStore::new(10, 100);
        store.push(seg(1, 80));
        store.push(seg(2, 80));
        assert!(store.segment(1).is_none());
        store.push(seg(3, 500));
        assert!(
            store.segment(3).is_some(),
            "an oversized newest segment stays"
        );
    }

    #[test]
    fn start_offset_is_advertised_only_when_set() {
        let store = LiveStore::new(3, usize::MAX);
        store.push(seg(1, 1));
        assert!(!store.playlist().unwrap().contains("EXT-X-START"));
        store.set_start_offset_us(Some(1_500_000));
        assert!(
            store
                .playlist()
                .unwrap()
                .contains("#EXT-X-START:TIME-OFFSET=-1.500,PRECISE=NO")
        );
    }

    #[test]
    fn target_duration_is_the_rounded_longest_segment() {
        let store = LiveStore::new(3, usize::MAX);
        store.push(StoredSegment {
            sequence: 1,
            duration_us: 1_040_000,
            data: Bytes::new(),
        });
        assert!(
            store
                .playlist()
                .unwrap()
                .contains("#EXT-X-TARGETDURATION:1"),
            "RFC 8216 rounds EXTINF to the nearest second; ceil would double the hold-back"
        );
        let long = LiveStore::new(3, usize::MAX);
        long.push(StoredSegment {
            sequence: 1,
            duration_us: 1_600_000,
            data: Bytes::new(),
        });
        assert!(long.playlist().unwrap().contains("#EXT-X-TARGETDURATION:2"));
        let short = LiveStore::new(3, usize::MAX);
        short.push(StoredSegment {
            sequence: 1,
            duration_us: 400_000,
            data: Bytes::new(),
        });
        assert!(
            short
                .playlist()
                .unwrap()
                .contains("#EXT-X-TARGETDURATION:1")
        );
    }

    #[test]
    fn playlist_lists_window_in_order() {
        let store = LiveStore::new(2, usize::MAX);
        assert!(store.playlist().is_none());
        (4..=6).for_each(|n| store.push(seg(n, 1)));
        let pl = store.playlist().unwrap();
        assert!(pl.contains("#EXT-X-MEDIA-SEQUENCE:5"));
        assert!(pl.contains("#EXT-X-MAP:URI=\"init.mp4\""));
        assert!(pl.find("seg-5.m4s").unwrap() < pl.find("seg-6.m4s").unwrap());
        assert!(!pl.contains("seg-4.m4s"));
    }

    #[test]
    fn playlist_is_a_valid_live_fmp4_playlist() {
        let store = LiveStore::new(6, usize::MAX);
        store.push(StoredSegment {
            sequence: 3,
            duration_us: 1_000_000,
            data: Bytes::from_static(b"x"),
        });
        store.push(StoredSegment {
            sequence: 4,
            duration_us: 1_250_000,
            data: Bytes::from_static(b"x"),
        });
        let pl = store.playlist().unwrap();
        let lines: Vec<&str> = pl.lines().collect();
        assert_eq!(lines.first(), Some(&"#EXTM3U"));
        assert!(
            pl.contains("#EXT-X-VERSION:7"),
            "fMP4 needs version 7 or later"
        );
        assert!(!pl.contains("#EXT-X-ENDLIST"), "a live playlist never ends");
        assert!(!pl.contains("PLAYLIST-TYPE"));
        assert!(pl.contains("#EXT-X-TARGETDURATION:1"));
        let map = lines
            .iter()
            .position(|l| l.starts_with("#EXT-X-MAP"))
            .unwrap();
        let first_inf = lines.iter().position(|l| l.starts_with("#EXTINF")).unwrap();
        assert!(
            map < first_inf,
            "the init segment is declared before the first segment"
        );
        assert!(pl.contains("#EXTINF:1.000,\nseg-3.m4s\n#EXTINF:1.250,\nseg-4.m4s"));
    }
}
