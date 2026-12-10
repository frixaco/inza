// Card tree → views. One painter builds one card side.

import UIKit

@MainActor
final class Painter: InlineViewFactory {
    private let card: Card
    private let config: CardConfiguration
    private let traits: UITraitCollection
    private let store: TypedInputStore

    init(card: Card, config: CardConfiguration, traits: UITraitCollection, store: TypedInputStore) {
        self.card = card
        self.config = config
        self.traits = traits
        self.store = store
    }

    /// Design-system points, scaled for Dynamic Type.
    private func s(_ points: CGFloat) -> CGFloat { CardFonts.scaled(points, traits) }

    // MARK: Card

    func build() -> ColumnView {
        let root = ColumnView()
        for section in card.front {
            // `.card__face` gap: 20.
            root.add(sectionView(section, answerArea: false), spacing: s(20))
        }
        if !card.noteMedia.isEmpty {
            let row = FlowView()
            for slot in card.noteMedia { row.add(MediaViews.view(for: slot, provider: config.media, traits: traits)) }
            root.add(row, spacing: s(20), align: .center)
        }
        if !card.answer.isEmpty {
            // `.card__back`: a line above the answer, 20 below it.
            root.add(RuleView(), spacing: s(24))
            for (index, section) in card.answer.enumerated() {
                root.add(sectionView(section, answerArea: true), spacing: index == 0 ? s(20) : s(16))
            }
        }
        if !card.personal.isEmpty {
            root.add(RuleView(), spacing: s(24))
            let env = TextEnv(size: s(16), color: Palette.ink2, lineHeight: 1.5)
            root.add(partsColumn(card.personal, env: env), spacing: s(16))
        }
        return root
    }

    // MARK: Sections

    private func env(for field: Field, answerArea: Bool) -> TextEnv {
        switch (field, answerArea) {
        case (.hint, _):
            return TextEnv(size: s(18), color: Palette.ink2, lineHeight: 1.45)
        case (.extra, _):
            return TextEnv(size: s(18), color: Palette.ink2, lineHeight: 1.45)
        case (_, true):
            // `.t-card-answer`: 500 22/30.
            return TextEnv(size: s(22), weight: .medium, lineHeight: 30.0 / 22.0)
        case (_, false):
            // The size role comes from the core (`front_size`), so every
            // painter sizes the same card the same way.
            switch card.frontSize {
            case .word:
                // `.t-card-word`: 500 72/1.15.
                return TextEnv(size: s(72), weight: .medium, lineHeight: 1.2)
            case .sentence:
                // `.t-card-sentence`: 400 26/38.
                return TextEnv(size: s(26), lineHeight: 38.0 / 26.0)
            case .normal:
                // Body text of the card: the answer size, regular weight.
                return TextEnv(size: s(22), lineHeight: 1.45)
            }
        }
    }

    private func sectionView(_ section: Section, answerArea: Bool) -> UIView {
        switch section {
        case let .content(field, collapsed, parts):
            let env = env(for: field, answerArea: answerArea)
            let column = partsColumn(parts, env: env)
            return collapsed ? HintView(content: column, traits: traits) : column
        case let .occlusion(node):
            let wrapper = ColumnView()
            wrapper.add(OcclusionView(node: node, provider: config.media, traits: traits), align: .center)
            return wrapper
        case let .typedInput(slot):
            let field = TypedField(
                slot: slot, placeholder: "Type the answer", font: CardFonts.card(s(20)),
                store: store, corner: 10)
            let wrapper = ColumnView()
            wrapper.add(TypedInputView(field: field), align: .center)
            return wrapper
        case let .typedResults(slots):
            let column = ColumnView()
            let env = TextEnv(size: s(22), weight: .medium, alignment: .center)
            for slot in slots {
                let typedSlot = card.typed.first { $0.slot == slot }
                let result = TypedResultView(
                    expected: typedSlot?.expected, comparison: config.typedComparisons[slot],
                    env: env, traits: traits)
                column.add(result, spacing: s(12), align: .center)
            }
            return column
        case let .unknown(type):
            return unsupported("section \(type)")
        }
    }

