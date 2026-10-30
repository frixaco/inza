// Cards at the edge: very long and deeply nested HTML, a large table, deep
// and long MathML, and odd Unicode (stacked combining marks, mixed
// right-to-left text, ZWJ emoji, a bidi override, astral CJK, a 5000-letter
// word). Each one goes through the real path (import, the core's card tree,
// the painter) at the phone width and at the largest Dynamic Type size; it
// must lay out in finite time with a finite size and never crash.
//
// With TEST_RUNNER_INZA_STRESS_DIR set, the renders are written there as
// PNG (<name>-<size>-<light|dark>.png) for a person to look at.

import InzaCardView
import UIKit
import XCTest
@testable import Inza

@MainActor
final class HeavyCardTests: XCTestCase {
    /// Notes, by ID: the YAML of their prompt (a block scalar) and answer.
    static let notes: [(id: String, prompt: String)] = {
        let zalgo = "Zalgo: " + "HELLO".map { String($0) + String(repeating: "\u{0301}\u{0316}\u{0334}", count: 17) }.joined()
        let mixed = "English עברית العربية 123 English (نص) [טקסט] end."
        let emoji = "👩‍👩‍👧‍👦 🏳️‍🌈 🧑🏽‍💻 🇺🇿 ❤️‍🔥 " + String(repeating: "👍🏿", count: 40)
        let bidi = "Before \u{202E}reversed by U+202E\u{202C} after; ZWJ\u{200D}ZWNJ\u{200C}BOM&#xFEFF;end."
        let astral = "𠀀𠀁𠀂 𪚥 𩸽 𝔘𝔫𝔦𝔠𝔬𝔡𝔢 𝟘𝟙𝟚 " + String(repeating: "𠮷", count: 60)
        let word = String(repeating: "abcdefghij", count: 500)
        let deep = String(repeating: "<blockquote>", count: 60) + "Deep inside" + String(repeating: "</blockquote>", count: 60)
        let deepList = String(repeating: "<ol><li>Level", count: 30) + " thirty" + String(repeating: "</li></ol>", count: 30)
        let long = (0..<1500).map { "<p>Paragraph \($0): the quick brown fox jumps over the lazy dog.</p>" }.joined()
        let table = "<table>" + (0..<100).map { r in "<tr>" + (0..<8).map { "<td>r\(r)c\($0)</td>" }.joined() + "</tr>" }.joined() + "</table>"
        var frac = "<mi>x</mi>"
        for i in 0..<30 { frac = "<mfrac><mrow>\(frac)</mrow><mn>\(i)</mn></mfrac>" }
        let deepMath = "<math display=\"block\">\(frac)</math>"
        let longMath = "<math display=\"block\"><mrow>" + String(repeating: "<mi>a</mi><mo>+</mo>", count: 600) + "<mn>1</mn></mrow></math>"
        let roots = "<math>" + String(repeating: "<msqrt>", count: 25) + "<mi>y</mi>" + String(repeating: "</msqrt>", count: 25) + "</math>"
        return [("zalgo", zalgo), ("mixed-rtl", mixed), ("emoji", emoji), ("bidi-controls", bidi), ("astral", astral),
                ("long-word", word), ("deep-html", deep), ("deep-list", deepList), ("long-html", long), ("big-table", table),
                ("deep-math", deepMath), ("long-math", longMath), ("nested-roots", roots)]
    }()

    private func deck(in dir: URL) throws -> URL {
        let items = Self.notes
        return try writeDeck(in: dir, id: "stress/heavy", title: "Heavy cards", count: items.count) { i in
            let html = items[i].prompt.split(separator: "\n", omittingEmptySubsequences: false).map { "        " + $0 }.joined(separator: "\n")
            return "  - id: \(items[i].id)\n    type: prompt_response\n    prompt: |\n\(html)\n    answer: Answer of \(items[i].id)\n"
        }
    }

