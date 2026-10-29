// The deck list at the largest accessibility text size: no label is cut
// (the title wrapped to "Twenty thous…" and the New/Lrn/Due legend broke
// into one letter per line before pass 3; when the progress filled in, the
// rows kept their old height and the counts were squeezed to 0 pt).

import UIKit
import XCTest
@testable import Inza

@MainActor
final class DynamicTypeTests: XCTestCase {
    /// Labels whose text needs more room than they got. Labels that
    /// shrink their font to fit are skipped.
    private func cut(in view: UIView) -> [String] {
        var out: [String] = []
        func visit(_ v: UIView) {
            if let l = v as? UILabel, !l.isHidden, l.window != nil, let text = l.text, !text.isEmpty, l.bounds.width > 0 {
                if l.adjustsFontSizeToFitWidth {
                    // One letter per line: taller than one line.
                    if l.bounds.height > l.font.lineHeight * 1.6 { out.append("\(text) wraps") }
                } else {
                    // The whole text, whatever the line limit.
                    // Without the label's truncating paragraph style, which
                    // makes boundingRect measure one line.
                    let full = NSMutableAttributedString(attributedString: l.attributedText ?? NSAttributedString(string: text, attributes: [.font: l.font!]))
                    full.removeAttribute(.paragraphStyle, range: NSRange(location: 0, length: full.length))
                    let need = ceil(full.boundingRect(with: CGSize(width: l.bounds.width, height: .greatestFiniteMagnitude),
                                                      options: [.usesLineFragmentOrigin, .usesFontLeading], context: nil).height)
                    if need > l.bounds.height + 1 { out.append("\(text) is cut (\(Int(need)) > \(Int(l.bounds.height)))") }
                    let word = text.split(separator: " ").map { String($0) }.max { $0.count < $1.count } ?? ""
                    let wordWidth = (word as NSString).size(withAttributes: [.font: l.font!]).width
                    if l.numberOfLines != 1, wordWidth > l.bounds.width * 3 { out.append("\(text) breaks inside words") }
                }
            }
            v.subviews.forEach(visit)
        }
        visit(view)
        return out
    }

    func testDeckListAtTheLargestTextSize() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        try await importDeck(at: try writeDeck(in: dir, id: "dt/long", title: "Twenty thousand words with a long title that wraps", count: 1200), into: core)
        try await importSample(into: core)

        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 390, height: 844)
        let list = DeckListViewController()
        list.core = core
        let nav = UINavigationController(rootViewController: list)
        nav.traitOverrides.preferredContentSizeCategory = .accessibilityExtraExtraExtraLarge
        window.rootViewController = nav
        window.isHidden = false
        defer { window.isHidden = true }
        await eventually("the rows and their progress load", timeout: 30) { !list.loading && list.tableView.numberOfRows(inSection: 0) == 2 && list.rows.allSatisfy { $0.cards != nil } }
        list.tableView.layoutIfNeeded()
        await settle()
        list.tableView.layoutIfNeeded()
        XCTAssertEqual(cut(in: list.tableView), [])
    }
}
