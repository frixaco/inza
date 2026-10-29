import InzaCardView
import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
        // Debug and UI tests: `-resetAccount YES` starts from an empty account.
        if UserDefaults.standard.bool(forKey: "resetAccount") {
            let dir = AppCore.databaseURL.deletingLastPathComponent()
            try? FileManager.default.removeItem(at: dir)
            SyncSettings.standard.forgetDevice()
        }
        // Debug and UI tests: `-devSignIn <sub> -server <url>` signs in with
        // the dev issuer and syncs at launch.
        if let subject = UserDefaults.standard.string(forKey: "devSignIn"),
           let server = UserDefaults.standard.string(forKey: "server") {
            Task { @MainActor in
                try? await SyncController.shared.signIn(subject: subject, server: server)
                _ = try? await SyncController.shared.sync()
            }
        }
        // Debug and UI tests: `-importPath <folder>` imports a package
        // at launch, with no preview (the fault tests kill the app during it).
        if let path = UserDefaults.standard.string(forKey: "importPath") {
            Task { @MainActor in
                let package = try await AppCore.shared.detached { try prepareImport(path: path) }
                _ = try await AppCore.shared.run { try $0.applyImport(package: package, choicesJson: ImportChoices().json) }
                AppCore.localChange()
            }
        }
        CardFonts.register()
        let title = CardFonts.ui(17, weight: 600)
        let large = CardFonts.ui(34, weight: 600)
        let appearance = UINavigationBarAppearance()
        appearance.configureWithDefaultBackground()
        appearance.titleTextAttributes = [.font: title, .foregroundColor: Palette.ink]
        appearance.largeTitleTextAttributes = [.font: large, .foregroundColor: Palette.ink]
        UINavigationBar.appearance().standardAppearance = appearance
        UINavigationBar.appearance().tintColor = Palette.ink
        return true
    }

    func application(_ application: UIApplication, configurationForConnecting connectingSceneSession: UISceneSession, options: UIScene.ConnectionOptions) -> UISceneConfiguration {
        UISceneConfiguration(name: "Default", sessionRole: connectingSceneSession.role)
    }
}

final class SceneDelegate: UIResponder, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(_ scene: UIScene, willConnectTo session: UISceneSession, options connectionOptions: UIScene.ConnectionOptions) {
        guard let scene = scene as? UIWindowScene else { return }
        let window = UIWindow(windowScene: scene)
        window.tintColor = Palette.ink
        // Debug and UI tests: `-uiStyle dark|light` forces the appearance
        // (the simulator's own appearance setting is not reliable).
        switch UserDefaults.standard.string(forKey: "uiStyle") {
        case "dark": window.overrideUserInterfaceStyle = .dark
        case "light": window.overrideUserInterfaceStyle = .light
        default: break
        }
        window.rootViewController = RootViewController()
        window.makeKeyAndVisible()
        self.window = window
        // Debug: `-fixture <name>` opens one fixture of the gallery directly.
        if let name = UserDefaults.standard.string(forKey: "fixture"),
           let fixture = ((try? Fixture.loadAll()) ?? []).first(where: { $0.name == name || $0.name.hasPrefix(name) }) {
            let nav = UINavigationController(rootViewController: FixtureViewController(fixture: fixture))
            nav.modalPresentationStyle = .fullScreen
            window.rootViewController?.present(nav, animated: false)
        }
    }

    func sceneDidBecomeActive(_ scene: UIScene) {
        // SYNC §8.8: sync at start and on return to the foreground, then
        // every 5 minutes while open and no live socket is open.
        SyncController.shared.enterForeground()
        SyncController.shared.syncSoon(after: 0)
        SyncController.shared.startPeriodic()
    }

    func sceneDidEnterBackground(_ scene: UIScene) {
        // SYNC §8.7: send pending changes at once when the app leaves;
        // the live socket closes.
        SyncController.shared.stopPeriodic()
        SyncController.shared.enterBackground()
        guard SyncSettings.standard.isSignedIn else { return }
        let task = UIApplication.shared.beginBackgroundTask(withName: "sync")
        Task {
            _ = try? await SyncController.shared.sync()
            UIApplication.shared.endBackgroundTask(task)
        }
    }
}

