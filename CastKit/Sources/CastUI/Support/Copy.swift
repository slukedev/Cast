import CastIntegration
import CastKit

enum Copy {
    static let appName = "Cast"

    static let sourceScreen = "Screen"
    static let sourceWindow = "Window"
    static let sourceFile = "File"
    static let sourceURL = "URL"
    static let sourceLabel = "Source"
    static let display = "Display"
    static let window = "Window"
    static let chooseWindow = "Choose a Window"
    static let file = "File"
    static let noFile = "None"
    static let chooseFile = "Choose\u{2026}"
    static let address = "Address"
    static let addressPrompt = "https://"
    static let addressInvalid = "Enter a full web address."
    static let quality = "Quality"
    static let defaultQuality = "Default Quality"
    static let systemPicker = "System Picker"
    static let systemPickerFooter = "macOS asks what to share when you press Cast. Screen Recording access isn\u{2019}t needed."
    static let permissionOffFooter = "macOS asks what to share when you press Cast."
    static let needsScreenRecording = "Allow Screen Recording to cast your screen."
    static let noDisplay = "No display found."
    static let chooseWindowReason = "Choose a window to cast."
    static let windowGone = "That window is no longer open. Choose another."
    static let chooseFileReason = "Choose a video or audio file to cast."
    static let enterAddress = "Enter a web address to cast."
    static let dropUnsupported = "Only video and audio files can be cast."
    static let qualityAutomatic = "Automatic"

    static let devices = "Devices"
    static let searchingTitle = "Looking for Devices"
    static let noDevicesTitle = "No Devices Found"
    static let noDevicesDetail = "Make sure this Mac and your device are on the same Wi-Fi."
    static let searchAgain = "Search Again"
    static let localNetworkTitle = "Local Network Is Off"
    static let privacyAction = "Open Privacy Settings"
    static let screenRecordingTitle = "Screen Recording Is Off"
    static let setupNeededTitle = "Finish Setup"
    static let setupNeededDetail = "Open Cast to allow device discovery."
    static let trustAgain = "Trust Again"
    static let trustIdentityChanged = "This device\u{2019}s identity changed."
    static let trustCancel = "Cancel"

    static let cast = "Cast"
    static let stop = "Stop"
    static let tryAgain = "Try Again"
    static let pause = "Pause"
    static let resume = "Resume"
    static let volume = "Volume"
    static let mute = "Mute"
    static let unmute = "Unmute"
    static let on = "On"
    static let off = "Off"
    static let connecting = "Connecting"
    static let casting = "Casting"
    static let buffering = "Buffering"
    static let paused = "Paused"
    static let dropHint = "Drop a Video to Cast It"

    static let setupTitle = "Set Up Cast"
    static let localNetwork = "Local Network"
    static let localNetworkDetail = "Find devices on your Wi-Fi."
    static let screenRecording = "Screen Recording"
    static let screenRecordingDetail = "Show your screen on a device."
    static let checking = "Checking"
    static let allow = "Allow"
    static let allowed = "Allowed"
    static let notAllowed = "Not Allowed"
    static let openSettings = "Open Settings"
    static let continueSetup = "Continue"

    static let openCast = "Open Cast"
    static let quit = "Quit Cast"

    static let settings = "Settings"
    static let general = "General"
    static let castingPane = "Casting"
    static let advanced = "Advanced"
    static let about = "About"
    static let launchAtLogin = "Open at Login"
    static let loginApproval = "Approve Cast in Login Items settings."
    static let openLoginItems = "Open Login Items"
    static let menuBarItem = "Show in Menu Bar"
    static let globalShortcut = "Cast Shortcut"
    static let shortcutKeys = "\u{2303}\u{2325}\u{2318}C"
    static let failureNotifications = "Notify When a Cast Fails"
    static let startWith = "Start With"
    static let resumeAfterWake = "Resume After Wake"
    static let resumeAfterWakeFooter = "Restarts a screen cast when the Mac wakes, if the device is still on your network."
    static let keepAwake = "Keep Mac Awake While Casting"
    static let keepAwakeFooter = "Stops the display from sleeping during a screen cast, and the Mac from sleeping during a file cast."
    static let shortcutRecording = "Type Shortcut"
    static let shortcutRecord = "Change\u{2026}"
    static let shortcutReset = "Reset"
    static let shortcutTaken = "Another app is using this shortcut."
    static let notSetUp = "Not Set Up"
    static let permissions = "Permissions"
    static let trustedDevices = "Trusted Devices"
    static let forgetDevices = "Forget Trusted Devices"
    static let forgetFooter = "Cast remembers each device\u{2019}s identity after the first cast and warns you if it changes. Forgotten devices are trusted again the next time you cast to them."
    static let cancel = "Cancel"
    static let setup = "Setup"
    static let showAgain = "Show Again"
    static let forgetAll = "Forget All\u{2026}"
    static let license = "Released under the GPL v3."

    static func status(for status: DeviceStatus) -> String? {
        switch status {
        case .idle: nil
        case .connecting: connecting
        case .casting(let isPaused, let isBuffering): isPaused ? paused : (isBuffering ? buffering : casting)
        case .failed(.certificateChanged): trustIdentityChanged
        case .failed(let failure): FailureCopy.message(for: failure)
        }
    }

    static func trustTitle(_ name: String) -> String { "Trust \(name) Again?" }

    static let trustMessage = "Cast remembers each device it has cast to. This one now identifies itself differently, which usually means it was reset or replaced. If that is expected, trust it again to continue."

    static func deviceCount(_ count: Int) -> String {
        count == 1 ? "1 device" : "\(count) devices"
    }

    static func forgetTitle(count: Int) -> String {
        count == 1 ? "Forget 1 Device?" : "Forget \(count) Devices?"
    }

    static func forgetButton(count: Int) -> String {
        count == 1 ? "Forget 1 Device" : "Forget \(count) Devices"
    }

    static func castAccessibility(_ name: String) -> String { "Cast to \(name)" }
    static func trustAccessibility(_ name: String) -> String { "Trust \(name) again" }
    static func stopAccessibility(_ name: String) -> String { "Stop casting to \(name)" }
}
