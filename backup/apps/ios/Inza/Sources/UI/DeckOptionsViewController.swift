// A deck's options: its title, the study options of its preset (limits,
// steps, retention, leeches, order, sibling burying, autoplay), the FSRS
// optimizer, and export. A preset can be shared by several decks; the
// screen says so and can give this deck options of its own.

import InzaCardView
import UIKit

final class DeckOptionsViewController: ScrollingFormViewController {
    private var deck: DeckInfo
    private var preset: Preset?
    private var saved: Preset?
    private var sharedWith: [DeckInfo] = []
    private let titleField: TextField
    private let saveButton = InzaButton("Save options", kind: .solid, size: .lg)
    private let unsaved = Badge("Unsaved", tone: .warn)
    private let status = StatusLabel()
    private let optimizeStatus = StatusLabel()
    private var learnSteps = TextField(text: nil)
    private var relearnSteps = TextField(text: nil)
    private var includePersonal = false

    /// One width for number and step fields, so their values line up.
    private static let controlWidth: CGFloat = 140

    init(deck: DeckInfo) {
        self.deck = deck
        titleField = TextField(text: deck.title, placeholder: "Title")
        super.init(nibName: nil, bundle: nil)
        title = "Options"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        saveButton.addAction(UIAction { [weak self] _ in self?.save() }, for: .primaryActionTriggered)
        titleField.accessibilityLabel = "Deck title"
        titleField.addAction(UIAction { [weak self] _ in self?.edited() }, for: .editingChanged)
        navigationItem.backAction = UIAction { [weak self] _ in self?.leave() }
        load()
    }

    private func load() {
        Task {
            do {
                let preset = try await AppCore.shared.preset(deck: deck.id)
                let decks = try await AppCore.shared.decks()
                sharedWith = decks.filter { $0.id != deck.id && $0.status == "live" && $0.preset == deck.preset }
                self.preset = preset
                saved = preset
                render()
            } catch {
                showError(error, title: "Could not load the options")
            }
        }
    }

    // MARK: Render

    private func render() {
        guard let p = preset else { return }
        clear()

        column.addArrangedSubview(sectionHeader("Title"))
        column.addArrangedSubview(titleField)
        let idLine = label(deck.packageId.map { "Imported from \($0)" } ?? deck.id, .meta)
        column.addArrangedSubview(idLine)

        // Preset.
        var head = "Study options · preset “\(p.name)”"
        if !sharedWith.isEmpty { head += ", shared with \(sharedWith.map(\.title).joined(separator: ", "))" }
        var rows: [UIView] = []
        if !sharedWith.isEmpty {
            let separate = InzaButton("Separate", kind: .normal, size: .sm) { [weak self] in self?.separate() }
            rows.append(settingRow("Shared options", hint: "Changes apply to every deck that uses this preset.", control: separate))
        }
        rows += [
            number("New cards per day", "new_per_day", unit: "/ day", range: 0...9999),
            number("Maximum reviews per day", "reviews_per_day", unit: "/ day", range: 0...9999),
            steps("Learning steps", "learning_steps_mins", field: learnSteps),
            steps("Relearning steps", "relearning_steps_mins", field: relearnSteps),
            retention(),
            number("Maximum interval", "maximum_interval_days", unit: "days", range: 1...36500),
            number("Leech threshold", "leech_threshold", hint: "Lapses. 0 turns leech detection off", unit: "lapses", range: 0...99),
            select("Leech action", "leech_action", [("tag", "Tag only"), ("suspend", "Suspend")]),
            select("New card order", order: "new_gather", [
                ("deck", "Deck, then position"), ("position_ascending", "Position"),
                ("position_descending", "Position, latest first"), ("random_notes", "Random notes"),
            ]),
            select("Review order", order: "review_order", [
                ("due_then_random", "Due date, then random"), ("intervals_ascending", "Shortest interval first"),
                ("intervals_descending", "Longest interval first"), ("retrievability_ascending", "Lowest retrievability first"),
                ("random", "Random"),
            ]),
            select("New cards and reviews", order: "new_review_mix", [
                ("mix_with_reviews", "Mix with reviews"), ("after_reviews", "After reviews"), ("before_reviews", "Before reviews"),
            ]),
            toggle("Bury new siblings", "bury_new", hint: "New cards of the same note wait until tomorrow"),
            toggle("Bury review siblings", "bury_reviews", hint: "Review cards of the same note wait until tomorrow"),
            toggle("Bury interday learning siblings", "bury_interday_learning",
                   hint: "Learning cards of the same note wait until tomorrow"),
            settingRow("Autoplay audio and video", hint: "Replay with the speaker button or R",
                       control: inzaSwitch(p.autoplay, label: "Autoplay audio and video") { [weak self] on in
                           self?.preset?.autoplay = on
                           self?.edited()
                       }),
        ]
        addSection(head, rows)

        column.setCustomSpacing(16, after: column.arrangedSubviews.last!)
        let saveRow = UIStackView(arrangedSubviews: [saveButton, unsaved, UIView()])
        saveRow.spacing = 12
        saveRow.alignment = .center
        column.addArrangedSubview(saveRow)
        column.addArrangedSubview(status)
        edited()

        // FSRS.
        let optimize = InzaButton("Optimize", kind: .normal, size: .sm) { [weak self] in self?.optimize() }
        addSection("FSRS parameters · \(p.optimized ? "optimized" : "defaults")", [
            settingRow("Optimize", hint: "Learns from this preset's review history on this device. Sync carries the result to your other devices.",
                       control: optimize),
        ])
        column.addArrangedSubview(optimizeStatus)

        // Export.
        let export = InzaButton("Export", kind: .normal, size: .sm) { [weak self] in self?.export() }
        addSection("Export · a deck package with every ID kept", [
            settingRow("Include personal notes", hint: "Your personal field is left out unless you choose it",
                       control: inzaSwitch(includePersonal, label: "Include personal notes") { [weak self] on in
                           self?.includePersonal = on
                       }),
            settingRow("ZIP package", control: export),
        ])
    }

