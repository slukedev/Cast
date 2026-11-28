import AppIntents
import CastIntegration
import CastKit
import UniformTypeIdentifiers

struct CastFileIntent: AppIntent {
    static let title: LocalizedStringResource = "Cast File"
    static let description = IntentDescription("Plays a video or audio file on a device.")

    @Parameter(title: "File", supportedContentTypes: [.movie, .audio])
    var file: IntentFile

    @Parameter(title: "Device")
    var device: DeviceEntity?

    static var parameterSummary: some ParameterSummary {
        Summary("Cast \(\.$file) to \(\.$device)")
    }

    func perform() async throws -> some IntentResult {
        let url = try await Self.readableURL(for: file)
        let deviceID = device?.id
        await MainActor.run { CastBridge.send(.castFile(url, deviceID: deviceID)) }
        return .result()
    }

    @concurrent
    private static func readableURL(for file: IntentFile) async throws -> URL {
        guard let type = file.type, type.conforms(to: .movie) || type.conforms(to: .audio) || file.fileURL != nil else {
            throw IntentFileError.notMedia
        }
        if let url = file.fileURL { return url }
        let root = FileManager.default.temporaryDirectory.appending(path: "cast-intents", directoryHint: .isDirectory)
        TemporaryMedia.removeOlderThanADay(in: root)
        let directory = root.appending(path: UUID().uuidString, directoryHint: .isDirectory)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let url = directory.appending(path: TemporaryMedia.safeName(file.filename), directoryHint: .notDirectory)
        try file.data.write(to: url, options: .atomic)
        return url
    }
}

enum IntentFileError: Error, CustomLocalizedStringResourceConvertible {
    case notMedia

    var localizedStringResource: LocalizedStringResource { "Choose a video or audio file." }
}
