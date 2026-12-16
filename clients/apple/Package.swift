// swift-tools-version: 5.9
import PackageDescription
var targets: [Target] = [
    .target(name: "RDCore"),
    .target(name: "RDSSH", dependencies: ["RDCore", "CLibSSH2"]),
    .executableTarget(name: "rdwire", dependencies: ["RDCore", "RDSSH"]),
    .testTarget(name: "RDCoreTests", dependencies: ["RDCore", "RDSSH"], resources: [.copy("Fixtures")])
]
#if os(Linux)
targets.append(.systemLibrary(name: "CLibSSH2", pkgConfig: "libssh2", providers: [.apt(["libssh2-1-dev"])]))
#else
targets.append(.binaryTarget(name: "CLibSSH2", path: "Frameworks/CLibSSH2.xcframework"))
targets.append(.target(name: "RDMetal", dependencies: ["RDCore"], resources: [.process("Resources")]))
targets.append(.target(name: "RDAppleUI", dependencies: ["RDCore", "RDSSH", "RDMetal"]))
#endif
var products: [Product] = [.library(name: "RDCore", targets: ["RDCore"]), .library(name: "RDSSH", targets: ["RDSSH"]), .executable(name: "rdwire", targets: ["rdwire"])]
#if !os(Linux)
products += [.library(name: "RDAppleUI", targets: ["RDAppleUI"]), .library(name: "RDMetal", targets: ["RDMetal"])]
#endif
let package = Package(name: "RDHostApple", platforms: [.macOS(.v13), .iOS(.v16)], products: products, targets: targets, swiftLanguageVersions: [.v5])
