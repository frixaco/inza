// One card's front and back, read-only, with the card menu.

import InzaCardView
import UIKit

final class CardPreviewViewController: ScrollingFormViewController {
    private let row: CardRow
    private let media = CoreMediaProvider()

    private let archived: Bool

    init(row: CardRow, archived: Bool) {
        self.row = row
        self.archived = archived
        super.init(nibName: nil, bundle: nil)
        title = row.variant.isEmpty ? "Card" : "Card \(row.variant)"
        navigationItem.largeTitleDisplayMode = .never
        maxWidth = 680
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        // After a change the list is current again and this card is not.
        let menu = UIMenu(children: CardActions.menu(row, archived: archived, from: self) { [weak self] in
            self?.navigationController?.popViewController(animated: true)
        })
        navigationItem.rightBarButtonItem = UIBarButtonItem(title: "Card actions", image: UIImage(systemName: "ellipsis"), menu: menu)
        media.presenter = self
        Task {
            do {
                let front = try await AppCore.shared.show(card: row.cardId, back: false)
                let back = try await AppCore.shared.show(card: row.cardId, back: true)
                media.media = back.media
                for (title, shown) in [("Front", front), ("Back", back)] {
                    column.addArrangedSubview(sectionHeader(title))
                    var config = CardConfiguration()
                    config.math = CoreMathRenderer.shared
                    config.media = media
                    let card = CardView(card: shown.card, configuration: config)
                    column.addArrangedSubview(card)
                    column.setCustomSpacing(24, after: card)
                }
                let info = label("\(row.noteKey) · \(row.reps) reviews · \(row.lapses) lapses", .meta)
                column.addArrangedSubview(info)
            } catch {
                showError(error, title: "Could not show the card")
            }
        }
    }
}