    private func partsColumn(_ parts: [PartNode], env: TextEnv) -> ColumnView {
        let column = ColumnView()
        for part in parts {
            column.add(partView(part, env: env), spacing: s(14))
        }
        return column
    }

    // MARK: Parts

    /// Short runs of text center like `.card__face`; anything structured
    /// (lists, code, tables, long text) reads from the leading edge.
    private func isSimple(_ blocks: [Block]) -> Bool {
        var length = 0
        for block in blocks {
            switch block {
            case let .paragraph(inlines, _), let .heading(_, inlines, _):
                length += inlines.map(TextBuilder.plainText).joined().count
            case .math:
                continue
            default:
                return false
            }
        }
        return length <= 140
    }

    private func partView(_ part: PartNode, env base: TextEnv) -> UIView {
        var env = base
        if let lang = part.lang { env.lang = lang }
        if let dir = part.dir { env.dir = dir }
        let centered = isSimple(part.blocks)
        env.alignment = centered ? .center : .natural
        let align: ColumnView.Align = centered ? .center : .fill

        let column = ColumnView()
        if let label = part.label {
            // `.legend`: 500 13/18 Space Grotesk, ink-3.
            let legend = UILabel()
            legend.text = label
            legend.font = CardFonts.ui(s(13), weight: 500)
            legend.textColor = Palette.ink3
            legend.numberOfLines = 0
            legend.accessibilityTraits = .header
            column.add(legend, align: centered ? .center : .leading)
        }
        let blocks = blocksColumn(part.blocks, env: env, align: align)
        let beside = part.media.filter { $0.placement == .besideText }
        let below = part.media.filter { $0.placement != .besideText }
        let spacing = column.isEmpty ? 0 : s(4)
        if !beside.isEmpty {
            let buttons = beside.map { MediaViews.view(for: $0, provider: config.media, traits: traits) }
            if blocks.isEmpty {
                let row = FlowView()
                row.centered = centered
                buttons.forEach(row.add)
                column.add(row, spacing: spacing, align: centered ? .center : .fill)
            } else {
                column.add(BesideView(content: blocks, buttons: buttons, centered: centered), spacing: spacing, align: .fill)
            }
        } else if !blocks.isEmpty {
            column.add(blocks, spacing: spacing, align: .fill)
        }
        if !below.isEmpty {
            let row = FlowView()
            row.centered = centered || part.blocks.isEmpty
            for slot in below { row.add(MediaViews.view(for: slot, provider: config.media, traits: traits)) }
            column.add(row, spacing: column.isEmpty ? 0 : s(12), align: .fill)
        }
        return column
    }

    // MARK: Blocks

    private func builder(_ env: TextEnv) -> TextBuilder {
        TextBuilder(env: env, traits: traits, factory: self)
    }

    /// Paragraphs in a row share one text view, at most this many: one
    /// view per paragraph made a 1500-paragraph card take seconds, and one
    /// view for all of them would be one very tall text view.
    static var paragraphsPerTextView = 64

    private func blocksColumn(_ blocks: [Block], env: TextEnv, align: ColumnView.Align) -> ColumnView {
        let column = ColumnView()
        // About half a line between blocks.
        let spacing = env.size * 0.5
        var run = NSMutableAttributedString()
        var count = 0
        func flush() {
            guard count > 0 else { return }
            column.add(textView(run, env: env), spacing: spacing, align: align)
            run = NSMutableAttributedString()
            count = 0
        }
        for block in blocks {
            if case let .paragraph(inlines, attrs) = block {
                if count == Self.paragraphsPerTextView { flush() }
                let paragraph = builder(env.with(attrs)).paragraph(inlines, spacingBefore: count == 0 ? 0 : spacing)
                if count > 0 {
                    // The separator ends the previous paragraph, in its style.
                    var attributes = run.length > 0 ? run.attributes(at: run.length - 1, effectiveRange: nil) : [:]
                    attributes[.attachment] = nil
                    run.append(NSAttributedString(string: "\n", attributes: attributes))
                }
                run.append(paragraph)
                count += 1
                continue
            }
            flush()
            let (view, blockAlign) = blockView(block, env: env, align: align)
            column.add(view, spacing: spacing, align: blockAlign)
        }
        flush()
        return column
    }

