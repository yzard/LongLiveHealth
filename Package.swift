// swift-tools-version: 6.2
import PackageDescription

// Apple platforms use CryptoKit. Linux Core tests use the same SHA256 API from Swift Crypto.
#if os(Linux)
let packages: [Package.Dependency] = [.package(url: "https://github.com/apple/swift-crypto.git", exact: "3.15.1")]
let coreDependencies: [Target.Dependency] = [.product(name: "Crypto", package: "swift-crypto")]
#else
let packages: [Package.Dependency] = []
let coreDependencies: [Target.Dependency] = []
#endif

let package = Package(
    name: "LongLiveHealthCore",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "LongLiveHealthCore", targets: ["LongLiveHealthCore"])],
    dependencies: packages,
    targets: [
        .target(name: "LongLiveHealthCore", dependencies: coreDependencies, path: "src/shared/Core", resources: [.process("Resources")]),
        .testTarget(name: "LongLiveHealthCoreTests", dependencies: ["LongLiveHealthCore"], path: "tests/shared/Core")
    ]
)
