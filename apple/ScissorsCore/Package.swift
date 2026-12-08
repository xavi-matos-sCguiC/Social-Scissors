// swift-tools-version: 6.0
import PackageDescription

let package = Package(
    name: "ScissorsCore",
    // The iOS floor is provisional (see apple/README.md); change it here and
    // in IPHONEOS_DEPLOYMENT_TARGET in scripts/build-apple.sh.
    platforms: [.iOS(.v18), .macOS(.v15)],
    products: [
        .library(name: "ScissorsCore", targets: ["ScissorsCore"]),
    ],
    targets: [
        // Built by scripts/build-apple.sh; not committed.
        .binaryTarget(name: "ScissorsFFI", path: "ScissorsFFI.xcframework"),
        .target(name: "ScissorsCore", dependencies: ["ScissorsFFI"]),
        .testTarget(name: "ScissorsCoreTests", dependencies: ["ScissorsCore"]),
    ],
    swiftLanguageModes: [.v6]
)
