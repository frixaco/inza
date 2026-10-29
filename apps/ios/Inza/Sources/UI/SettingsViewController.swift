// Settings: the sync server and sign-in, sync now, media, the per-user
// study settings (typed answers, day boundary, time zone: ABOUT, one
// setting per user on the server), and the debug fixture gallery.

import InzaCardView
import UIKit

final class SettingsViewController: ScrollingFormViewController, UITextFieldDelegate {
    private let serverField = UITextField()
    private let subjectField = UITextField()
    private let status = label(nil, .small)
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
        NotificationCenter.default.addObserver(self, selector: #selector(reloadMedia), name: SyncController.didFinish, object: nil)
        Task {
            settings = try? await AppCore.shared.userSettings()
            mediaStatus = await Self.loadMediaStatus()
            render()
        }
    }

    private static func loadMediaStatus() async -> MediaStatus? {
        guard let json = try? await AppCore.shared.run({ try $0.mediaStatus() }) else { return nil }
        return try? AppCore.decode(MediaStatus.self, json)
    }

    @objc private func reloadMedia() {
        Task {
            mediaStatus = await Self.loadMediaStatus()
            render()
        }
    }

    private func field(_ field: UITextField, placeholder: String, text: String?) -> UIView {
        field.text = text
        field.placeholder = placeholder
        field.font = UIFontMetrics(forTextStyle: .body).scaledFont(for: CardFonts.ui(16))
        field.adjustsFontForContentSizeCategory = true
        field.textColor = Palette.ink
        field.tintColor = Palette.focus
        field.autocapitalizationType = .none
        field.autocorrectionType = .no
        field.clearButtonMode = .whileEditing
        field.returnKeyType = .done
        field.delegate = self
        field.heightAnchor.constraint(greaterThanOrEqualToConstant: 44).isActive = true
        return field
    }

    func textFieldShouldReturn(_ textField: UITextField) -> Bool {
        textField.resignFirstResponder()
        return true
    }

    func textFieldDidEndEditing(_ textField: UITextField) {
        if textField === serverField, let text = textField.text, !text.isEmpty { SyncSettings.serverURL = text }
    }

    private func render() {
        clear()
        // Account and sync.
        let server = labeled("Server", field(serverField, placeholder: "https://…", text: SyncSettings.serverURL))
        serverField.keyboardType = .URL
        var account: [UIView] = [server]
        if let subject = SyncSettings.subject {
            let signOut = InzaButton("Sign out", kind: .ghost, size: .sm) { [weak self] in
                SyncSettings.signOut()
                self?.render()
            }
            account.append(settingRow("Signed in", hint: "\(subject) · development sign-in", control: signOut))
            let sync = InzaButton("Sync now", kind: .solid, size: .md) { [weak self] in self?.syncNow() }
            var hint = SyncSettings.lastResult ?? "Not synced yet"
            if let last = SyncSettings.lastSync {
                hint += " · \(last.formatted(date: .omitted, time: .shortened))"
            }
            account.append(settingRow("Sync", hint: hint, control: sync))
        } else {
            account.append(labeled("Account (dev issuer)", field(subjectField, placeholder: "Any name, such as me", text: subjectField.text)))
            let signIn = InzaButton("Sign in", kind: .solid, size: .md) { [weak self] in self?.signIn() }
            account.append(settingRow("Development sign-in", hint: "Mints a token at /dev-issuer/token on a local server.", control: signIn))
        }
        addSection("Sync", account)
        status.text = nil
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
            if let last = SyncSettings.lastMedia { rows.append(settingRow("Last media sync", hint: last)) }
            addSection("Media", rows)
        }

        // Study.
        if let settings {
            let typed = UISwitch()
            typed.onTintColor = Palette.ink
            typed.isOn = settings.typedAnswers
            typed.addAction(UIAction { [weak self, weak typed] _ in
                guard let self, let typed else { return }
                self.settings?.typedAnswers = typed.isOn
                self.save()
            }, for: .valueChanged)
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
            let zone = SelectButton(title: settings.timezone, menu: Self.timezoneMenu(selected: settings.timezone) { [weak self] id in
                self?.settings?.timezone = id
                self?.save()
                self?.render()
            })
            let device = TimeZone.current.identifier
            addSection("Study", [
                settingRow("Typed answers", hint: "Type the answer on cards that ask for it", control: typed),
                settingRow("Next day starts at", hint: "Cards due today and buried cards change at this hour", control: hourControl),
                settingRow("Time zone", hint: settings.timezone == device
                    ? "The same on every device of this account"
                    : "This device is in \(device). Every device of this account uses one time zone.",
                    control: zone),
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

    /// The device's zone first, then every zone in submenus by region
    /// (`Europe/Berlin` under Europe).
    private static func timezoneMenu(selected: String, onPick: @escaping (String) -> Void) -> UIMenu {
        func action(_ id: String, title: String? = nil) -> UIAction {
            UIAction(title: title ?? id, state: id == selected ? .on : .off) { _ in onPick(id) }
        }
        let device = TimeZone.current.identifier
        var regions: [String: [String]] = [:]
        for id in TimeZone.knownTimeZoneIdentifiers {
            regions[String(id.split(separator: "/").first ?? Substring(id)), default: []].append(id)
        }
        let groups = regions.keys.sorted().map { region in
            let ids = regions[region]!
            return ids.count == 1 ? action(ids[0]) as UIMenuElement
                : UIMenu(title: region, children: ids.sorted().map { action($0) })
        }
        return UIMenu(children: [
            UIMenu(options: .displayInline, children: [action(device, title: "This device · \(device)"), action("UTC")]),
            UIMenu(options: .displayInline, children: groups),
        ])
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
        let subject = (subjectField.text ?? "").trimmingCharacters(in: .whitespaces)
        guard !subject.isEmpty else {
            status.text = "Enter an account name."
            return
        }
        let server = serverField.text ?? SyncSettings.serverURL
        status.text = "Signing in…"
        status.textColor = TextStyle.small.color
        Task {
            do {
                try await SyncController.shared.signIn(subject: subject, server: server)
                render()
                syncNow()
            } catch {
                status.text = describe(error)
                status.textColor = Palette.againInk
            }
        }
    }

    private func syncNow() {
        status.text = "Syncing…"
        status.textColor = TextStyle.small.color
        Task {
            do {
                let result = try await SyncController.shared.sync()
                render()
                status.text = result
            } catch {
                render()
                status.text = describe(error)
                status.textColor = Palette.againInk
            }
        }
    }
}
