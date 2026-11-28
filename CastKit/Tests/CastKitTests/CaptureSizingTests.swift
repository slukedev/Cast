@testable import CastKit
import Testing

struct CaptureSizingTests {
    @Test(arguments: [
        (3024, 1964, 1662, 1080),
        (1920, 1080, 1920, 1080),
        (1280, 720, 1280, 720),
        (5120, 2880, 1920, 1080),
    ])
    func fitsWithinFullHD(width: Int, height: Int, expectedWidth: Int, expectedHeight: Int) {
        let size = ScreenCaptureSource.fittedSize(width: width, height: height)
        #expect(size.width == expectedWidth)
        #expect(size.height == expectedHeight)
    }

    @Test func dimensionsAreAlwaysEven() {
        let size = ScreenCaptureSource.fittedSize(width: 2879, height: 1801)
        #expect(size.width.isMultiple(of: 2) && size.height.isMultiple(of: 2))
    }
}
