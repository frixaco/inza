// Tables: a grid of cell views with collapsed 1pt borders. Columns get
// their natural width when the table fits; otherwise widths shrink in
// proportion and cells wrap.

import UIKit

final class TableGridView: UIView {
    struct Cell {
        let view: ColumnView
        let row: Int
        let column: Int
        let colspan: Int
        let rowspan: Int
        let header: Bool
    }

    private let caption: UIView?
    private var cells: [Cell] = []
    private let columns: Int
    private var rowCount = 0
    private let cellPadding = UIEdgeInsets(top: 6, left: 10, bottom: 6, right: 10)
    private let minimumColumn: CGFloat = 44
    private let captionGap: CGFloat = 6

    // Laid-out geometry, in this view's coordinates.
    private var cellFrames: [CGRect] = []

    init(columns: Int, caption: UIView?) {
        self.columns = max(1, columns)
        self.caption = caption
        super.init(frame: .zero)
        backgroundColor = .clear
        isOpaque = false
        contentMode = .redraw
        if let caption { addSubview(caption) }
    }

    required init?(coder: NSCoder) { fatalError() }

    func addRow(_ row: [(view: ColumnView, cell: TableCell)]) {
        for (view, cell) in row {
            view.padding = cellPadding
            addSubview(view)
            cells.append(Cell(
                view: view, row: rowCount, column: min(cell.column, columns - 1),
                colspan: max(1, min(cell.colspan, columns - cell.column)), rowspan: max(1, cell.rowspan),
                header: cell.header))
        }
        rowCount += 1
        geometries = [:]
    }

    private struct Geometry {
        var columnX: [CGFloat]
        var columnWidth: [CGFloat]
        var rowY: [CGFloat]
        var rowHeight: [CGFloat]
        var captionHeight: CGFloat
        var tableWidth: CGFloat { columnWidth.reduce(0, +) + 1 }
        var height: CGFloat
    }

    private func geometry(width: CGFloat) -> Geometry {
        let border: CGFloat = 1
        let available = max(CGFloat(columns) * minimumColumn, width - border)
        // Natural column widths from single-column cells.
        var natural = [CGFloat](repeating: minimumColumn, count: columns)
        for cell in cells where cell.colspan == 1 {
            let fit = cell.view.sizeThatFits(CGSize(width: 10_000, height: CGFloat.greatestFiniteMagnitude))
            natural[cell.column] = max(natural[cell.column], ceil(fit.width) + border)
        }
        // Spanning cells widen their columns evenly when needed.
        for cell in cells where cell.colspan > 1 {
            let fit = ceil(cell.view.sizeThatFits(CGSize(width: 10_000, height: CGFloat.greatestFiniteMagnitude)).width) + border
            let range = cell.column..<(cell.column + cell.colspan)
            let current = range.reduce(0) { $0 + natural[$1] }
            if fit > current {
                let extra = (fit - current) / CGFloat(cell.colspan)
                for c in range { natural[c] += extra }
            }
        }
        var widths = natural
        let total = natural.reduce(0, +)
        if total > available {
            // Shrink columns wider than an even share, keeping narrow ones.
            let share = available / CGFloat(columns)
            let narrow = natural.filter { $0 <= share }.reduce(0, +)
            let wideTotal = total - narrow
            let wideAvailable = available - narrow
            widths = natural.map { $0 <= share ? $0 : max(minimumColumn, floor($0 * wideAvailable / wideTotal)) }
        }
        var columnX = [CGFloat](repeating: 0, count: columns)
        for c in 1..<max(1, columns) where columns > 1 { columnX[c] = columnX[c - 1] + widths[c - 1] }

        var captionHeight: CGFloat = 0
        if let caption {
            captionHeight = ceil(caption.sizeThatFits(CGSize(width: width, height: .greatestFiniteMagnitude)).height) + captionGap
        }

        func spanWidth(_ cell: Cell) -> CGFloat {
            (cell.column..<(cell.column + cell.colspan)).reduce(0) { $0 + widths[$1] } - border
        }
        var heights = [CGFloat](repeating: 0, count: max(rowCount, 1))
        for cell in cells where cell.rowspan == 1 {
            let fit = cell.view.sizeThatFits(CGSize(width: spanWidth(cell), height: .greatestFiniteMagnitude))
            heights[cell.row] = max(heights[cell.row], ceil(fit.height) + border)
        }
        for cell in cells where cell.rowspan > 1 {
            let last = min(rowCount - 1, cell.row + cell.rowspan - 1)
            let fit = ceil(cell.view.sizeThatFits(CGSize(width: spanWidth(cell), height: .greatestFiniteMagnitude)).height) + border
            let current = (cell.row...last).reduce(0) { $0 + heights[$1] }
            if fit > current { heights[last] += fit - current }
        }
        var rowY = [CGFloat](repeating: captionHeight, count: heights.count)
        for r in 1..<max(1, heights.count) where heights.count > 1 { rowY[r] = rowY[r - 1] + heights[r - 1] }
        let height = captionHeight + heights.reduce(0, +) + border
        return Geometry(columnX: columnX, columnWidth: widths, rowY: rowY, rowHeight: heights, captionHeight: captionHeight, height: height)
    }

    /// Geometry by width; measuring every cell is the slow part.
    private var geometries: [CGFloat: Geometry] = [:]

    private func cachedGeometry(width: CGFloat) -> Geometry {
        if let g = geometries[width] { return g }
        let g = geometry(width: width)
        geometries[width] = g
        return g
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        let g = cachedGeometry(width: size.width)
        return CGSize(width: min(size.width, g.tableWidth), height: g.height)
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let g = cachedGeometry(width: bounds.width)
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        let tableWidth = g.tableWidth
        caption?.frame = CGRect(x: 0, y: 0, width: bounds.width, height: max(0, g.captionHeight - captionGap))
        cellFrames = cells.map { cell in
            let last = min(g.rowHeight.count - 1, cell.row + cell.rowspan - 1)
            let x = g.columnX[cell.column]
            let width = (cell.column..<(cell.column + cell.colspan)).reduce(0) { $0 + g.columnWidth[$1] }
            let y = g.rowY[cell.row]
            let height = g.rowY[last] + g.rowHeight[last] - y
            var frame = CGRect(x: x, y: y, width: width + 1, height: height + 1)
            if rtl { frame.origin.x = tableWidth - frame.maxX }
            return frame
        }
        for (cell, frame) in zip(cells, cellFrames) {
            cell.view.frame = CGRect(x: frame.minX + 1, y: frame.minY + 1, width: frame.width - 2, height: frame.height - 2)
        }
        setNeedsDisplay()
    }

    override func draw(_ rect: CGRect) {
        for (cell, frame) in zip(cells, cellFrames) where cell.header {
            Palette.sunk.setFill()
            UIBezierPath(rect: frame.insetBy(dx: 0.5, dy: 0.5)).fill()
        }
        Palette.line.setStroke()
        for frame in cellFrames {
            let path = UIBezierPath(rect: frame.insetBy(dx: 0.5, dy: 0.5))
            path.lineWidth = 1
            path.stroke()
        }
    }
}

extension TableGridView: SizeCaching {
    func clearSizeCache() { geometries = [:] }
}
