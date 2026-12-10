// Cards at the edge: very long and deeply nested HTML, a large table, a
// table of 1000-column spans, deep and long MathML, and odd Unicode (stacked combining marks, mixed
// right-to-left text, ZWJ emoji, a bidi override, astral CJK, a 5000-letter
// word). Each one goes through the real path (import, the core's card tree,
// the painter) at the phone width and at the largest Dynamic Type size; it
// must lay out in finite time with a finite size and never crash. A table
// of 20 000 cells and images that claim gigabytes of pixels are bounded.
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
        // The core cuts spans at 1000 grid columns: 1500 columns here.
        let spans = "<table><tr>" + String(repeating: "<td colspan=\"1000\" rowspan=\"0\">x</td>", count: 500)
            + String(repeating: "<tr><td>y</td>", count: 500) + "</table>"
        let roots = "<math>" + String(repeating: "<msqrt>", count: 25) + "<mi>y</mi>" + String(repeating: "</msqrt>", count: 25) + "</math>"
        return [("zalgo", zalgo), ("mixed-rtl", mixed), ("emoji", emoji), ("bidi-controls", bidi), ("astral", astral),
                ("long-word", word), ("deep-html", deep), ("deep-list", deepList), ("long-html", long), ("big-table", table), ("wide-spans", spans),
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
        let rows = try await core.search(SearchQuery(deck: deck, limit: 100)).rows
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
        for row in try await core.search(SearchQuery(deck: deck, limit: 10)).rows {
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

    /// A note of 100 KB holds 20 000 table cells. The painter made a view
    /// for each (seconds on the main thread, and memory in proportion); a
    /// card face now draws the first 2000 and says how many more there
    /// are, as desktop does.
    func testHugeTableDrawsItsFirstCells() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        let wide = "<table><tr>" + String(repeating: "<td>x", count: 20_000) + "</tr></table>"
        let package = try writeDeck(in: dir, id: "stress/wide", title: "Wide", count: 1) { _ in
            "  - id: wide\n    type: prompt_response\n    prompt: |\n        \(wide)\n    answer: A\n"
        }
        let deck = try await importDeck(at: package, into: core)
        let rows = try await core.search(SearchQuery(deck: deck, limit: 1)).rows
        let row = try XCTUnwrap(rows.first)
        let shown = try await core.show(card: row.cardId, back: true)
        let start = Date()
        let view = CardView(frame: .zero)
        view.show(shown.card)
        let height = view.sizeThatFits(CGSize(width: 358, height: 0)).height
        view.frame = CGRect(x: 0, y: 0, width: 358, height: height)
        view.layoutIfNeeded()
        let t = Date().timeIntervalSince(start)
        recordNumber("heavy card wide (20 000 cells): build and layout", t * 1000, "ms")
        let views = view.allSubviews
        let grid = try XCTUnwrap(views.first { String(describing: type(of: $0)) == "TableGridView" })
        XCTAssertEqual(grid.subviews.count, 2000)
        let texts = views.compactMap { ($0 as? UILabel)?.text }
        XCTAssertTrue(texts.contains("\(18_000.formatted()) more cells of this table are not shown."), "\(texts.suffix(3))")
        XCTAssertLessThan(t, 5)
    }

    /// A black PNG of `w`×`h` pixels, 1 bit each: 20 000 × 20 000 is a
    /// file of about 50 KB that decodes to 400 MB or more.
    static func blackPNG(_ w: UInt32, _ h: UInt32) throws -> Data {
        func be(_ v: UInt32) -> [UInt8] { withUnsafeBytes(of: v.bigEndian, Array.init) }
        func crc32(_ bytes: [UInt8]) -> UInt32 {
            var c: UInt32 = 0xFFFF_FFFF
            for b in bytes {
                c ^= UInt32(b)
                for _ in 0..<8 { c = c & 1 == 1 ? (c >> 1) ^ 0xEDB8_8320 : c >> 1 }
            }
            return ~c
        }
        func chunk(_ type: String, _ body: [UInt8]) -> [UInt8] {
            let typed = Array(type.utf8) + body
            return be(UInt32(body.count)) + typed + be(crc32(typed))
        }
        // Each row: filter 0 and w/8 zero bytes. zlib: a header, raw
        // deflate, and the Adler-32 of all zeros (a = 1, b = length).
        let raw = Int(h) * (1 + (Int(w) + 7) / 8)
        let deflated = try (Data(count: raw) as NSData).compressed(using: .zlib) as Data
        let zlib = [0x78, 0x01] + [UInt8](deflated) + be(UInt32(raw % 65521) << 16 | 1)
        let header = be(w) + be(h) + [1, 0, 0, 0, 0]
        return Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] + chunk("IHDR", header) + chunk("IDAT", zlib) + chunk("IEND", []))
    }

    /// A small file can claim a huge picture: a PNG of 50 KB with 20 000
    /// × 20 000 pixels decodes to gigabytes, on the main thread when the
    /// card draws. Such an image stays a placeholder; others decode at
    /// most 2048 px on their longest side (the card draws them smaller).
    func testTinyFileWithAHugePictureIsNotDecoded() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        let images = ["bomb": try Self.blackPNG(20_000, 20_000), "small": try Self.blackPNG(300, 200), "photo": try Self.blackPNG(8000, 6000)]
        let package = try writeDeck(in: dir, id: "stress/images", title: "Images", count: 1,
                                    assets: Dictionary(uniqueKeysWithValues: images.map { ("images/\($0.key).png", $0.value) })) { _ in
            "  - id: pictures\n    type: prompt_response\n    prompt:\n      - html: Pictures\n        media:\n"
                + images.keys.sorted().map { "          - {kind: image, src: assets/images/\($0).png, alt: \($0)}\n" }.joined()
                + "    answer: A\n"
        }
        let deck = try await importDeck(at: package, into: core)
        let rows = try await core.search(SearchQuery(deck: deck, limit: 1)).rows
        let row = try XCTUnwrap(rows.first)
        let shown = try await core.show(card: row.cardId, back: false)
        XCTAssertEqual(Set(shown.media.keys), Set(images.keys.map { "assets/images/\($0).png" }))
        for (src, info) in shown.media {
            let bytes = await core.media(sha256: info.sha256)
            XCTAssertNotNil(bytes, src)
        }
        let settings = isolatedSettings()
        defer { settings.destroy() }
        let provider = CoreMediaProvider(core: core, sync: SyncController(core: core, settings: settings))
        provider.media = shown.media
        var sizes: [String: CGSize] = [:]
        for name in images.keys {
            provider.loadImage(src: "assets/images/\(name).png") { image in
                sizes[name] = image.map { CGSize(width: $0.size.width * $0.scale, height: $0.size.height * $0.scale) } ?? .zero
            }
        }
        await eventually("every image answered") { sizes.count == 3 }
        XCTAssertEqual(sizes["bomb"], .zero, "not decoded")
        XCTAssertEqual(sizes["small"], CGSize(width: 300, height: 200))
        XCTAssertEqual(sizes["photo"], CGSize(width: 2048, height: 1536))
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
