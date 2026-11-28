import CastKit
import MediaPlayer

/// Shows the cast in Now Playing and routes media keys to it only while a cast is active,
/// so Music and other players keep the keys the rest of the time.
@MainActor
public final class NowPlayingBridge {
    private let controller: CastController
    private var targets: [(MPRemoteCommand, Any)] = []

    public init(controller: CastController) {
        self.controller = controller
        let center = MPRemoteCommandCenter.shared()
        add(center.playCommand) { $0.controller.setPaused(false) }
        add(center.pauseCommand) { $0.controller.setPaused(true) }
        add(center.stopCommand) { $0.controller.handle(.stop) }
        add(center.togglePlayPauseCommand) { bridge in
            if case .casting(_, let paused, _) = bridge.controller.phase { bridge.controller.setPaused(!paused) }
        }
        setCommandsEnabled(false)
    }

    public func update() {
        let center = MPNowPlayingInfoCenter.default()
        switch controller.phase {
        case .casting(let name, let paused, _):
            center.nowPlayingInfo = [
                MPMediaItemPropertyTitle: name,
                MPMediaItemPropertyArtist: "Cast",
                MPNowPlayingInfoPropertyMediaType: MPNowPlayingInfoMediaType.video.rawValue,
                MPNowPlayingInfoPropertyIsLiveStream: true,
                MPNowPlayingInfoPropertyPlaybackRate: paused ? 0.0 : 1.0,
            ]
            center.playbackState = paused ? .paused : .playing
            setCommandsEnabled(true)
        case .connecting(let name):
            center.nowPlayingInfo = [MPMediaItemPropertyTitle: name, MPMediaItemPropertyArtist: "Cast"]
            center.playbackState = .interrupted
            setCommandsEnabled(true)
        case .idle, .failed:
            center.nowPlayingInfo = nil
            center.playbackState = .stopped
            setCommandsEnabled(false)
        }
    }

    private func setCommandsEnabled(_ enabled: Bool) {
        for (command, _) in targets { command.isEnabled = enabled }
    }

    private func add(_ command: MPRemoteCommand, _ action: @escaping @MainActor (NowPlayingBridge) -> Void) {
        let target = command.addTarget { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return .commandFailed }
                action(self)
                return .success
            }
        }
        targets.append((command, target))
    }

    isolated deinit {
        for (command, target) in targets { command.removeTarget(target) }
    }
}
