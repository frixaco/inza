// Surfaces that hold content: panels of `.setting` rows, the scrolling
// column of the form screens, and the `.deck-row` box of a list cell.

import InzaCardView
import UIKit

/// A surface with a 1px line border and 10pt corners (`.deck-row`, form
/// groups), holding rows separated by 1px lines.
class Panel: UIView {
    let stack = UIStackView()

    init(rows: [UIView] = [], inset: UIEdgeInsets = UIEdgeInsets(top: 0, left: 16, bottom: 0, right: 16)) {
        super.init(frame: .zero)
        backgroundColor = Palette.surface
        layer.cornerRadius = Metrics.radiusControl
        layer.cornerCurve = .continuous
        layer.borderWidth = 1
        stack.axis = .vertical
        stack.translatesAutoresizingMaskIntoConstraints = false
        addSubview(stack)
        NSLayoutConstraint.activate([
            stack.topAnchor.constraint(equalTo: topAnchor, constant: inset.top),
            stack.bottomAnchor.constraint(equalTo: bottomAnchor, constant: -inset.bottom),
            stack.leadingAnchor.constraint(equalTo: leadingAnchor, constant: inset.left),
            stack.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -inset.right),
        ])
        rows.forEach(add)
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (p: Panel, _: UITraitCollection) in p.updateBorder() }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    func add(_ row: UIView) {
        if !stack.arrangedSubviews.isEmpty {
            let line = UIView()
            line.backgroundColor = Palette.line
            line.heightAnchor.constraint(equalToConstant: 1).isActive = true
            stack.addArrangedSubview(line)
        }
        stack.addArrangedSubview(row)
    }

    private func updateBorder() {
        layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
    }
}

/// A form row: name and hint on the leading side, a control on the trailing
/// side (`.setting`).
@MainActor
func settingRow(_ name: String, hint: String? = nil, control: UIView? = nil) -> UIView {
    let text = UIStackView(arrangedSubviews: [label(name, .heading)])
    (text.arrangedSubviews[0] as! UILabel).font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16, weight: 500))
    text.axis = .vertical
    text.spacing = 2
    if let hint { text.addArrangedSubview(label(hint, .small)) }
    let row = UIStackView(arrangedSubviews: [text])
    row.axis = .horizontal
    row.alignment = .center
    row.spacing = 16
    row.isLayoutMarginsRelativeArrangement = true
    row.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 12, leading: 0, bottom: 12, trailing: 0)
    if let control {
        control.setContentHuggingPriority(.required, for: .horizontal)
        control.setContentCompressionResistancePriority(.required, for: .horizontal)
        row.addArrangedSubview(control)
    }
    row.heightAnchor.constraint(greaterThanOrEqualToConstant: 56).isActive = true
    return row
}

/// A section heading above a panel.
@MainActor
func sectionHeader(_ text: String) -> UILabel {
    let l = label(text, .legend)
    return l
}

/// A scrolling column of sections, centered at a readable width, on the
/// page ground. The base of the form screens.
class ScrollingFormViewController: UIViewController {
    let scroll = UIScrollView()
    let column = UIStackView()
    var maxWidth: CGFloat = 640

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.bg
        scroll.alwaysBounceVertical = true
        scroll.keyboardDismissMode = .interactive
        scroll.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(scroll)
        column.axis = .vertical
        column.spacing = 8
        column.translatesAutoresizingMaskIntoConstraints = false
        scroll.addSubview(column)
        let g = scroll.contentLayoutGuide
        let wide = column.widthAnchor.constraint(equalTo: scroll.frameLayoutGuide.widthAnchor, constant: -32)
        wide.priority = .required - 1
        NSLayoutConstraint.activate([
            scroll.topAnchor.constraint(equalTo: view.topAnchor),
            // Ends at the keyboard, so the last fields and Save scroll
            // into view above it.
            scroll.bottomAnchor.constraint(equalTo: view.keyboardLayoutGuide.topAnchor),
            scroll.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            column.topAnchor.constraint(equalTo: g.topAnchor, constant: 16),
            column.bottomAnchor.constraint(equalTo: g.bottomAnchor, constant: -32),
            column.centerXAnchor.constraint(equalTo: scroll.frameLayoutGuide.centerXAnchor),
            column.widthAnchor.constraint(lessThanOrEqualToConstant: maxWidth),
            column.widthAnchor.constraint(lessThanOrEqualTo: scroll.frameLayoutGuide.widthAnchor, constant: -32),
            wide,
        ])
    }

    /// Adds a header and a panel with a gap above.
    @discardableResult
    func addSection(_ title: String?, _ rows: [UIView]) -> Panel {
        if column.arrangedSubviews.count > 0, let last = column.arrangedSubviews.last {
            column.setCustomSpacing(24, after: last)
        }
        if let title { column.addArrangedSubview(sectionHeader(title)) }
        let panel = Panel(rows: rows)
        column.addArrangedSubview(panel)
        return panel
    }

    func clear() {
        column.arrangedSubviews.forEach { $0.removeFromSuperview() }
    }
}

/// A list cell drawn as `.deck-row`: a surface box at the readable width,
/// with a 1pt line border and 10pt corners, on the hover color while
/// pressed. Subclasses put their content in `box`.
class BoxCell: UITableViewCell {
    let box = UIView()

    override init(style: UITableViewCell.CellStyle, reuseIdentifier: String?) {
        super.init(style: style, reuseIdentifier: reuseIdentifier)
        backgroundColor = .clear
        selectionStyle = .none
        box.backgroundColor = Palette.surface
        box.layer.cornerRadius = Metrics.radiusControl
        box.layer.cornerCurve = .continuous
        box.layer.borderWidth = 1
        box.clipsToBounds = true
        box.translatesAutoresizingMaskIntoConstraints = false
        contentView.addSubview(box)
        NSLayoutConstraint.activate([
            box.topAnchor.constraint(equalTo: contentView.topAnchor, constant: 4),
            box.bottomAnchor.constraint(equalTo: contentView.bottomAnchor, constant: -4),
            box.leadingAnchor.constraint(equalTo: contentView.readableContentGuide.leadingAnchor),
            box.trailingAnchor.constraint(equalTo: contentView.readableContentGuide.trailingAnchor),
            box.heightAnchor.constraint(greaterThanOrEqualToConstant: 64),
        ])
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (cell: BoxCell, _: UITraitCollection) in cell.updateBorder() }
        updateBorder()
    }

    required init?(coder: NSCoder) { fatalError() }

    private func updateBorder() {
        box.layer.borderColor = Palette.line.resolvedColor(with: traitCollection).cgColor
    }

    override func setHighlighted(_ highlighted: Bool, animated: Bool) {
        super.setHighlighted(highlighted, animated: animated)
        box.backgroundColor = highlighted ? Palette.hover : Palette.surface
    }
}
