// The card tree from the Rust crate `inza-render` (crates/render/src/tree.rs),
// decoded from its serde JSON. Field names are snake_case in JSON; the
// decoder converts them to camelCase. Enums tagged by `type` (or `kind`)
// decode by hand. Optional and empty fields are omitted by serde, so every
// such field has a default here.

import Foundation

public enum Side: String, Codable, Sendable { case front, back }

/// How large to draw the front content, decided by the core
/// (`inza_render::FrontSize`). The back uses the role of its front.
public enum FrontSize: String, Codable, Sendable {
    /// One word or a short term: `.t-card-word`.
    case word
    /// One short sentence: `.t-card-sentence`.
    case sentence
    /// Body text size.
    case normal
}

public enum NoteType: String, Codable, Sendable {
    case promptResponse = "prompt_response"
    case cloze
    case occlusion
}

/// One side of one card, in display order:
/// `front` → `noteMedia` → `answer` → `personal`.
public struct Card: Decodable, Sendable {
    public var noteType: NoteType
    public var variant: String
    public var side: Side
    public var lang: String?
    /// Absent in JSON: `normal`.
    public var frontSize: FrontSize
    public var front: [Section]
    public var noteMedia: [MediaSlot]
    public var answer: [Section]
    public var personal: [PartNode]
    public var typed: [TypedSlot]
    public var autoplay: [PlayItem]

    enum CodingKeys: String, CodingKey {
        case noteType, variant, side, lang, frontSize, front, noteMedia, answer, personal, typed, autoplay
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        noteType = try c.decode(NoteType.self, forKey: .noteType)
        variant = try c.decode(String.self, forKey: .variant)
        side = try c.decode(Side.self, forKey: .side)
        lang = try c.decodeIfPresent(String.self, forKey: .lang)
        frontSize = (try? c.decodeIfPresent(FrontSize.self, forKey: .frontSize)) ?? .normal
        front = try c.decodeIfPresent([Section].self, forKey: .front) ?? []
        noteMedia = try c.decodeIfPresent([MediaSlot].self, forKey: .noteMedia) ?? []
        answer = try c.decodeIfPresent([Section].self, forKey: .answer) ?? []
        personal = try c.decodeIfPresent([PartNode].self, forKey: .personal) ?? []
        typed = try c.decodeIfPresent([TypedSlot].self, forKey: .typed) ?? []
        autoplay = try c.decodeIfPresent([PlayItem].self, forKey: .autoplay) ?? []
    }

    /// The decoder for card tree JSON.
    public static func decoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }

    /// Decodes the serde JSON of one `Card`.
    public static func decode(_ json: Data) throws -> Card {
        try decoder().decode(Card.self, from: json)
    }
}

public enum Field: String, Codable, Sendable {
    case prompt, answer, hint, reverse, text, extra
    case maskAnswer = "mask_answer"
}

public enum Section: Decodable, Sendable {
    case content(field: Field, collapsed: Bool, parts: [PartNode])
    case occlusion(OcclusionNode)
    case typedInput(slot: UInt32)
    case typedResults(slots: [UInt32])
    /// A section type this painter does not know (a newer core).
    case unknown(type: String)

    enum CodingKeys: String, CodingKey { case type, field, collapsed, parts, occlusion, slot, slots }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        switch type {
        case "content":
            self = .content(
                field: try c.decode(Field.self, forKey: .field),
                collapsed: try c.decodeIfPresent(Bool.self, forKey: .collapsed) ?? false,
                parts: try c.decode([PartNode].self, forKey: .parts))
        case "occlusion":
            self = .occlusion(try c.decode(OcclusionNode.self, forKey: .occlusion))
        case "typed_input":
            self = .typedInput(slot: try c.decode(UInt32.self, forKey: .slot))
        case "typed_results":
            self = .typedResults(slots: try c.decode([UInt32].self, forKey: .slots))
        default:
            self = .unknown(type: type)
        }
    }
}

public struct PartNode: Decodable, Sendable {
    public var key: String
    public var label: String?
    public var lang: String?
    /// The base direction from the part's language; nil: the first strong
    /// character decides.
    public var dir: Dir?
    public var blocks: [Block]
    public var media: [MediaSlot]