    private func number(_ name: String, _ key: String, hint: String? = nil, unit: String? = nil,
                        range: ClosedRange<Double>) -> UIView {
        let field = NumberField(value: preset?[key]?.double ?? range.lowerBound, unit: unit, range: range)
        field.accessibilityLabel = name
        field.widthAnchor.constraint(equalToConstant: Self.controlWidth).isActive = true
        field.onChange = { [weak self] v in
            self?.preset?[key] = .number(v.rounded())
            self?.edited()
        }
        return settingRow(name, hint: hint, control: field)
    }

    /// Desired retention as a percent, 70 to 99 (stored as 0.70–0.99).
    private func retention() -> UIView {
        let name = "Desired retention"
        let field = NumberField(value: ((preset?["desired_retention"]?.double ?? 0.9) * 100).rounded(), unit: "%", range: 70...99)
        field.accessibilityLabel = name
        field.widthAnchor.constraint(equalToConstant: Self.controlWidth).isActive = true
        field.onChange = { [weak self] v in
            self?.preset?["desired_retention"] = .number(v.rounded() / 100)
            self?.edited()
        }
        return settingRow(name, hint: "The chance to remember a card when it is due, 70 to 99%. Higher means more reviews", control: field)
    }

    /// Steps in minutes, as text: "1 10".
    private func steps(_ name: String, _ key: String, field: TextField) -> UIView {
        let values = preset?[key]?.array?.compactMap(\.double) ?? []
        field.text = values.map { $0.rounded() == $0 ? String(Int($0)) : String($0) }.joined(separator: " ")
        field.placeholder = "1 10"
        field.keyboardType = .numbersAndPunctuation
        field.accessibilityLabel = name
        field.widthAnchor.constraint(equalToConstant: Self.controlWidth).isActive = true
        field.addAction(UIAction { [weak self] _ in self?.edited() }, for: .editingChanged)
        return settingRow(name, hint: "Minutes, separated by spaces", control: field)
    }

    private func select(_ name: String, _ key: String, _ options: [(String, String)]) -> UIView {
        let button = SelectButton(options: options, selected: preset?[key]?.string)
        button.accessibilityLabel = name
        button.onChange = { [weak self] v in
            self?.preset?[key] = .string(v)
            self?.edited()
        }
        return settingRow(name, control: button)
    }

    private func select(_ name: String, order key: String, _ options: [(String, String)]) -> UIView {
        let button = SelectButton(options: options, selected: preset?[order: key])
        button.accessibilityLabel = name
        button.onChange = { [weak self] v in
            self?.preset?[order: key] = v
            self?.edited()
        }
        return settingRow(name, control: button)
    }

    private func toggle(_ name: String, _ key: String, hint: String) -> UIView {
        settingRow(name, hint: hint, control: inzaSwitch(preset?[key]?.bool ?? false, label: name) { [weak self] on in
            self?.preset?[key] = .bool(on)
            self?.edited()
        })
    }

    // MARK: Save

    /// Steps typed as text; nil when one is not a number above 0.
    private static func parseSteps(_ text: String?) -> [Double]? {
        let parts = (text ?? "").split(whereSeparator: { $0 == " " || $0 == "," })
        let values = parts.compactMap { Double($0) }
        guard values.count == parts.count, values.allSatisfy({ $0 > 0 }) else { return nil }
        return values
    }

