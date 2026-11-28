@testable import CastKit
import Foundation
import ScreenCaptureKit
import Testing

struct CaptureErrorTests {
    @Test(arguments: [
        (SCStreamError.Code.userDeclined, CaptureError.permissionDenied),
        (.userStopped, .stoppedByUser),
        (.noDisplayList, .displayNotFound),
        (.noCaptureSource, .displayNotFound),
        (.noWindowList, .windowNotFound),
        (.systemStoppedStream, .systemStopped),
        (.failedApplicationConnectionInterrupted, .systemStopped),
    ])
    func classifiesScreenCaptureKitErrors(code: SCStreamError.Code, expected: CaptureError) {
        #expect(CaptureError.classify(scError(code)) == expected)
    }

    @Test func unknownErrorsKeepTheirCode() {
        #expect(CaptureError.classify(NSError(domain: "x", code: 42)) == .failed(code: 42))
        #expect(CaptureError.classify(CaptureError.windowNotFound) == .windowNotFound)
    }

    @Test func onlyPermissionLossBecomesAPermissionFailure() {
        #expect(CaptureError.permissionDenied.castFailure == .permissionDenied)
        for error in [CaptureError.displayNotFound, .systemStopped, .noFrames, .failed(code: 1)] {
            #expect(error.castFailure == .capture)
        }
    }

    @Test func permissionLossAndUserStopsAreNotRetried() {
        #expect(!CaptureError.permissionDenied.isRecoverable)
        #expect(!CaptureError.stoppedByUser.isRecoverable)
        #expect(CaptureError.systemStopped.isRecoverable)
        #expect(CaptureError.displayNotFound.isRecoverable)
    }

    @Test func aMissingDisplayFallsBackToTheMainDisplayOnce() {
        #expect(CaptureTarget.display(0xBEEF).fallback == .display(CGMainDisplayID()))
        #expect(CaptureTarget.display(CGMainDisplayID()).fallback == nil)
        #expect(CaptureTarget.window(5).fallback == nil)
    }

    @Test func contentFitsInsideTheEncodedSizeWithoutStretching() {
        let rect = ScreenCaptureSource.aspectFit(contentWidth: 3000, contentHeight: 1000, in: (1920, 1080))
        #expect(rect.width == 1920 && rect.height == 640)
        #expect(rect.minY == 220)
        let same = ScreenCaptureSource.aspectFit(contentWidth: 3840, contentHeight: 2160, in: (1920, 1080))
        #expect(same == CGRect(x: 0, y: 0, width: 1920, height: 1080))
    }
}