    enum CodingKeys: String, CodingKey { case key, label, lang, dir, blocks, media }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        key = try c.decode(String.self, forKey: .key)
        label = try c.decodeIfPresent(String.self, forKey: .label)
        lang = try c.decodeIfPresent(String.self, forKey: .lang)
        dir = try c.decodeIfPresent(Dir.self, forKey: .dir)
        blocks = try c.decodeIfPresent([Block].self, forKey: .blocks) ?? []
        media = try c.decodeIfPresent([MediaSlot].self, forKey: .media) ?? []
    }
}

public enum MediaKind: String, Codable, Sendable { case image, audio, video }

public enum MediaPlacement: String, Codable, Sendable {
    case besideText = "beside_text"
    case belowText = "below_text"
    case standalone
    case noteRow = "note_row"
}

public struct MediaSlot: Codable, Sendable, Hashable {
    public var key: String
    public var kind: MediaKind
    public var src: String
    public var alt: String?
    public var label: String?
    public var placement: MediaPlacement
    /// Natural size in pixels, when known (images and videos), so the slot
    /// reserves its aspect ratio before the file loads.
    public var width: Double?
    public var height: Double?

    /// Width over height, when the core knows the natural size.
    public var aspectRatio: CGFloat? {
        guard let width, let height, width > 0, height > 0 else { return nil }
        return CGFloat(width / height)
    }
}

public struct PlayItem: Codable, Sendable, Hashable {
    public var key: String
    public var kind: MediaKind
    public var src: String
}

public struct TypedSlot: Codable, Sendable, Hashable {
    public var slot: UInt32
    /// The expected answer, on the back only.
    public var expected: String?
    public var cloze: String?
}

public enum Dir: String, Codable, Sendable { case ltr, rtl, auto }

public struct BlockAttrs: Codable, Sendable, Hashable {
    public var lang: String?
    public var dir: Dir?
    public var title: String?
    public init(lang: String? = nil, dir: Dir? = nil, title: String? = nil) {
        self.lang = lang
        self.dir = dir
        self.title = title
    }
}

public indirect enum Block: Decodable, Sendable {
    case paragraph(inlines: [Inline], attrs: BlockAttrs)
    case heading(level: Int, inlines: [Inline], attrs: BlockAttrs)
    case blockquote(blocks: [Block], attrs: BlockAttrs)
    case div(blocks: [Block], attrs: BlockAttrs)
    case codeBlock(language: String?, inlines: [Inline], attrs: BlockAttrs)
    case list(List)
    case definitionList(entries: [DefinitionEntry], attrs: BlockAttrs)
    case table(Table)
    case math(mathml: String, style: Style, attrs: BlockAttrs)
    case rule
    case unknown(type: String)

    public struct List: Sendable {
        public var ordered: Bool
        public var start: Int?
        public var reversed: Bool
        public var numberType: NumberType?
        public var items: [ListItem]
        public var attrs: BlockAttrs
    }

    public struct Table: Sendable {
        public var caption: [Block]
        public var head: [TableRow]
        public var body: [TableRow]
        public var foot: [TableRow]
        public var columns: Int
        public var attrs: BlockAttrs
    }

    enum CodingKeys: String, CodingKey {
        case type, inlines, attrs, level, blocks, language, ordered, start, reversed, numberType, items
        case entries, caption, head, body, foot, columns, mathml, style
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        let attrs = try c.decodeIfPresent(BlockAttrs.self, forKey: .attrs) ?? BlockAttrs()
        func blocks() throws -> [Block] { try c.decodeIfPresent([Block].self, forKey: .blocks) ?? [] }
        func inlines() throws -> [Inline] { try c.decodeIfPresent([Inline].self, forKey: .inlines) ?? [] }
        func rows(_ key: CodingKeys) throws -> [TableRow] { try c.decodeIfPresent([TableRow].self, forKey: key) ?? [] }
        switch type {
        case "paragraph":
            self = .paragraph(inlines: try inlines(), attrs: attrs)
        case "heading":
            self = .heading(level: try c.decode(Int.self, forKey: .level), inlines: try inlines(), attrs: attrs)
        case "blockquote":
            self = .blockquote(blocks: try blocks(), attrs: attrs)
        case "div":
            self = .div(blocks: try blocks(), attrs: attrs)
        case "code_block":
            self = .codeBlock(
                language: try c.decodeIfPresent(String.self, forKey: .language),
                inlines: try inlines(), attrs: attrs)
        case "list":
            self = .list(List(
                ordered: try c.decode(Bool.self, forKey: .ordered),
                start: try c.decodeIfPresent(Int.self, forKey: .start),
                reversed: try c.decodeIfPresent(Bool.self, forKey: .reversed) ?? false,
                numberType: try c.decodeIfPresent(NumberType.self, forKey: .numberType),
                items: try c.decodeIfPresent([ListItem].self, forKey: .items) ?? [],
                attrs: attrs))
        case "definition_list":
            self = .definitionList(
                entries: try c.decodeIfPresent([DefinitionEntry].self, forKey: .entries) ?? [],
                attrs: attrs)
        case "table":
            self = .table(Table(
                caption: try c.decodeIfPresent([Block].self, forKey: .caption) ?? [],
                head: try rows(.head), body: try rows(.body), foot: try rows(.foot),
                columns: try c.decode(Int.self, forKey: .columns),
                attrs: attrs))
        case "math":
            self = .math(
                mathml: try c.decode(String.self, forKey: .mathml),
                style: try c.decodeIfPresent(Style.self, forKey: .style) ?? Style(),
                attrs: attrs)
        case "rule":
            self = .rule
        default:
            self = .unknown(type: type)
        }
    }
}

