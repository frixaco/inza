// Study: the card in the middle, Show answer below it, then the four grade
// buttons with their next intervals. Undo in the bar. Space, 1–4 and ⌘Z
// on a hardware keyboard.

import InzaCardView
import UIKit

final class StudyViewController: UIViewController {
    private let deck: DeckInfo
    private var decks: [String] { [deck.id] }

    private let scroll = UIScrollView()
    private let cardView = CardView()
    private let counts = CountsView(large: true)
    private let sessionLabel = label(nil, .legend)
    private let bottomBar = UIView()
    private let revealButton = InzaButton("Show answer", kind: .solid, size: .xl)
    private let grades = GradeBar()
    private let doneView = UIStackView()
    private let media = CoreMediaProvider()
    private lazy var undoItem = UIBarButtonItem(
        image: UIImage(systemName: "arrow.uturn.backward"), primaryAction: UIAction { [weak self] _ in self?.undo() })
    private lazy var replayItem = UIBarButtonItem(
        image: UIImage(systemName: "speaker.wave.2"), primaryAction: UIAction { [weak self] _ in self?.replay() })

    private var current: ShownCard?
    private var answers: AllAnswers?
    private var revealed = false
    private var busy = false
    private var shownAt = Date()
    private var doneCount = 0
    private var currentKind: QueueKind?

    init(deck: DeckInfo) {
        self.deck = deck
        super.init(nibName: nil, bundle: nil)
        title = deck.title
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.bg
        media.presenter = self
        undoItem.accessibilityLabel = "Undo"
        replayItem.accessibilityLabel = "Replay audio"
        navigationItem.rightBarButtonItems = [undoItem]
        undoItem.isEnabled = false

        var config = CardConfiguration()
        config.math = CoreMathRenderer.shared
        config.media = media
        cardView.configuration = config
        cardView.onContentSizeChange = { [weak self] in self?.view.setNeedsLayout() }

        scroll.alwaysBounceVertical = true
        scroll.keyboardDismissMode = .interactive
        view.addSubview(scroll)
        scroll.addSubview(cardView)
        scroll.addSubview(counts)
        scroll.addSubview(sessionLabel)

        bottomBar.backgroundColor = Palette.bg
        view.addSubview(bottomBar)
        revealButton.addAction(UIAction { [weak self] _ in self?.reveal() }, for: .primaryActionTriggered)
        revealButton.accessibilityHint = "Shows the answer"
        grades.onGrade = { [weak self] grade in self?.grade(grade) }
        bottomBar.addSubview(revealButton)
        bottomBar.addSubview(grades)

        doneView.axis = .vertical
        doneView.alignment = .center
        doneView.spacing = 12
        doneView.isHidden = true
        view.addSubview(doneView)

        setState(revealed: false)
        cardView.isHidden = true
        Task { await loadNext() }
    }

    // MARK: Layout

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let safe = view.safeAreaInsets
        let width = view.bounds.width
        let side: CGFloat = width >= 700 ? 32 : 16
        let barContent: CGFloat = revealed ? grades.systemLayoutSizeFitting(
            CGSize(width: 320, height: 0), withHorizontalFittingPriority: .fittingSizeLevel, verticalFittingPriority: .fittingSizeLevel).height : 60
        let barHeight = barContent + 16 + max(safe.bottom, 16)
        bottomBar.frame = CGRect(x: 0, y: view.bounds.height - barHeight, width: width, height: barHeight)
        let barWidth = min(width - side * 2 - safe.left - safe.right, 560)
        let barX = (width - barWidth) / 2
        revealButton.frame = CGRect(x: barX, y: 8, width: barWidth, height: 60)
        grades.frame = CGRect(x: barX, y: 8, width: barWidth, height: barContent)

