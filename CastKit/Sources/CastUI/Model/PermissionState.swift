import Foundation

enum PermissionState: Sendable, Equatable {
    case unknown, checking, allowed, denied
}
