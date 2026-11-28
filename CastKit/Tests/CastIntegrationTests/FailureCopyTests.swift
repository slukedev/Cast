import CastIntegration
import CastKit
import Testing

struct FailureCopyTests {
    @Test(arguments: [CastFailure.permissionDenied, .unreachable, .secure, .certificateChanged, .busy, .playback, .capture, .localNetworkDenied, .unknown])
    func everyFailureHasShortCopy(failure: CastFailure) {
        let message = FailureCopy.message(for: failure)
        #expect(!message.isEmpty && message.count < 60)
        #expect(!message.contains("\u{2014}"))
    }
}