        scroll.frame = CGRect(x: 0, y: 0, width: width, height: bottomBar.frame.minY)
        let cardWidth = min(width - side * 2 - safe.left - safe.right, 680)
        let x = (width - cardWidth) / 2
        var y: CGFloat = safe.top + 8
        let countsSize = counts.systemLayoutSizeFitting(UIView.layoutFittingCompressedSize)
        counts.frame = CGRect(x: x, y: y, width: countsSize.width, height: max(36, countsSize.height))
        let sessionSize = sessionLabel.sizeThatFits(CGSize(width: cardWidth, height: 40))
        sessionLabel.frame = CGRect(x: x + cardWidth - sessionSize.width, y: y + (counts.frame.height - sessionSize.height) / 2,
                                    width: sessionSize.width, height: sessionSize.height)
        y = counts.frame.maxY + 12
        let visible = scroll.frame.height - y - 16
        // Only on a change: the setter reports a content size change, which
        // lays this view out again.
        let minimum = max(360, floor(visible))
        if cardView.minimumHeight != minimum { cardView.minimumHeight = minimum }
        let cardHeight = cardView.sizeThatFits(CGSize(width: cardWidth, height: 0)).height
        cardView.frame = CGRect(x: x, y: y, width: cardWidth, height: cardHeight)
        scroll.contentSize = CGSize(width: width, height: cardView.frame.maxY + 16)
        scroll.contentInset = .zero
        scroll.contentInsetAdjustmentBehavior = .never

