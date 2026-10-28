import InzaCardView
import UIKit

@main
final class AppDelegate: UIResponder, UIApplicationDelegate {
    func application(_ application: UIApplication, didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]?) -> Bool {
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
        let fixtures = (try? Fixture.loadAll()) ?? []
        let navigation = UINavigationController(rootViewController: GalleryViewController(fixtures: fixtures))
        navigation.navigationBar.prefersLargeTitles = true
        // Debug: `-fixture <name>` opens one fixture directly (for screenshots).
        if let name = UserDefaults.standard.string(forKey: "fixture"),
           let fixture = fixtures.first(where: { $0.name == name || $0.name.hasPrefix(name) }) {
            navigation.pushViewController(FixtureViewController(fixture: fixture), animated: false)
        }
        window.rootViewController = navigation
        window.makeKeyAndVisible()
        self.window = window
    }
}