    private var outputDir: URL? {
        ProcessInfo.processInfo.environment["INZA_STRESS_DIR"].flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0, isDirectory: true) }
    }

    func testHeavyCardsRender() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        let package = try deck(in: dir)
        let deck: String
        do {
            deck = try await importDeck(at: package, into: core)
        } catch {
            return XCTFail("the heavy deck did not import: \(describe(error).replacingOccurrences(of: "\n", with: " "))")
        }
        let query: [String: any Sendable] = ["deck": deck, "limit": 100]
        let rows = try await core.call("search", ["query": query], as: SearchPage.self).rows
        XCTAssertEqual(rows.count, Self.notes.count)
        let window = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.flatMap(\.windows).first)
        if let outputDir { try FileManager.default.createDirectory(at: outputDir, withIntermediateDirectories: true) }

        for row in rows {
            let name = String(row.noteKey.split(separator: ":").last ?? "")
            var start = Date()
            let shown = try await core.show(card: row.cardId, back: true)
            recordNumber("heavy card \(name): card tree", Date().timeIntervalSince(start) * 1000, "ms")
            for (size, category) in [("default", UIContentSizeCategory.large), ("ax5", .accessibilityExtraExtraExtraLarge)] {
                for style in outputDir == nil ? [UIUserInterfaceStyle.light] : [.light, .dark] {
                    start = Date()
                    let (image, height) = render(shown.card, in: window, category: category, style: style)
                    let t = Date().timeIntervalSince(start)
                    if style == .light { recordNumber("heavy card \(name): layout and draw, \(size)", t * 1000, "ms") }
                    // A guard against hangs only: a 1500-paragraph card
                    // takes about 12 s (one text view per paragraph, see
                    // the pass 3 report).
                    XCTAssertLessThan(t, 30, "\(name) \(size)")
                    XCTAssertGreaterThan(image.size.height, 60, "\(name) \(size) is empty")
                    XCTAssertTrue(height.isFinite && height < 2_000_000, "\(name) \(size): height \(height)")
                    if style == .light { recordNumber("heavy card \(name): height, \(size)", height, "pt") }
                    if let outputDir {
                        let file = outputDir.appendingPathComponent("\(name)-\(size)-\(style == .dark ? "dark" : "light").png")
                        try image.pngData()?.write(to: file)
                    }
                }
            }
        }
    }

    /// Parents measure their children on every layout pass; each view
    /// keeps its measured size per width, so measuring again is free.
    func testRepeatedMeasureIsCached() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        let notes = Self.notes.filter { ["long-html", "big-table"].contains($0.id) }
        let package = try writeDeck(in: dir, id: "stress/measure", title: "Measure", count: notes.count) { i in
            "  - id: \(notes[i].id)\n    type: prompt_response\n    prompt: |\n        \(notes[i].prompt)\n    answer: A\n"
        }
        let deck = try await importDeck(at: package, into: core)
        let query: [String: any Sendable] = ["deck": deck, "limit": 10]
        for row in try await core.call("search", ["query": query], as: SearchPage.self).rows {
            let shown = try await core.show(card: row.cardId, back: false)
            let view = CardView(frame: .zero)
            view.show(shown.card)
            var start = Date()
            let first = view.sizeThatFits(CGSize(width: 358, height: 0))
            let measure = Date().timeIntervalSince(start)
            start = Date()
            let second = view.sizeThatFits(CGSize(width: 358, height: 0))
            let again = Date().timeIntervalSince(start)
            recordNumber("\(row.noteKey): measure, then measure again", measure * 1000, "ms")
            XCTAssertEqual(first, second)
            XCTAssertLessThan(again, max(0.02, measure / 10), "\(row.noteKey) measured everything again")
        }
    }

    /// The card at 358 pt (a 390 pt phone with 16 pt margins) and its
    /// laid-out height; the image is cut at 2400 pt.
    private func render(_ card: Card, in window: UIWindow, category: UIContentSizeCategory, style: UIUserInterfaceStyle) -> (UIImage, CGFloat) {
        let stage = UIView()
        stage.backgroundColor = Palette.bg
        stage.traitOverrides.preferredContentSizeCategory = category
        stage.overrideUserInterfaceStyle = style
        var config = CardConfiguration()
        config.math = CoreMathRenderer.shared
        let view = CardView(frame: .zero)
        stage.addSubview(view)
        window.addSubview(stage)
        defer { stage.removeFromSuperview() }
        view.configuration = config
        view.show(card)
        let height = ceil(view.sizeThatFits(CGSize(width: 358, height: 0)).height)
        view.frame = CGRect(x: 16, y: 16, width: 358, height: height)
        stage.frame = CGRect(x: 0, y: 0, width: 390, height: min(height, 2400) + 32)
        stage.clipsToBounds = true
        stage.layoutIfNeeded()
        RunLoop.main.run(until: Date().addingTimeInterval(0.05))
        stage.layoutIfNeeded()
        let format = UIGraphicsImageRendererFormat()
        format.scale = 2
        format.opaque = true
        let image = UIGraphicsImageRenderer(bounds: stage.bounds, format: format).image { _ in
            stage.drawHierarchy(in: stage.bounds, afterScreenUpdates: true)
        }
        return (image, height)
    }
}
