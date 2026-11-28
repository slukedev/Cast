// swift-tools-version: 6.2
import PackageDescription

let package = Package(
    name: "CastKit",
    platforms: [.macOS("26.0")],
    products: [
        .library(name: "CastKit", targets: ["CastKit"]),
        .library(name: "CastIntegration", targets: ["CastIntegration"]),
        .library(name: "CastUI", targets: ["CastUI"]),
    ],
    targets: [
        .binaryTarget(name: "CastCoreFFI", path: "../build/CastCore.xcframework"),
        .target(
            name: "CastCore",
            dependencies: ["CastCoreFFI"],
            swiftSettings: [.swiftLanguageMode(.v5)],
            linkerSettings: [.linkedFramework("Security"), .linkedFramework("SystemConfiguration"), .linkedLibrary("resolv")]
        ),
        .target(name: "CastKit", dependencies: ["CastCore"]),
        .target(name: "CastIntegration", dependencies: ["CastKit"]),
        .target(name: "CastUI", dependencies: ["CastKit", "CastIntegration"]),
        .testTarget(name: "CastKitTests", dependencies: ["CastKit"]),
        .testTarget(name: "CastIntegrationTests", dependencies: ["CastIntegration"]),
        .testTarget(name: "CastUITests", dependencies: ["CastUI"]),
    ]
)