        let doneSize = doneView.systemLayoutSizeFitting(CGSize(width: min(width - 32, 480), height: 0),
                                                        withHorizontalFittingPriority: .required, verticalFittingPriority: .fittingSizeLevel)
        doneView.frame = CGRect(x: (width - min(width - 32, 480)) / 2, y: (view.bounds.height - doneSize.height) / 2,
                                width: min(width - 32, 480), height: doneSize.height)
    }

    private func setState(revealed: Bool) {
        self.revealed = revealed
        revealButton.isHidden = revealed
        grades.isHidden = !revealed
        view.setNeedsLayout()
    }

    // MARK: Flow

    private func loadNext(entry: QueueEntry? = nil, counts newCounts: DueCounts? = nil) async {
        do {
            var next = entry
            var c = newCounts
            if next == nil || c == nil {
                let q = try await AppCore.shared.queue(decks: decks)
                c = q.counts
                if next == nil {
                    let id = try await AppCore.shared.run { [decks] store in
                        try store.nextCard(filterJson: AppCore.json(["decks": decks]))
                    }
                    next = (q.learning + q.main).first { $0.cardId == id }
                        ?? id.map { QueueEntry(cardId: $0, noteId: "", deckId: "", kind: .review, dueMs: nil) }
                }
            }
            await refreshUndo()
            guard let next else { return showDone(counts: c ?? .zero) }
            currentKind = next.kind
            self.counts.set(c ?? .zero, current: Self.queueIndex(next.kind))
            try await show(cardId: next.cardId)
        } catch {
            showError(error, title: "Could not load the next card")
        }
    }

    private static func queueIndex(_ kind: QueueKind) -> Int {
        switch kind {
        case .new: 0
        case .learning, .interdayLearning: 1
        case .review: 2
        }
    }

    private func show(cardId: String) async throws {
        let shown = try await AppCore.shared.show(card: cardId, back: false)
        current = shown
        answers = nil
        media.stop()
        media.media = shown.media
        doneView.isHidden = true
        cardView.isHidden = false
        bottomBar.isHidden = false
        cardView.configuration.typedComparisons = [:]
        cardView.typedInputs.reset()
        cardView.show(shown.card)
        setState(revealed: false)
        scroll.setContentOffset(.zero, animated: false)
        updateSession()
        navigationItem.rightBarButtonItems = shown.card.autoplay.isEmpty ? [undoItem] : [undoItem, replayItem]
        shownAt = Date()
        if shown.autoplay { media.autoplay(shown.card.autoplay) }
        UIAccessibility.post(notification: .screenChanged, argument: cardView)
        answers = try? await AppCore.shared.previewAnswers(card: cardId)
        let labels = (1...4).map { intervalLabel(answers?.outcome($0).schedule.wait()) }
        grades.setIntervals(labels)
    }

    private func updateSession() {
        sessionLabel.text = doneCount == 0 ? "" : "\(doneCount) done"
        view.setNeedsLayout()
    }

    private func reveal() {
        guard let current, !revealed, !busy else { return }
        busy = true
        view.endEditing(true)
        Task {
            defer { busy = false }
            do {
                let back = try await AppCore.shared.show(card: current.cardId, back: true)
                self.current = back
                media.media = back.media
                var comparisons: [UInt32: TypedComparison] = [:]
                for slot in back.card.typed {
                    guard let expected = slot.expected else { continue }
                    let typed = cardView.typedInputs.values[slot.slot] ?? ""
                    comparisons[slot.slot] = CoreTyped.compare(typed: typed, expected: expected)
                }
                cardView.configuration.typedComparisons = comparisons
                cardView.show(back.card)
                setState(revealed: true)
                if back.autoplay { media.autoplay(back.card.autoplay) }
                UIAccessibility.post(notification: .screenChanged, argument: cardView)
            } catch {
                showError(error)
            }
        }
    }

    private func grade(_ grade: Int) {
        guard let current, revealed, !busy else { return }
        busy = true
        grades.setEnabled(false)
        let duration = Int(Date().timeIntervalSince(shownAt) * 1000)
        Task {
            defer {
                busy = false
                grades.setEnabled(true)
            }
            do {
                let result = try await AppCore.shared.answer(card: current.cardId, grade: grade, durationMs: duration, decks: decks)
                doneCount += 1
                NotificationCenter.default.post(name: AppCore.didChange, object: nil)
                await loadNext(entry: result.next, counts: result.counts)
            } catch {
                showError(error, title: "Could not save the answer")
            }
        }
    }

    private func undo() {
        guard !busy else { return }
        busy = true
        Task {
            defer { busy = false }
            do {
                _ = try await AppCore.shared.undo()
                doneCount = max(0, doneCount - 1)
                NotificationCenter.default.post(name: AppCore.didChange, object: nil)
                await loadNext()
            } catch {
                showError(error, title: "Nothing to undo")
            }
        }
    }

    private func refreshUndo() async {
        let label = await AppCore.shared.undoLabel()
        undoItem.isEnabled = label != nil
        undoItem.accessibilityValue = label
    }

    private func replay() {
        guard let current else { return }
        media.autoplay(current.card.autoplay)
    }

    private func showDone(counts c: DueCounts) {
        current = nil
        media.stop()
        cardView.isHidden = true
        bottomBar.isHidden = true
        counts.set(c)
        sessionLabel.text = ""
        doneView.arrangedSubviews.forEach { $0.removeFromSuperview() }
        let heading = label("All done for now", .title)
        heading.textAlignment = .center
        let body = label(doneCount > 0
            ? "You answered \(doneCount) card\(doneCount == 1 ? "" : "s") in this session. Nothing else is due in \(deck.title)."
            : "Nothing is due in \(deck.title).", .body)
        body.textAlignment = .center
        doneView.addArrangedSubview(heading)
        doneView.addArrangedSubview(body)
        let back = InzaButton("Back to decks", kind: .normal) { [weak self] in self?.closeStudy() }
        doneView.setCustomSpacing(24, after: body)
        doneView.addArrangedSubview(back)
        doneView.isHidden = false
        view.setNeedsLayout()
    }

    private func closeStudy() {
        if let nav = navigationController, nav.viewControllers.first != self {
            nav.popViewController(animated: true)
        } else {
            splitViewController?.show(.primary)
        }
    }

    // MARK: Keyboard

    override var canBecomeFirstResponder: Bool { true }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        becomeFirstResponder()
    }

    override var keyCommands: [UIKeyCommand]? {
        var commands = [
            UIKeyCommand(title: "Show answer", action: #selector(keyReveal), input: " "),
            UIKeyCommand(title: "Undo", action: #selector(keyUndo), input: "z", modifierFlags: .command),
        ]
        for (i, name) in GradeButton.names.enumerated() {
            commands.append(UIKeyCommand(title: name, action: #selector(keyGrade(_:)), input: "\(i + 1)"))
        }
        return commands
    }

    @objc private func keyReveal() { revealed ? grade(3) : reveal() }
    @objc private func keyUndo() { undo() }
    @objc private func keyGrade(_ command: UIKeyCommand) {
        if let n = Int(command.input ?? "") { grade(n) }
    }
}
