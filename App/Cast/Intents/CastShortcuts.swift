import AppIntents

struct CastShortcuts: AppShortcutsProvider {
    static var appShortcuts: [AppShortcut] {
        AppShortcut(
            intent: CastToDeviceIntent(),
            phrases: ["Cast to \(\.$device) with \(.applicationName)", "Start \(.applicationName) on \(\.$device)"],
            shortTitle: "Cast to Device",
            systemImageName: "airplayvideo"
        )
        AppShortcut(
            intent: StopCastIntent(),
            phrases: ["Stop \(.applicationName)", "Stop casting with \(.applicationName)"],
            shortTitle: "Stop Casting",
            systemImageName: "stop.fill"
        )
        AppShortcut(
            intent: SetCastVolumeIntent(),
            phrases: ["Set \(.applicationName) volume"],
            shortTitle: "Set Volume",
            systemImageName: "speaker.wave.2"
        )
        AppShortcut(
            intent: CastFileIntent(),
            phrases: ["Cast a file with \(.applicationName)"],
            shortTitle: "Cast File",
            systemImageName: "arrow.down.doc"
        )
    }
}
