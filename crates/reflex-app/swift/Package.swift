// swift-tools-version: 6.0
// The Reflex menu-bar shell: a thin AppKit front end for the Rust engine.
// It starts the bundled `reflex serve` as a child process and speaks JSON
// lines with it (see ../README.md, "The serve protocol"). It holds no logic:
// no matching, no gate, no routes. No dependencies.
import PackageDescription

let package = Package(
    name: "ReflexShell",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "Reflex", targets: ["ReflexShell"])
    ],
    targets: [
        .target(name: "ReflexProtocol", path: "Sources/ReflexProtocol"),
        .executableTarget(
            name: "ReflexShell",
            dependencies: ["ReflexProtocol"],
            path: "Sources/ReflexShell",
            swiftSettings: [.swiftLanguageMode(.v5)]
        ),
        .testTarget(
            name: "ReflexProtocolTests",
            dependencies: ["ReflexProtocol"],
            path: "Tests/ReflexProtocolTests"
        ),
    ]
)
