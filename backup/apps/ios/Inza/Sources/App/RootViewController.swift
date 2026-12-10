// The window's root: the deck list and the screen it opens, side by side
// or stacked.

import InzaCardView
import UIKit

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
