// Study: the session count and queue counts, the card in the middle, and a
// dock with Show answer or the four grades. The view draws
// `StudySession.state`; every action goes through the session.
//
// Hardware keyboard: Space or Return shows the answer, then grades Good;
// 1–4 grade; Z or ⌘Z undoes; R replays audio; E edits the note.

import InzaCardView
import UIKit

final class StudyViewController: UIViewController {
    private let session: StudySession
    private let deckTitle: String

    // Header: "12 / 40", the counts, and the session meter.
    private let sessionCount = UILabel()
    private let counts = CountsView(large: true)
    private let meter = Meter()

    private let scroll = UIScrollView()
    private let cardView = CardView()
    private let cardBar = CardBar()

    private let dock = UIView()
    private let revealButton = InzaButton("Show answer", kind: .solid, size: .xl)
    private let grades = GradeBar()

    private let doneView = UIStackView()
    private let notice = NoticeView()
    private let media = CoreMediaProvider()
    private var learningTimer: Timer?
    private var isTyping = false
    private var observers: [NSObjectProtocol] = []

    private lazy var undoItem = barItem("arrow.uturn.backward", "Undo") { [weak self] in self?.undo() }
    private lazy var replayItem = barItem("speaker.wave.2", "Replay audio") { [weak self] in self?.replay() }
    private lazy var moreItem: UIBarButtonItem = {
        let item = UIBarButtonItem(image: UIImage(systemName: "ellipsis"), menu: UIMenu(children: [
            UIAction(title: "Edit note", image: UIImage(systemName: "pencil")) { [weak self] _ in self?.editNote() },
            UIAction(title: "Bury until tomorrow", image: UIImage(systemName: "moon.zzz")) { [weak self] _ in
                self?.run("Could not bury the card") { try await $0.buryCurrent() }
            },
            UIAction(title: "Suspend card", image: UIImage(systemName: "pause.circle")) { [weak self] _ in
                self?.run("Could not suspend the card") { try await $0.suspendCurrent() }
            },
        ]))
        item.accessibilityLabel = "Card actions"
        return item
    }()

