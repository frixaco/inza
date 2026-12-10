// Settings: the sync server and sign-in, sync now, media, the per-user
// study settings (day boundary and time zone: ABOUT, one setting per user
// on the server; typed answers, learn ahead, limits over all decks, spread
// reviews), and the debug fixture gallery.

import InzaCardView
import UIKit

final class SettingsViewController: ScrollingFormViewController, UITextFieldDelegate {
    private let serverField = TextField(text: nil, placeholder: "https://…", bordered: false)
    private let subjectField = TextField(text: nil, placeholder: "Any name, such as me", bordered: false)
    private let status = StatusLabel()
    private var settings: UserSettings?
    private var mediaStatus: MediaStatus?

    override init(nibName: String? = nil, bundle: Bundle? = nil) {
        super.init(nibName: nil, bundle: nil)
        title = "Settings"
        navigationItem.largeTitleDisplayMode = .never
    }

    required init?(coder: NSCoder) { fatalError() }

    override func viewDidLoad() {
        super.viewDidLoad()
        for field in [serverField, subjectField] {
            field.clearButtonMode = .whileEditing
            field.returnKeyType = .done
            field.delegate = self
        }
        serverField.keyboardType = .URL
        serverField.accessibilityLabel = "Server"
        subjectField.accessibilityLabel = "Account name"
        NotificationCenter.default.addObserver(self, selector: #selector(reloadMedia), name: SyncController.didFinish, object: nil)
        Task {
            settings = try? await AppCore.shared.userSettings()
            mediaStatus = await Self.loadMediaStatus()
            render()
        }
    }

    private static func loadMediaStatus() async -> MediaStatus? {
        try? await AppCore.shared.mediaStatus()
    }

    @objc private func reloadMedia() {
        Task {
            mediaStatus = await Self.loadMediaStatus()
            render()
        }
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        return true
    }

    func textFieldDidEndEditing(_ textField: UITextField) {
        if textField === serverField, let text = textField.text, !text.isEmpty { sync.serverURL = text }
    }

    private var sync: SyncSettings { SyncController.shared.settings }

    private func render() {
        clear()
        // Account and sync.
        serverField.text = sync.serverURL
        let server = labeled("Server", serverField)
        var account: [UIView] = [server]
        if let name = sync.account {
            let signOut = InzaButton("Sign out", kind: .ghost, size: .sm) { [weak self] in
                self?.sync.signOut()
                SyncController.shared.closeLive()
                self?.render()
            }
            let how = sync.method == .dev ? "development sign-in" : (URL(string: sync.serverURL)?.host ?? sync.serverURL)
            account.append(settingRow("Signed in", hint: "\(name) · \(how)", control: signOut))
            let syncButton = InzaButton("Sync now", kind: .solid, size: .md) { [weak self] in self?.syncNow() }
            var hint = sync.lastResult ?? "Not synced yet"
            if let last = sync.lastSync {
                hint += " · \(last.formatted(date: .omitted, time: .shortened))"
            }
            account.append(settingRow("Sync", hint: hint, control: syncButton))
        } else {
            account.append(labeled("Account name · development servers only", subjectField))
            let signIn = InzaButton("Sign in", kind: .solid, size: .md) { [weak self] in self?.signIn() }
            account.append(settingRow("Sign in", hint: "Opens the server's sign-in page. A development server signs in the account name.", control: signIn))
        }
        addSection("Account and sync", account)
        status.show(nil)
        column.addArrangedSubview(status)

        // Media (SYNC §10).
        if let m = mediaStatus {
            func count(_ n: Int) -> UILabel {
                let l = label(n.formatted(), .num)
                l.textColor = n == 0 ? Palette.ink3 : Palette.ink
                return l
            }
            var rows = [
                settingRow("On this device", hint: "Images, audio and video", control: count(m.local)),
                settingRow("Waiting to upload", control: count(m.pendingUpload)),
                settingRow("Not downloaded", hint: m.missing == 0 ? nil
                    : "\(m.missingDueSoon) for cards due in the next 7 days. They download on Wi-Fi, or when a card shows them.",
                    control: count(m.missing)),
            ]
            if let last = sync.lastMedia { rows.append(settingRow("Last media sync", hint: last)) }
            addSection("Media", rows)
        }

        // Study.
        if let settings {
            let typed = inzaSwitch(settings.typedAnswers, label: "Typed answers") { [weak self] on in
                self?.settings?.typedAnswers = on
                self?.save()
            }
            let hour = UIStepper()
            hour.minimumValue = 0
            hour.maximumValue = 23
            hour.value = Double(settings.dayStartHour)
            let hourLabel = label("\(settings.dayStartHour):00", .num)
            hour.addAction(UIAction { [weak self, weak hour] _ in
                guard let self, let hour else { return }
                self.settings?.dayStartHour = Int(hour.value)
                hourLabel.text = "\(Int(hour.value)):00"
                self.save()
            }, for: .valueChanged)
            let hourControl = UIStackView(arrangedSubviews: [hourLabel, hour])
            hourControl.spacing = 12
            hourControl.alignment = .center
            let zone = SelectButton(title: settings.timezone)
            zone.accessibilityLabel = "Time zone"
            zone.accessibilityValue = settings.timezone
            zone.addAction(UIAction { [weak self] _ in self?.pickTimeZone() }, for: .primaryActionTriggered)
            let device = TimeZone.current.identifier
            let learnAhead = number("Learn ahead", Double(settings.learnAheadMins), unit: "min", range: 0...1440) { [weak self] v in
                self?.settings?.learnAheadMins = Int(v ?? 0)
            }
            let newLimit = number("New cards, all decks", settings.newPerDay.map(Double.init), unit: "/ day", range: 0...9999, optional: true) { [weak self] v in
                self?.settings?.newPerDay = v.map { Int($0) }
            }
            let reviewLimit = number("Reviews, all decks", settings.reviewsPerDay.map(Double.init), unit: "/ day", range: 0...99999, optional: true) { [weak self] v in
                self?.settings?.reviewsPerDay = v.map { Int($0) }
            }
            let spread = inzaSwitch(settings.loadBalancing, label: "Spread reviews") { [weak self] on in
                self?.settings?.loadBalancing = on
                self?.save()
            }
            addSection("Study · all decks and devices", [
                settingRow("Next day starts at", hint: "Cards due “today” and burying use this hour. Default 4", control: hourControl),
                settingRow("Time zone", hint: settings.timezone == device
                    ? "The same on every device of this account"
                    : "This device is in \(device). Every device of this account uses one time zone.",
                    control: zone),
                settingRow("Typed answers", hint: "Type the answer on cards that ask for it", control: typed),
                settingRow("Learn ahead", hint: "Show learning cards this early when nothing else is due", control: learnAhead),
                settingRow("New cards, all decks", hint: "A limit across all decks; empty for none", control: newLimit),
                settingRow("Reviews, all decks", hint: "A limit across all decks; empty for none", control: reviewLimit),
                settingRow("Spread reviews", hint: "Moves reviews by a day or so to even out busy days", control: spread),
            ])
        }

        // Debug.
        let gallery = InzaButton("Open", kind: .normal, size: .sm) { [weak self] in
            self?.navigationController?.pushViewController(GalleryViewController(fixtures: (try? Fixture.loadAll()) ?? []), animated: true)
        }
        addSection("Debug", [settingRow("Card fixtures", hint: "Every shared test card, front and back", control: gallery)])

        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String ?? ""
        let about = label("Inza \(version)", .meta)
        column.setCustomSpacing(24, after: column.arrangedSubviews.last!)
        column.addArrangedSubview(about)
    }

    private func pickTimeZone() {
        guard let current = settings?.timezone else { return }
        let picker = TimeZonePickerViewController(selected: current) { [weak self] id in
            guard let self, id != current else { return }
            self.settings?.timezone = id
            self.save()
            self.render()
        }
        navigationController?.pushViewController(picker, animated: true)
    }

    /// A number setting, saved when the field loses focus.
    private func number(_ name: String, _ value: Double?, unit: String, range: ClosedRange<Double>, optional: Bool = false,
                        set: @escaping (Double?) -> Void) -> NumberField {
        let field = NumberField(value: value, unit: unit, range: range, optional: optional)
        field.accessibilityLabel = name
        field.widthAnchor.constraint(equalToConstant: 140).isActive = true
        var saved = value
        field.onCommit = { [weak self] v in
            guard v != saved else { return }
            saved = v
            set(v)
            self?.save()
        }
        return field
    }

    private func labeled(_ name: String, _ control: UIView) -> UIView {
        let stack = UIStackView(arrangedSubviews: [label(name, .legend), control])
        stack.axis = .vertical
        stack.spacing = 0
        stack.isLayoutMarginsRelativeArrangement = true
        stack.directionalLayoutMargins = NSDirectionalEdgeInsets(top: 10, leading: 0, bottom: 2, trailing: 0)
        return stack
    }

    private func save() {
        guard let settings else { return }
        Task {
            do {
                try await AppCore.shared.setUserSettings(settings)
                AppCore.localChange()
            } catch {
                showError(error, title: "Could not save the setting")
            }
        }
    }

    private func signIn() {
        view.endEditing(true)
        let server = serverField.text ?? sync.serverURL
        let name = subjectField.text
        status.show("Signing in…")
        Task {
            do {
                let signIn = try await SyncController.shared.authenticate(server: server, account: name)
                if let other = SyncController.shared.otherAccount(than: signIn) {
                    confirmReplace(other: other, with: signIn)
                } else {
                    try await finish(signIn, replacing: false)
                }
            } catch {
                status.show(error)
            }
        }
    }

    /// This device holds another account's decks: they leave the device
    /// before the new account syncs (SYNC: sync never crosses accounts).
    private func confirmReplace(other: String, with signIn: SignIn) {
        let alert = UIAlertController(
            title: "Replace the decks on this device?",
            message: "This device holds the decks of \(other). Signing in as \(signIn.account) removes them from this device. They stay in that account on its server; changes that did not sync yet are lost.",
            preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { [weak self] _ in
            self?.status.show("Not signed in. The decks of \(other) stay on this device.")
        })
        alert.addAction(UIAlertAction(title: "Replace", style: .destructive) { [weak self] _ in
            Task { [weak self] in
                do { try await self?.finish(signIn, replacing: true) } catch { self?.status.show(error) }
            }
        })
        present(alert, animated: true)
    }

    private func finish(_ signIn: SignIn, replacing: Bool) async throws {
        try await SyncController.shared.complete(signIn, replacingLocalData: replacing)
        settings = try? await AppCore.shared.userSettings()
        render()
        syncNow()
    }

    private func syncNow() {
        status.show("Syncing…")
        Task {
            do {
                let result = try await SyncController.shared.sync()
                render()
                status.show(result)
            } catch {
                render()
                status.show(error)
            }
        }
    }
}
