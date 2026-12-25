// swift-tools-version: 6.0
import PackageDescription

// The part of the iPad app you touch while connected. No outside packages.
// macOS is listed so the maths and key handling can be tested without a simulator;
// the views themselves are iPad only.
let package = Package(
    name: "SessionView",
    platforms: [.iOS("17.5"), .macOS(.v14)],
    products: [.library(name: "SessionView", targets: ["SessionView"])],
    targets: [
        .target(name: "SessionView"),
        .testTarget(name: "SessionViewTests", dependencies: ["SessionView"]),
    ],
    swiftLanguageModes: [.v6]
)