public enum NumberType: String, Codable, Sendable {
    case decimal
    case lowerAlpha = "lower_alpha"
    case upperAlpha = "upper_alpha"
    case lowerRoman = "lower_roman"
    case upperRoman = "upper_roman"
}

public struct ListItem: Decodable, Sendable {
    /// The marker to draw, already computed (`"3."`, `"iv."`, `"•"`), or empty.
    public var marker: String
    public var value: Int?
    public var blocks: [Block]
    public var attrs: BlockAttrs

    enum CodingKeys: String, CodingKey { case marker, value, blocks, attrs }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        marker = try c.decodeIfPresent(String.self, forKey: .marker) ?? ""
        value = try c.decodeIfPresent(Int.self, forKey: .value)
        blocks = try c.decodeIfPresent([Block].self, forKey: .blocks) ?? []
        attrs = try c.decodeIfPresent(BlockAttrs.self, forKey: .attrs) ?? BlockAttrs()
    }
}

public enum DefinitionKind: String, Codable, Sendable { case term, description }

public struct DefinitionEntry: Decodable, Sendable {
    public var kind: DefinitionKind
    public var blocks: [Block]
    public var attrs: BlockAttrs

    enum CodingKeys: String, CodingKey { case kind, blocks, attrs }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        kind = try c.decode(DefinitionKind.self, forKey: .kind)
        blocks = try c.decodeIfPresent([Block].self, forKey: .blocks) ?? []
        attrs = try c.decodeIfPresent(BlockAttrs.self, forKey: .attrs) ?? BlockAttrs()
    }
}

public struct TableRow: Decodable, Sendable {
    public var cells: [TableCell]
    public var attrs: BlockAttrs

    enum CodingKeys: String, CodingKey { case cells, attrs }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        cells = try c.decodeIfPresent([TableCell].self, forKey: .cells) ?? []
        attrs = try c.decodeIfPresent(BlockAttrs.self, forKey: .attrs) ?? BlockAttrs()
    }
}

public enum CellScope: String, Codable, Sendable { case row, col, rowgroup, colgroup }

public struct TableCell: Decodable, Sendable {
    public var header: Bool
    /// The grid column this cell starts in, from 0.
    public var column: Int
    public var colspan: Int
    /// Already resolved: never 0, never past the end of the row group.
    public var rowspan: Int
    public var scope: CellScope?
    public var blocks: [Block]
    public var attrs: BlockAttrs