/// iPad and wide windows: the deck list beside the detail screen (study,
/// browse, options, …). Compact widths: one navigation stack. When the
/// window changes between the two, the open screens move with it: the
/// detail stack is pushed on the compact stack, and back.
final class RootViewController: UISplitViewController, UISplitViewControllerDelegate {
    private let detail = RootViewController.nav(PlaceholderViewController(), large: false)
    private let compactStack = RootViewController.nav(DeckListViewController(), large: true)

    init() {
        super.init(style: .doubleColumn)
        preferredDisplayMode = .oneBesideSecondary
        preferredSplitBehavior = .tile
        preferredPrimaryColumnWidthFraction = 0.36
        maximumPrimaryColumnWidth = 400
        primaryBackgroundStyle = .none
        delegate = self
        setViewController(Self.nav(DeckListViewController(), large: true), for: .primary)
        setViewController(detail, for: .secondary)
        setViewController(compactStack, for: .compact)
    }

    required init?(coder: NSCoder) { fatalError() }

    static func nav(_ root: UIViewController, large: Bool) -> UINavigationController {
        let nav = UINavigationController(rootViewController: root)
        nav.navigationBar.prefersLargeTitles = large
        return nav
    }

    /// The screens open beside the deck list (none: the placeholder).
    var detailScreens: [UIViewController] {
        let stack = isCollapsed ? Array(compactStack.viewControllers.dropFirst()) : detail.viewControllers
        return stack.filter { !($0 is PlaceholderViewController) }
    }

    /// Shows `controller` as the detail screen: in the secondary column
    /// when expanded, else pushed on the compact stack.
    func showDetail(_ controller: UIViewController) {
        if isCollapsed {
            compactStack.pushViewController(controller, animated: true)
        } else {
            detail.setViewControllers([controller], animated: false)
            show(.secondary)
        }
    }

    /// Back to the placeholder (study finished).
    func closeDetail() {
        if isCollapsed {
            compactStack.popToRootViewController(animated: true)
        } else {
            detail.setViewControllers([PlaceholderViewController()], animated: false)
            show(.primary)
        }
    }

    // MARK: Collapse and expand

    func splitViewController(_ svc: UISplitViewController, topColumnForCollapsingToProposedTopColumn proposedTopColumn: UISplitViewController.Column) -> UISplitViewController.Column {
        let screens = detail.viewControllers.filter { !($0 is PlaceholderViewController) }
        detail.setViewControllers([PlaceholderViewController()], animated: false)
        compactStack.setViewControllers(Array(compactStack.viewControllers.prefix(1)) + screens, animated: false)
        return .compact
    }

    func splitViewController(_ svc: UISplitViewController, displayModeForExpandingToProposedDisplayMode proposedDisplayMode: UISplitViewController.DisplayMode) -> UISplitViewController.DisplayMode {
        let screens = Array(compactStack.viewControllers.dropFirst())
        compactStack.setViewControllers(Array(compactStack.viewControllers.prefix(1)), animated: false)
        detail.setViewControllers(screens.isEmpty ? [PlaceholderViewController()] : screens, animated: false)
        return proposedDisplayMode
    }
}

/// The empty study column on iPad.
final class PlaceholderViewController: UIViewController {
    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = Palette.bg
        let text = label("Choose a deck to study.", .body)
        text.textColor = Palette.ink3
        text.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(text)
        NSLayoutConstraint.activate([
            text.centerXAnchor.constraint(equalTo: view.centerXAnchor),
            text.centerYAnchor.constraint(equalTo: view.centerYAnchor),
        ])
    }
}
