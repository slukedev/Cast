@preconcurrency import CastCore

/// The encoder reports the nominal frame duration, but a repeated or late frame is shown until the next
/// one arrives. This holds one sample back and sets its duration to the real gap, so the media timeline
/// advances with wall time and HLS playback does not run ahead of the live edge.
struct DurationFixer {
    var maxDurationUs: Int64 = 1_000_000
    private var held: EncodedSample?

    mutating func push(_ sample: EncodedSample) -> EncodedSample? {
        defer { held = sample }
        guard var earlier = held else { return nil }
        let gap = max(1_000, min(maxDurationUs, sample.ptsUs - earlier.ptsUs))
        earlier.durationUs = UInt32(gap)
        return earlier
    }

    mutating func reset() { held = nil }
}