    private func textView(_ text: NSAttributedString, env: TextEnv) -> UIView {
        !env.selectable && CardLabelView.canShow(text) ? CardLabelView(text) : CardTextView(text)
    }

    private func blockView(_ block: Block, env: TextEnv, align: ColumnView.Align) -> (UIView, ColumnView.Align) {
        switch block {
        case let .paragraph(inlines, attrs):
            // `blocksColumn` joins paragraphs; this is one on its own.
            return (textView(builder(env.with(attrs)).paragraph(inlines), env: env), align)

        case let .heading(level, inlines, attrs):
            var heading = env.with(attrs)
            let sizes: [CGFloat] = [32, 28, 24, 20, 18, 16]
            heading.size = s(sizes[max(0, min(5, level - 1))])
            heading.weight = .bold
            heading.lineHeight = 1.25
            let view = textView(builder(heading).paragraph(inlines), env: heading)
            view.accessibilityTraits.insert(.header)
            return (view, align)

        case let .blockquote(blocks, attrs):
            var quote = env.with(attrs)
            quote.color = Palette.ink2
            quote.alignment = .natural
            return (QuoteView(blocksColumn(blocks, env: quote, align: .fill)), .fill)

        case let .div(blocks, attrs):
            return (blocksColumn(blocks, env: env.with(attrs), align: align), .fill)

        case let .codeBlock(_, inlines, attrs):
            var code = env.with(attrs)
            code.family = .mono
            code.size = s(15)
            code.weight = .regular
            code.lineHeight = 22.0 / 15.0
            code.alignment = .left
            code.dir = .ltr
            code.color = Palette.ink
            return (CodeBlockView(builder(code).paragraph(inlines, trimTrailingNewline: true)), .fill)

        case let .list(list):
            var item = env.with(list.attrs)
            item.alignment = .natural
            if item.size > s(22) { item.size = s(22); item.lineHeight = 1.4 }
            let view = ListView(minimumGutter: item.size * 0.9)
            view.itemSpacing = item.size * 0.25
            for entry in list.items {
                let itemEnv = item.with(entry.attrs)
                let marker = entry.marker.isEmpty ? nil : builder(itemEnv).plain(entry.marker, color: Palette.ink2)
                view.add(marker: marker, content: blocksColumn(entry.blocks, env: itemEnv, align: .fill))
            }
            return (view, .fill)

        case let .definitionList(entries, attrs):
            var list = env.with(attrs)
            list.alignment = .natural
            if list.size > s(22) { list.size = s(22); list.lineHeight = 1.4 }
            let column = ColumnView()
            for entry in entries {
                var entryEnv = list.with(entry.attrs)
                switch entry.kind {
                case .term:
                    entryEnv.weight = .bold
                    column.add(blocksColumn(entry.blocks, env: entryEnv, align: .fill), spacing: list.size * 0.5)
                case .description:
                    let content = blocksColumn(entry.blocks, env: entryEnv, align: .fill)
                    column.add(IndentView(content, indent: s(24)), spacing: list.size * 0.2)
                }
            }
            return (column, .fill)

        case let .table(table):
            return (tableView(table, env: env.with(table.attrs)), align == .center ? .center : .leading)

        case let .math(mathml, style, attrs):
            let mathEnv = env.with(attrs)
            let color = (builder(mathEnv).attributes(style)[.foregroundColor] as? UIColor) ?? mathEnv.color
            if let hosted = config.math?.view(mathml: mathml, display: true, fontSize: mathEnv.size, color: color) {
                return (HostedMathView(hosted.view), .fill)
            }
            return (MathPlaceholderView(mathml: mathml, fontSize: mathEnv.size, color: color), .fill)

        case .rule:
            return (RuleView(), .fill)

        case let .unknown(type):
            return (unsupported("block \(type)"), .fill)
        }
    }