    enum CodingKeys: String, CodingKey { case header, column, colspan, rowspan, scope, blocks, attrs }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        header = try c.decodeIfPresent(Bool.self, forKey: .header) ?? false
        column = try c.decode(Int.self, forKey: .column)
        colspan = max(1, try c.decodeIfPresent(Int.self, forKey: .colspan) ?? 1)
        rowspan = max(1, try c.decodeIfPresent(Int.self, forKey: .rowspan) ?? 1)
        scope = try c.decodeIfPresent(CellScope.self, forKey: .scope)
        blocks = try c.decodeIfPresent([Block].self, forKey: .blocks) ?? []
        attrs = try c.decodeIfPresent(BlockAttrs.self, forKey: .attrs) ?? BlockAttrs()
    }
}

public indirect enum Inline: Decodable, Sendable {
    case text(String, style: Style)
    case lineBreak
    case ruby(base: [Inline], annotation: [Inline])
    case math(mathml: String, style: Style)
    /// A hidden cloze answer on the front. `text` is `[…]` or `[hint]`.
    case clozeHole(cloze: String, text: String, hint: String?)
    /// A typed-answer input in place of a hidden cloze answer.
    case input(slot: UInt32, cloze: String?, placeholder: String?)
    case unknown(type: String)

    enum CodingKeys: String, CodingKey { case type, text, style, base, annotation, mathml, cloze, hint, slot, placeholder }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let type = try c.decode(String.self, forKey: .type)
        let style = try c.decodeIfPresent(Style.self, forKey: .style) ?? Style()
        switch type {
        case "text":
            self = .text(try c.decode(String.self, forKey: .text), style: style)
        case "line_break":
            self = .lineBreak
        case "ruby":
            self = .ruby(
                base: try c.decodeIfPresent([Inline].self, forKey: .base) ?? [],
                annotation: try c.decodeIfPresent([Inline].self, forKey: .annotation) ?? [])
        case "math":
            self = .math(mathml: try c.decode(String.self, forKey: .mathml), style: style)
        case "cloze_hole":
            self = .clozeHole(
                cloze: try c.decode(String.self, forKey: .cloze),
                text: try c.decode(String.self, forKey: .text),
                hint: try c.decodeIfPresent(String.self, forKey: .hint))
        case "input":
            self = .input(
                slot: try c.decode(UInt32.self, forKey: .slot),
                cloze: try c.decodeIfPresent(String.self, forKey: .cloze),
                placeholder: try c.decodeIfPresent(String.self, forKey: .placeholder))
        default:
            self = .unknown(type: type)
        }
    }
}

public enum Baseline: String, Codable, Sendable { case normal, sub, `super` }

public struct ClozeMark: Codable, Sendable, Hashable {
    public var cloze: String
    /// The cloze this card asks for (shown after the reveal).
    public var active: Bool
}

public enum ColorName: String, Codable, Sendable, CaseIterable {
    case red, orange, yellow, green, blue, purple, gray
}

public enum HighlightKind: String, Codable, Sendable, CaseIterable {
    case comment, keyword, `operator`, string, number, constant, function, type, tag, attribute

    /// Mirrors `HighlightKind::color_name` in crates/render/src/highlight.rs.
    public var colorName: ColorName? {
        switch self {
        case .comment: .gray
        case .keyword: .purple
        case .operator: nil
        case .string: .green
        case .number, .constant: .orange
        case .function: .blue
        case .type: .yellow
        case .tag: .red
        case .attribute: .orange
        }
    }
}

/// The full style of a run of text.
public struct Style: Codable, Sendable, Hashable {
    public var bold = false
    public var italic = false
    public var underline = false
    public var strike = false
    public var inserted = false
    public var deleted = false
    public var mark = false
    public var small = false
    public var baseline: Baseline = .normal
    public var kbd = false
    public var samp = false
    public var `var` = false
    public var code = false
    public var link: String?
    public var color: ColorName?
    public var background: ColorName?
    public var lang: String?
    public var dir: Dir?
    public var title: String?
    public var highlight: HighlightKind?
    public var cloze: ClozeMark?

    public init() {}

