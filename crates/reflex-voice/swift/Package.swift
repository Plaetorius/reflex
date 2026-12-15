// swift-tools-version: 6.0
// Minimal Core ML shim for reflex-voice: a helper process that runs the
// Parakeet models on the Neural Engine through FluidAudio and speaks a small
// pipe protocol with the Rust side. See ../README.md and Sources/main.swift.
import PackageDescription

let package = Package(
    name: "ReflexVoiceCoreML",
    platforms: [.macOS(.v14)],
    products: [
        .executable(name: "reflex-voice-coreml", targets: ["ReflexVoiceCoreML"])
    ],
    dependencies: [
        // Apache-2.0. Pinned exactly: a new FluidAudio release is a deliberate update.
        .package(url: "https://github.com/FluidInference/FluidAudio.git", exact: "0.18.7")
    ],
    targets: [
        .executableTarget(
            name: "ReflexVoiceCoreML",
            dependencies: [.product(name: "FluidAudio", package: "FluidAudio")],
            path: "Sources",
            swiftSettings: [.swiftLanguageMode(.v5)]
        )
    ]
)