    private func tableView(_ table: Block.Table, env: TextEnv) -> UIView {
        var cellEnv = env
        cellEnv.size = min(env.size, s(18))
        cellEnv.lineHeight = 1.4
        cellEnv.alignment = .natural
        cellEnv.selectable = false
        var captionView: UIView?
        if !table.caption.isEmpty {
            var captionEnv = cellEnv
            captionEnv.size = s(14)
            captionEnv.color = Palette.ink3
            captionEnv.alignment = .center
            captionView = blocksColumn(table.caption, env: captionEnv, align: .center)
        }
        // The cells this card may still draw; the rest are counted.
        var rows: [(row: TableRow, cells: [TableCell])] = []
        var cut = 0
        var columns = 1
        for row in table.head + table.body + table.foot {
            let shown = Array(row.cells.prefix(cellsLeft))
            cellsLeft -= shown.count
            cut += row.cells.count - shown.count
            if !shown.isEmpty || cut == 0 { rows.append((row, shown)) }
            for cell in shown { columns = max(columns, cell.column + max(1, cell.colspan)) }
        }
        let grid = TableGridView(columns: min(columns, max(1, table.columns)), caption: captionView)
        for (row, cells) in rows {
            grid.addRow(cells.map { cell in
                var env = cellEnv.with(row.attrs).with(cell.attrs)
                if cell.header {
                    env.weight = .bold
                    env.alignment = .center
                }
                return (blocksColumn(cell.blocks, env: env, align: cell.header ? .center : .fill), cell)
            })
        }
        guard cut > 0 else { return grid }
        let column = ColumnView()
        column.add(grid, align: .leading)
        let note = UILabel()
        note.text = cut == 1 ? "1 more cell of this table is not shown." : "\(cut.formatted()) more cells of this table are not shown."
        note.font = CardFonts.ui(s(13), weight: 400)
        note.textColor = Palette.ink3
        note.numberOfLines = 0
        column.add(note, spacing: s(8), align: .leading)
        return column
    }

    /// The most table cells one card draws. A note of 100 KB holds 20 000
    /// cells, a view each: 1.4 s to lay out on a Mac's simulator, and
    /// memory in proportion. Cells past it are left out with a line that
    /// says how many, as on desktop.
    static let maxCells = 2000
    private var cellsLeft = Painter.maxCells

    private func unsupported(_ what: String) -> UIView {
        let label = UILabel()
        label.text = "Unsupported \(what)"
        label.font = CardFonts.ui(s(13), weight: 500)
        label.textColor = Palette.ink3
        return label
    }

    // MARK: InlineViewFactory

    func inputAttachment(slot: UInt32, placeholder: String?, font: UIFont) -> NSTextAttachment {
        let field = TypedField(slot: slot, placeholder: placeholder, font: font, store: store, corner: 6)
        return ViewAttachment(field: field, font: font)
    }

    func mathAttachment(mathml: String, font: UIFont, color: UIColor) -> NSTextAttachment? {
        guard let hosted = config.math?.view(mathml: mathml, display: false, fontSize: font.pointSize, color: color) else {
            return nil
        }
        let size = hosted.view.sizeThatFits(CGSize(width: 10_000, height: 10_000))
        return ViewAttachment(view: hosted.view, bounds: CGRect(x: 0, y: -hosted.baselineOffset, width: size.width, height: size.height))
    }
}
