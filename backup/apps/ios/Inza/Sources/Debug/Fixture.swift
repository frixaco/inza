// The shared card fixtures (crates/render/fixtures/cards), copied into the
// bundle as `Fixtures/` by the "Copy card fixtures" build phase.

import Foundation
import InzaCardView

struct RenderedSide: Decodable {
    let variant: String
    let side: Side
    let card: Card
}

struct Fixture {
    /// The file name without `.json`, such as `02-kaishi-watashi`.
    let name: String
    let description: String
    /// Every card side, in the order of `<name>.expected.json`.
    let sides: [RenderedSide]

    /// Front and back of each variant, in card order.
    var variants: [(variant: String, front: Card?, back: Card?)] {
        var order: [String] = []
        var fronts: [String: Card] = [:]
        var backs: [String: Card] = [:]
        for side in sides {
            if !order.contains(side.variant) { order.append(side.variant) }
            switch side.side {
            case .front: fronts[side.variant] = side.card
            case .back: backs[side.variant] = side.card
            }
        }
        return order.map { ($0, fronts[$0], backs[$0]) }
    }

    enum LoadError: Error { case missingFolder }

    static func directory(in bundle: Bundle = .main) -> URL? {
        bundle.resourceURL?.appendingPathComponent("Fixtures", isDirectory: true)
    }

    static func loadAll(bundle: Bundle = .main) throws -> [Fixture] {
        guard let dir = directory(in: bundle) else { throw LoadError.missingFolder }
        let files = try FileManager.default.contentsOfDirectory(atPath: dir.path)
        let names = files
            .filter { $0.hasSuffix(".expected.json") }
            .map { String($0.dropLast(".expected.json".count)) }
            .sorted()
        let decoder = Card.decoder()
        struct Source: Decodable { let description: String }
        return try names.map { name in
            let expected = try Data(contentsOf: dir.appendingPathComponent("\(name).expected.json"))
            let source = try? Data(contentsOf: dir.appendingPathComponent("\(name).json"))
            let description = source.flatMap { try? decoder.decode(Source.self, from: $0).description } ?? ""
            return Fixture(name: name, description: description, sides: try decoder.decode([RenderedSide].self, from: expected))
        }
    }
}

/// Debug only: sample answers the gallery types into typed fixtures, so the
/// back shows a diff. Keyed by `<fixture>/<variant>`, then slot.
enum SampleTyped {
    static let answers: [String: [UInt32: String]] = [
        "04-de-tisch/": [0: "die Tisch"],
        "05-rust-move/c1": [0: "moved"],
        "10-ruby-in-cloze/c1": [0: "私"],
        "10-ruby-in-cloze/c2": [0: "がくせ"],
        "10-ruby-in-cloze/c3": [0: "感"],
        "19-reverse-rules/": [0: "pero"],
    ]
}
