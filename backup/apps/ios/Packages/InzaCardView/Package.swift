// swift-tools-version: 6.0

import PackageDescription

let package = Package(
    name: "InzaCardView",
    platforms: [.iOS(.v18)],
    products: [
        .library(name: "InzaCardView", targets: ["InzaCardView"]),
    ],
    targets: [
        .target(
            name: "InzaCardView",
            resources: [.copy("Resources/Fonts")]
        ),
    ]
)