    /// `deck` nil studies every deck.
    init(deck: DeckInfo?, core: AppCore = .shared) {
        session = StudySession(core: core, decks: deck.map { [$0.id] } ?? [])
        deckTitle = deck?.title ?? "All decks"
        super.init(nibName: nil, bundle: nil)
        title = deckTitle
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    isolated deinit {
        learningTimer?.invalidate()
        observers.forEach(NotificationCenter.default.removeObserver)
    }

    private func barItem(_ symbol: String, _ label: String, _ action: @escaping () -> Void) -> UIBarButtonItem {
        let item = UIBarButtonItem(image: UIImage(systemName: symbol), primaryAction: UIAction { _ in action() })
        item.accessibilityLabel = label
        return item
    }

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.bg
        media.presenter = self

        sessionCount.adjustsFontForContentSizeCategory = true
        sessionCount.isAccessibilityElement = true
        [sessionCount, counts, meter].forEach(view.addSubview)

        var config = CardConfiguration()
        config.math = CoreMathRenderer.shared
        config.media = media
        cardView.configuration = config
        cardView.header = cardBar
        cardView.onContentSizeChange = { [weak self] in self?.view.setNeedsLayout() }
        cardView.typedInputs.onSubmit = { [weak self] in self?.reveal() }
        scroll.alwaysBounceVertical = true
        scroll.keyboardDismissMode = .interactive
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.addSubview(cardView)
        view.addSubview(scroll)

        dock.backgroundColor = Palette.bg
        revealButton.addAction(UIAction { [weak self] _ in self?.reveal() }, for: .primaryActionTriggered)
        grades.onGrade = { [weak self] grade in self?.grade(grade) }
        dock.addSubview(revealButton)
        dock.addSubview(grades)
        view.addSubview(dock)

        doneView.axis = .vertical
        doneView.alignment = .center
        doneView.spacing = 12
        doneView.isHidden = true
        view.addSubview(doneView)
        view.addSubview(notice)

        registerForTraitChanges([UITraitHorizontalSizeClass.self]) { (vc: StudyViewController, _: UITraitCollection) in
            vc.view.setNeedsLayout()
        }
        session.onChange = { [weak self] in self?.render() }
        session.onNotice = { [weak self] in self?.show($0) }
        let center = NotificationCenter.default
        // After a sync, and when a new study day starts (cards due
        // tomorrow are due now; a finished session has more).
        for name in [SyncController.didFinish, DayWatch.didChange] {
            observers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.run("Could not show the next card") { try await $0.refresh() } }
            })
        }
        observers.append(center.addObserver(forName: UITextField.textDidBeginEditingNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.isTyping = true }
        })
        observers.append(center.addObserver(forName: UITextField.textDidEndEditingNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.isTyping = false }
        })
        render()
        run("Could not show the next card") { try await $0.start() }
    }

    override func viewDidAppear(_ animated: Bool) {
        super.viewDidAppear(animated)
        becomeFirstResponder()
    }

    override func viewWillDisappear(_ animated: Bool) {
        super.viewWillDisappear(animated)
        media.stop()
    }

    /// Runs a session action; an error shows an alert titled `failure`.
    private func run(_ failure: String, _ action: @escaping (StudySession) async throws -> Void) {
        Task {
            do { try await action(session) } catch { showError(error, title: failure) }
        }
    }

    // MARK: Render

    /// The card ID and side drawn last, so a re-render does not rebuild the
    /// card (and lose typed text) or autoplay again.
    private var drawn: (card: String, back: Bool)?

    private func render() {
        let answered = session.answered
        let c = session.counts
        let total = answered + c.total
        let big = UIFontMetrics(forTextStyle: .title1).scaledFont(for: CardFonts.ui(28, weight: 600).monospacedDigits, maximumPointSize: 40)
        let small = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16).monospacedDigits, maximumPointSize: 24)
        let text = NSMutableAttributedString(string: answered.formatted(), attributes: [.font: big, .foregroundColor: Palette.ink])
        text.append(NSAttributedString(string: " / \(total.formatted())", attributes: [.font: small, .foregroundColor: Palette.ink3]))
        sessionCount.attributedText = text
        sessionCount.accessibilityLabel = "\(answered) of \(total) answered"
        meter.fraction = total == 0 ? 0 : CGFloat(answered) / CGFloat(total)
        undoItem.isEnabled = session.canUndo
        learningTimer?.invalidate()
        learningTimer = nil

        switch session.state {
        case .loading:
            counts.set(c)
            setCardVisible(false, done: false)
            navigationItem.rightBarButtonItems = [undoItem]
        case let .done(nextLearningAt):
            counts.set(c)
            drawn = nil
            media.stop()
            buildDone(nextLearningAt: nextLearningAt)
            setCardVisible(false, done: true)
            navigationItem.rightBarButtonItems = [undoItem]
            if let at = nextLearningAt {
                // A learning card comes back today: show it when it is due.
                learningTimer = Timer.scheduledTimer(withTimeInterval: max(1, at.timeIntervalSinceNow), repeats: false) { [weak self] _ in
                    MainActor.assumeIsolated { self?.run("Could not show the next card") { try await $0.refresh() } }
                }
            }
        case let .card(current):
            counts.set(c, current: Self.queueIndex(current.entry.kind))
            draw(current)
            setCardVisible(true, done: false)
            var items = [moreItem, undoItem]
            if !current.shown.card.autoplay.isEmpty { items.append(replayItem) }
            navigationItem.rightBarButtonItems = items
        }
        view.setNeedsLayout()
    }

    private func draw(_ c: StudySession.Current) {
        let shown = c.shown
        cardBar.set(deck: shown.deckTitle, kind: c.entry.kind)
        grades.setEnabled(true)
        if let answers = c.answers {
            grades.setIntervals((1...4).map { answers.outcome($0).schedule.nextLabel() })
        }
        revealButton.isHidden = c.revealed
        grades.isHidden = !c.revealed
        guard drawn?.card != c.entry.cardId || drawn?.back != c.revealed else { return }
        let newCard = drawn?.card != c.entry.cardId
        drawn = (c.entry.cardId, c.revealed)
        media.stop()
        media.media = shown.media
        if newCard { cardView.typedInputs.reset() }
        cardView.configuration.typedComparisons = c.comparisons
        cardView.show(shown.card)
        if newCard { scroll.setContentOffset(.zero, animated: false) }
        if shown.autoplay { media.autoplay(shown.card.autoplay) }
        UIAccessibility.post(notification: .screenChanged, argument: cardView)
    }

    private func setCardVisible(_ visible: Bool, done: Bool) {
        scroll.isHidden = !visible
        dock.isHidden = !visible
        doneView.isHidden = !done
    }

    private static func queueIndex(_ kind: QueueKind) -> Int {
        switch kind {
        case .new: 0
        case .learning, .interdayLearning: 1
        case .review: 2
        }
    }

    private func buildDone(nextLearningAt: Date?) {
        doneView.arrangedSubviews.forEach { $0.removeFromSuperview() }
        let heading = label("Done for now", .title)
        heading.textAlignment = .center
        var lines: [String] = []
        let n = session.answered
        if n > 0 { lines.append("You answered \(n) card\(n == 1 ? "" : "s") in this session.") }
        if let at = nextLearningAt {
            lines.append("A learning card comes back at \(at.formatted(date: .omitted, time: .shortened)).")
        } else {
            lines.append("Nothing else is due today.")
        }
        let body = label(lines.joined(separator: " "), .body)
        body.textAlignment = .center
        doneView.addArrangedSubview(heading)
        doneView.addArrangedSubview(body)
        doneView.setCustomSpacing(24, after: body)
        let back = InzaButton("Back to decks", kind: .solid, size: .lg) { [weak self] in self?.close() }
        back.widthAnchor.constraint(greaterThanOrEqualToConstant: 220).isActive = true
        doneView.addArrangedSubview(back)
        if session.canUndo {
            doneView.addArrangedSubview(InzaButton("Undo last answer", kind: .ghost) { [weak self] in self?.undo() })
        }
    }

    private func show(_ n: StudySession.Notice) {
        let text = switch n {
        case .leechSuspended: "This card is a leech and is now suspended."
        case .leechTagged: "This card is a leech. It has the leech tag."
        case .buried: "Card buried until tomorrow."
        case .suspended: "Card suspended. Browse can unsuspend it."
        case let .undone(label): "Undone: \(label.lowercased())."
        }
        notice.show(text)
    }

    // MARK: Layout

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        let safe = view.safeAreaInsets
        let bounds = view.bounds
        let side: CGFloat = traitCollection.horizontalSizeClass == .regular ? 32 : 16
        let width = min(bounds.width - safe.left - safe.right - side * 2, 680)
        let x = (bounds.width - width) / 2

        // Header (`.study__bar`): count and counts on one line, the meter below.
        var y = safe.top + 8
        let countSize = sessionCount.sizeThatFits(CGSize(width: width, height: 100))
        let countsSize = counts.sizeThatFits(.zero)
        let line = max(ceil(countSize.height), countsSize.height)
        sessionCount.frame = CGRect(x: x, y: y + line - ceil(countSize.height), width: min(width - countsSize.width - 8, ceil(countSize.width)), height: ceil(countSize.height))
        counts.frame = CGRect(x: x + width - countsSize.width, y: y + line - countsSize.height, width: countsSize.width, height: countsSize.height)
        y += line + 8
        meter.frame = CGRect(x: x, y: y, width: width, height: meter.height)
        y = meter.frame.maxY + 12

        // Dock: the answer bar or the grades, above the home indicator.
        let barWidth = min(width, 560)
        let barX = (bounds.width - barWidth) / 2
        let gradeHeight = grades.systemLayoutSizeFitting(CGSize(width: barWidth, height: 0),
                                                         withHorizontalFittingPriority: .required,
                                                         verticalFittingPriority: .fittingSizeLevel).height
        let content = grades.isHidden ? Metrics.heightAnswerBar : max(Metrics.heightGrade, gradeHeight)
        let dockHeight = 8 + content + max(safe.bottom, 16)
        dock.frame = CGRect(x: 0, y: bounds.height - dockHeight, width: bounds.width, height: dockHeight)
        revealButton.frame = CGRect(x: barX, y: 8, width: barWidth, height: Metrics.heightAnswerBar)
        grades.frame = CGRect(x: barX, y: 8, width: barWidth, height: content)

        // The card fills the room between the header and the dock, at least
        // 360pt (`.card`), and scrolls when its content is taller.
        scroll.frame = CGRect(x: 0, y: y, width: bounds.width, height: dock.frame.minY - y)
        let minimum = max(360, floor(scroll.bounds.height - 16))
        if cardView.minimumHeight != minimum { cardView.minimumHeight = minimum }
        let cardHeight = cardView.sizeThatFits(CGSize(width: width, height: 0)).height
        cardView.frame = CGRect(x: x, y: 0, width: width, height: cardHeight)
        scroll.contentSize = CGSize(width: bounds.width, height: cardHeight + 16)

        let doneWidth = min(width, 480)
        let doneSize = doneView.systemLayoutSizeFitting(CGSize(width: doneWidth, height: 0),
                                                        withHorizontalFittingPriority: .required,
                                                        verticalFittingPriority: .fittingSizeLevel)
        doneView.frame = CGRect(x: (bounds.width - doneWidth) / 2, y: max(y, (bounds.height - doneSize.height) / 2 - 24),
                                width: doneWidth, height: doneSize.height)

        let noticeSize = notice.sizeThatFits(CGSize(width: width, height: 200))
        let noticeBottom = dock.isHidden ? bounds.height - max(safe.bottom, 16) : dock.frame.minY
        notice.frame = CGRect(x: (bounds.width - noticeSize.width) / 2, y: noticeBottom - noticeSize.height - 12,
                              width: noticeSize.width, height: noticeSize.height)
    }

    // MARK: Actions

    private func reveal() {
        guard let c = session.current, !c.revealed else { return }
        view.endEditing(true)
        run("Could not show the answer") { [cardView] in try await $0.reveal(typed: cardView.typedInputs.values) }
    }

    private func grade(_ grade: Int) {
        guard session.current?.revealed == true else { return }
        grades.setEnabled(false)
        media.stop()
        run("Could not save the answer") { try await $0.answer(grade) }
    }

    private func undo() {
        guard session.canUndo else { return }
        run("Could not undo") { try await $0.undo() }
    }

    private func replay() {
        guard let c = session.current else { return }
        media.autoplay(c.shown.card.autoplay)
    }

    private func editNote() {
        guard let c = session.current else { return }
        NoteEditorViewController.present(key: c.front.noteKey, from: self) { [weak self] in
            self?.run("Could not show the next card") { try await $0.refresh() }
        }
    }

    private func close() {
        if let nav = navigationController, nav.viewControllers.first !== self {
            nav.popViewController(animated: true)
        } else {
            (splitViewController as? RootViewController)?.closeDetail()
        }
    }

    // MARK: Keyboard

    override var canBecomeFirstResponder: Bool { true }

    override var keyCommands: [UIKeyCommand]? {
        // While the learner types an answer, plain keys are text.
        guard !isTyping, presentedViewController == nil else { return [] }
        let revealed = session.current?.revealed == true
        var commands = [
            command(revealed ? "Good" : "Show answer", " ", #selector(keySpace)),
            command(revealed ? "Good" : "Show answer", "\r", #selector(keySpace), discoverable: false),
            command("Undo", "z", #selector(keyUndo)),
            command("Undo", "z", #selector(keyUndo), modifiers: .command, discoverable: false),
            command("Replay audio", "r", #selector(keyReplay)),
            command("Edit note", "e", #selector(keyEdit)),
        ]
        if revealed {
            for (i, name) in GradeButton.names.enumerated() {
                commands.append(command(name, "\(i + 1)", #selector(keyGrade(_:))))
            }
        }
        return commands
    }

    private func command(_ title: String, _ input: String, _ action: Selector,
                         modifiers: UIKeyModifierFlags = [], discoverable: Bool = true) -> UIKeyCommand {
        let c = UIKeyCommand(title: title, action: action, input: input, modifierFlags: modifiers)
        c.wantsPriorityOverSystemBehavior = true
        if !discoverable { c.attributes = .hidden }
        return c
    }

    @objc private func keySpace() { session.current?.revealed == true ? grade(3) : reveal() }
    @objc private func keyUndo() { undo() }
    @objc private func keyReplay() { replay() }
    @objc private func keyEdit() { editNote() }
    @objc private func keyGrade(_ command: UIKeyCommand) {
        if let n = Int(command.input ?? "") { grade(n) }
    }
}

/// `.card__bar`: the deck title on the leading side, the queue badge on the
/// trailing side.
private final class CardBar: UIView {
    private let deck = label(nil, .legend)
    private let badge = Badge("")

    override init(frame: CGRect) {
        super.init(frame: frame)
        deck.numberOfLines = 1
        addSubview(deck)
        addSubview(badge)
    }

    required init?(coder: NSCoder) { fatalError() }

    func set(deck title: String, kind: QueueKind) {
        deck.text = title
        switch kind {
        case .new: badge.set("new", tone: .new)
        case .learning, .interdayLearning: badge.set("learning", tone: .learn)
        case .review: badge.set("review", tone: .review)
        }
        setNeedsLayout()
    }

    override func sizeThatFits(_ size: CGSize) -> CGSize {
        CGSize(width: size.width, height: max(badge.intrinsicContentSize.height, ceil(deck.font.lineHeight)))
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        let b = badge.intrinsicContentSize
        let rtl = effectiveUserInterfaceLayoutDirection == .rightToLeft
        badge.frame = CGRect(x: rtl ? 0 : bounds.width - b.width, y: (bounds.height - b.height) / 2, width: b.width, height: b.height)
        let w = max(0, bounds.width - b.width - 12)
        deck.frame = CGRect(x: rtl ? bounds.width - w : 0, y: 0, width: w, height: bounds.height)
    }
}
