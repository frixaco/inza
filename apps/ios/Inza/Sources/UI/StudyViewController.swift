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

    private let header = StudyHeader()
    private let scroll = UIScrollView()
    private let cardView = CardView()
    private let cardBar = CardBar()
    private let dock = UIView()
    private let revealButton = InzaButton("Show answer", kind: .solid, size: .xl)
    private let grades = GradeBar()
    private lazy var doneView = StudyDoneView(onBack: { [weak self] in self?.close() }, onUndo: { [weak self] in self?.undo() })
    private let notice = DismissibleNotice()

    private let media = CoreMediaProvider()
    /// Shows a learning card that comes back today when it is due.
    private var learningTimer: Timer?
    private var isTyping = false
    private var observers: [NSObjectProtocol] = []
    /// The card ID and side drawn last, so a re-render does not rebuild the
    /// card (and lose typed text) or autoplay again.
    private var drawn: (card: String, back: Bool)?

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
        super.init(nibName: nil, bundle: nil)
        title = deck?.title ?? "All decks"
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

        var config = CardConfiguration()
        config.math = CoreMathRenderer.shared
        config.media = media
        cardView.configuration = config
        cardView.header = cardBar
        cardView.faceTop = 56
        cardView.onContentSizeChange = { [weak self] in self?.view.setNeedsLayout() }
        cardView.typedInputs.onSubmit = { [weak self] in self?.reveal() }
        scroll.alwaysBounceVertical = true
        scroll.keyboardDismissMode = .interactive
        scroll.contentInsetAdjustmentBehavior = .never
        scroll.addSubview(cardView)

        dock.backgroundColor = Palette.bg
        revealButton.addAction(UIAction { [weak self] _ in self?.reveal() }, for: .primaryActionTriggered)
        grades.onGrade = { [weak self] grade in self?.grade(grade) }
        dock.addSubview(revealButton)
        dock.addSubview(grades)
        doneView.isHidden = true
        notice.isHidden = true
        notice.onDismiss = { [weak self] in self?.hideNotice() }
        [header, notice, scroll, dock, doneView].forEach(view.addSubview)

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
                MainActor.assumeIsolated { self?.refresh() }
            })
        }
        for (name, typing) in [(UITextField.textDidBeginEditingNotification, true), (UITextField.textDidEndEditingNotification, false)] {
            observers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.isTyping = typing }
            })
        }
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

    private func refresh() {
        run("Could not show the next card") { try await $0.refresh() }
    }

    // MARK: Render

    private func render() {
        let current = session.current
        header.set(answered: session.answered, counts: session.counts, current: current?.entry.kind)
        undoItem.isEnabled = session.canUndo
        undoItem.accessibilityLabel = session.undoLabel.map(undoText) ?? "Undo"
        learningTimer?.invalidate()
        learningTimer = nil
        scroll.isHidden = current == nil
        dock.isHidden = current == nil
        var items = [undoItem]
        switch session.state {
        case .loading:
            doneView.isHidden = true
        case let .done(nextLearningAt):
            drawn = nil
            media.stop()
            doneView.set(answered: session.answered, nextLearningAt: nextLearningAt, undoLabel: session.undoLabel)
            doneView.isHidden = false
            if let at = nextLearningAt {
                learningTimer = Timer.scheduledTimer(withTimeInterval: max(1, at.timeIntervalSinceNow), repeats: false) { [weak self] _ in
                    MainActor.assumeIsolated { self?.refresh() }
                }
            }
        case let .card(c):
            doneView.isHidden = true
            draw(c)
            items = [moreItem, undoItem]
            if !c.shown.card.autoplay.isEmpty { items.append(replayItem) }
        }
        navigationItem.rightBarButtonItems = items
        view.setNeedsLayout()
    }

    private func draw(_ c: StudySession.Current) {
        let shown = c.shown
        cardBar.set(deck: shown.deckTitle, note: shown.noteKey, kind: c.entry.kind)
        grades.setPressed(nil)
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

    /// The notice for `n`, as on web: it names the leech or the change.
    static func text(_ n: StudySession.Notice) -> String {
        switch n {
        case .leechSuspended: "That card is a leech: it was suspended. Edit it or unsuspend it in its note."
        case .leechTagged: "That card is a leech: it was tagged leech. Rewriting it often helps."
        case .buried: "That card is buried until tomorrow."
        case .suspended: "That card is suspended. Browse can unsuspend it."
        case let .undone(label): "Undone: \(label)."
        case let .notUndone(reason): reason
        }
    }

    private func show(_ n: StudySession.Notice) {
        notice.show(Self.text(n))
        notice.isHidden = false
        view.setNeedsLayout()
    }

    private func hideNotice() {
        notice.isHidden = true
        view.setNeedsLayout()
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
        let headerHeight = header.sizeThatFits(CGSize(width: width, height: 0)).height
        header.frame = CGRect(x: x, y: safe.top + 8, width: width, height: headerHeight)
        var y = header.frame.maxY + 12
        if !notice.isHidden {
            let height = notice.systemLayoutSizeFitting(CGSize(width: width, height: 0),
                                                        withHorizontalFittingPriority: .required,
                                                        verticalFittingPriority: .fittingSizeLevel).height
            notice.frame = CGRect(x: x, y: y, width: width, height: height)
            y = notice.frame.maxY + 12
        }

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

    }

    // MARK: Actions

    private func reveal() {
        guard let c = session.current, !c.revealed else { return }
        view.endEditing(true)
        run("Could not show the answer") { [cardView] in try await $0.reveal(typed: cardView.typedInputs.values) }
    }

    private func grade(_ grade: Int) {
        guard session.current?.revealed == true else { return }
        hideNotice()
        grades.setPressed(grade)
        media.stop()
        Task {
            do {
                try await session.answer(grade)
            } catch {
                grades.setPressed(nil)
                showError(error, title: "Could not save the answer")
            }
        }
    }

    private func undo() {
        guard session.canUndo else { return }
        hideNotice()
        run("Could not undo") { try await $0.undo() }
    }

    private func replay() {
        guard let c = session.current else { return }
        media.autoplay(c.shown.card.autoplay)
    }

    private func editNote() {
        guard let c = session.current else { return }
        NoteEditorViewController.present(key: c.front.noteKey, from: self) { [weak self] in self?.refresh() }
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
