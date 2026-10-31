// Renders every side of every shared card fixture to PNG for the
// cross-platform screenshot comparison: light mode, and dark mode too
// when $INZA_SNAPSHOT_DIR is set.
//
// Output: $INZA_SNAPSHOT_DIR, else apps/ios/build/snapshots (git-ignored):
//   <dir>/<light|dark>/<fixture>__<variant or "default">__<front|back>.png
// Each image is a 390pt-wide card on the page ground, at 2x, with Dynamic
// Type at the default size. Pass the folder from xcodebuild with
// `TEST_RUNNER_INZA_SNAPSHOT_DIR=/path xcodebuild test ...`.

import InzaCardView
import UIKit
import XCTest
@testable import Inza

@MainActor
final class FixtureSnapshotTests: XCTestCase {
    static let width: CGFloat = 390
    static let margin: CGFloat = 16

    private var requestedDirectory: URL? {
        ProcessInfo.processInfo.environment["INZA_SNAPSHOT_DIR"].flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0, isDirectory: true) }
    }

    private var outputDirectory: URL {
        if let requestedDirectory { return requestedDirectory }
        // This file is apps/ios/InzaTests/FixtureSnapshotTests.swift.
        return URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("build/snapshots", isDirectory: true)
    }

    func testEveryFixtureDecodes() throws {
        let fixtures = try Fixture.loadAll()
        XCTAssertGreaterThanOrEqual(fixtures.count, 20, "fixtures missing from the app bundle")
        for fixture in fixtures {
            XCTAssertFalse(fixture.sides.isEmpty, fixture.name)
            for side in fixture.sides {
                XCTAssertTrue(Self.unknownNodes(in: side.card).isEmpty,
                              "\(fixture.name) \(side.variant) \(side.side): unknown nodes \(Self.unknownNodes(in: side.card))")
            }
        }
    }

    func testRenderEveryFixture() throws {
        let fixtures = try Fixture.loadAll()
        let window = try XCTUnwrap(hostWindow())
        for style in requestedDirectory == nil ? [UIUserInterfaceStyle.light] : [.light, .dark] {
            let folder = outputDirectory.appendingPathComponent(style == .dark ? "dark" : "light", isDirectory: true)
            try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
            window.overrideUserInterfaceStyle = style
            for fixture in fixtures {
                for side in fixture.sides {
                    let image = render(side.card, in: window)
                    XCTAssertGreaterThan(image.size.height, 60, "\(fixture.name) \(side.variant) \(side.side) is empty")
                    let variant = side.variant.isEmpty ? "default" : side.variant
                    let file = folder.appendingPathComponent("\(fixture.name)__\(variant)__\(side.side.rawValue).png")
                    try XCTUnwrap(image.pngData()).write(to: file)
                }
            }
        }
        window.overrideUserInterfaceStyle = .unspecified
    }

    private func hostWindow() -> UIWindow? {
        UIApplication.shared.connectedScenes
            .compactMap { $0 as? UIWindowScene }
            .flatMap(\.windows)
            .first
    }

    private func render(_ card: Card, in window: UIWindow) -> UIImage {
        let stage = UIView()
        stage.backgroundColor = Palette.bg
        var config = CardConfiguration()
        config.math = CoreMathRenderer.shared
        let view = CardView(card: card, configuration: config)
        stage.addSubview(view)
        window.addSubview(stage)
        defer { stage.removeFromSuperview() }

        let cardWidth = Self.width - Self.margin * 2
        let height = ceil(view.sizeThatFits(CGSize(width: cardWidth, height: 0)).height)
        view.frame = CGRect(x: Self.margin, y: Self.margin, width: cardWidth, height: height)
        stage.frame = CGRect(x: 0, y: 0, width: Self.width, height: height + Self.margin * 2)
        stage.layoutIfNeeded()
        // Let TextKit 2 place attachment views (inline inputs) and draw.
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        stage.layoutIfNeeded()

        let format = UIGraphicsImageRendererFormat()
        format.scale = 2
        format.opaque = true
        return UIGraphicsImageRenderer(bounds: stage.bounds, format: format).image { context in
            stage.drawHierarchy(in: stage.bounds, afterScreenUpdates: true)
        }
    }

    // MARK: Unknown node check

    private static func unknownNodes(in card: Card) -> [String] {
        var out: [String] = []
        func inlines(_ list: [Inline]) {
            for inline in list {
                switch inline {
                case let .unknown(type): out.append("inline \(type)")
                case let .ruby(base, annotation): inlines(base); inlines(annotation)
                default: break
                }
            }
        }
        func blocks(_ list: [Block]) {
            for block in list {
                switch block {
                case let .paragraph(i, _), let .heading(_, i, _), let .codeBlock(_, i, _): inlines(i)
                case let .blockquote(b, _), let .div(b, _): blocks(b)
                case let .list(list): list.items.forEach { blocks($0.blocks) }
                case let .definitionList(entries, _): entries.forEach { blocks($0.blocks) }
                case let .table(table):
                    blocks(table.caption)
                    (table.head + table.body + table.foot).forEach { $0.cells.forEach { blocks($0.blocks) } }
                case let .unknown(type): out.append("block \(type)")
                case .math, .rule: break
                }
            }
        }
        for section in card.front + card.answer {
            switch section {
            case let .content(_, _, parts): parts.forEach { blocks($0.blocks) }
            case let .unknown(type): out.append("section \(type)")
            default: break
            }
        }
        card.personal.forEach { blocks($0.blocks) }
        return out
    }
}