    enum CodingKeys: String, CodingKey {
        case bold, italic, underline, strike, inserted, deleted, mark, small, baseline, kbd, samp
        case `var`, code, link, color, background, lang, dir, title, highlight, cloze
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        func flag(_ key: CodingKeys) throws -> Bool { try c.decodeIfPresent(Bool.self, forKey: key) ?? false }
        bold = try flag(.bold)
        italic = try flag(.italic)
        underline = try flag(.underline)
        strike = try flag(.strike)
        inserted = try flag(.inserted)
        deleted = try flag(.deleted)
        mark = try flag(.mark)
        small = try flag(.small)
        baseline = try c.decodeIfPresent(Baseline.self, forKey: .baseline) ?? .normal
        kbd = try flag(.kbd)
        samp = try flag(.samp)
        `var` = try flag(.var)
        code = try flag(.code)
        link = try c.decodeIfPresent(String.self, forKey: .link)
        color = try c.decodeIfPresent(ColorName.self, forKey: .color)
        background = try c.decodeIfPresent(ColorName.self, forKey: .background)
        lang = try c.decodeIfPresent(String.self, forKey: .lang)
        dir = try c.decodeIfPresent(Dir.self, forKey: .dir)
        title = try c.decodeIfPresent(String.self, forKey: .title)
        highlight = try c.decodeIfPresent(HighlightKind.self, forKey: .highlight)
        cloze = try c.decodeIfPresent(ClozeMark.self, forKey: .cloze)
    }
}

public enum Hide: String, Codable, Sendable { case all, one }

public enum MaskState: String, Codable, Sendable {
    /// Covered, not asked about.
    case covered
    /// Covered and highlighted: the mask this card asks about.
    case active
    /// Not covered.
    case uncovered
}

public struct OcclusionNode: Codable, Sendable {
    public var key: String
    public var src: String
    public var alt: String
    public var width: Double
    public var height: Double
    public var hide: Hide
    public var masks: [MaskNode]
}

public struct MaskNode: Codable, Sendable {
    public var id: String
    public var state: MaskState
    public var active: Bool
    public var shapes: [Shape]
}

public struct Point: Codable, Sendable, Hashable {
    public var x: Double
    public var y: Double
}

public enum Shape: Codable, Sendable {
    case rect(x: Double, y: Double, w: Double, h: Double)
    /// The ellipse inside this bounding rectangle.
    case ellipse(x: Double, y: Double, w: Double, h: Double)
    case polygon(points: [Point])
    case unknown(kind: String)

    enum CodingKeys: String, CodingKey { case kind, x, y, w, h, points }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let kind = try c.decode(String.self, forKey: .kind)
        func n(_ key: CodingKeys) throws -> Double { try c.decode(Double.self, forKey: key) }
        switch kind {
        case "rect": self = .rect(x: try n(.x), y: try n(.y), w: try n(.w), h: try n(.h))
        case "ellipse": self = .ellipse(x: try n(.x), y: try n(.y), w: try n(.w), h: try n(.h))
        case "polygon": self = .polygon(points: try c.decode([Point].self, forKey: .points))
        default: self = .unknown(kind: kind)
        }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        switch self {
        case let .rect(x, y, w, h), let .ellipse(x, y, w, h):
            if case .rect = self { try c.encode("rect", forKey: .kind) } else { try c.encode("ellipse", forKey: .kind) }
            try c.encode(x, forKey: .x)
            try c.encode(y, forKey: .y)
            try c.encode(w, forKey: .w)
            try c.encode(h, forKey: .h)
        case let .polygon(points):
            try c.encode("polygon", forKey: .kind)
            try c.encode(points, forKey: .points)
        case let .unknown(kind):
            try c.encode(kind, forKey: .kind)
        }
    }
}

// MARK: - Typed answers

/// `inza_render::DiffKind`.
public enum DiffKind: String, Codable, Sendable { case same, extra, missing }

public struct DiffSegment: Codable, Sendable, Hashable {
    public var kind: DiffKind
    public var text: String
    public init(kind: DiffKind, text: String) {
        self.kind = kind
        self.text = text
    }
}

/// `inza_render::TypedComparison`, the result of `compare_typed` in the
/// Rust core. It is not part of the card tree: the host computes it through
/// the core when the learner reveals the card, and passes it to the painter.
public struct TypedComparison: Codable, Sendable, Hashable {
    public var typed: String
    public var expected: String
    public var correct: Bool
    public var segments: [DiffSegment]
    public init(typed: String, expected: String, correct: Bool, segments: [DiffSegment]) {
        self.typed = typed
        self.expected = expected
        self.correct = correct
        self.segments = segments
    }
}