    private var hasChanges: Bool {
        guard let p = preset, let s = saved else { return false }
        let steps = Self.parseSteps(learnSteps.text).map(JSONValue.init) != s["learning_steps_mins"]
        let relearn = Self.parseSteps(relearnSteps.text).map(JSONValue.init) != s["relearning_steps_mins"]
        let title = (titleField.text ?? "").trimmingCharacters(in: .whitespaces) != deck.title
        return p.raw != s.raw || steps || relearn || title
    }

    private func edited() {
        saveButton.isEnabled = hasChanges
        unsaved.isHidden = !hasChanges
        if hasChanges { status.show(nil) }
    }

    /// Back: asks first when there are unsaved changes.
    private func leave() {
        guard hasChanges else {
            navigationController?.popViewController(animated: true)
            return
        }
        let alert = UIAlertController(title: "Leave without saving the options?", message: nil, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Keep editing", style: .cancel))
        alert.addAction(UIAlertAction(title: "Leave", style: .destructive) { [weak self] _ in
            self?.navigationController?.popViewController(animated: true)
        })
        present(alert, animated: true)
    }

    private func save() {
        view.endEditing(true)
        guard var p = preset else { return }
        guard let learn = Self.parseSteps(learnSteps.text), let relearn = Self.parseSteps(relearnSteps.text) else {
            status.show("Steps are minutes greater than 0, separated by spaces, such as “1 10”.", .failure)
            return
        }
        p["learning_steps_mins"] = JSONValue(learn)
        p["relearning_steps_mins"] = JSONValue(relearn)
        let newTitle = (titleField.text ?? "").trimmingCharacters(in: .whitespaces)
        saveButton.isEnabled = false
        Task {
            do {
                if !newTitle.isEmpty, newTitle != deck.title {
                    try await AppCore.shared.renameDeck(deck.id, to: newTitle)
                    deck.title = newTitle
                }
                try await AppCore.shared.setPreset(p)
                preset = p
                saved = p
                AppCore.localChange()
                edited()
                status.show("Saved", .success)
            } catch {
                edited()
                status.show(error)
            }
        }
    }

    /// Gives this deck a preset of its own, starting from the current values.
    private func separate() {
        guard let p = preset else { return }
        Task {
            do {
                deck.preset = try await AppCore.shared.separatePreset(p, for: deck)
                AppCore.localChange()
                load()
            } catch {
                showError(error, title: "Could not separate the options")
            }
        }
    }

    private func optimize() {
        guard let id = preset?.id else { return }
        optimizeStatus.show("Optimizing…")
        Task {
            do {
                let r = try await AppCore.shared.optimize(preset: id)
                optimizeStatus.show(r.improved
                    ? "New parameters from \(r.reviewCount.formatted()) reviews (log loss \(String(format: "%.3f", r.logLossBefore)) → \(String(format: "%.3f", r.logLossAfter)))."
                    : "Kept the parameters: \(r.reviewCount.formatted()) reviews did not improve them.", r.improved ? .success : .progress)
                if r.improved { SyncController.shared.syncSoon() }
            } catch {
                optimizeStatus.show(error)
            }
        }
    }

    /// Where an export goes: the temporary folder, named after the deck's
    /// package ID. No document bounds an ID, so the name keeps letters,
    /// digits, `-`, `_` and `.` (the rest become `-`), at most 100 of
    /// them: a long ID made a name over the file system's 255 bytes.
    static func exportURL(for deck: DeckInfo) -> URL {
        let allowed = CharacterSet(charactersIn: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_.")
        let safe = String((deck.packageId ?? deck.id).unicodeScalars.map { allowed.contains($0) ? Character($0) : "-" })
        let name = String(safe.trimmingCharacters(in: CharacterSet(charactersIn: "-.")).prefix(100))
        return FileManager.default.temporaryDirectory.appendingPathComponent("\(name.isEmpty ? "deck" : name).zip")
    }

    private func export() {
        let personal = includePersonal
        let deck = deck
        Task {
            do {
                let url = Self.exportURL(for: deck)
                try await AppCore.shared.exportZip(deck: deck.id, includePersonal: personal, to: url)
                let share = UIActivityViewController(activityItems: [url], applicationActivities: nil)
                share.popoverPresentationController?.sourceView = view
                share.popoverPresentationController?.sourceRect = CGRect(x: view.bounds.midX, y: view.bounds.midY, width: 1, height: 1)
                present(share, animated: true)
            } catch {
                showError(error, title: "Could not export the deck")
            }
        }
    }
}
