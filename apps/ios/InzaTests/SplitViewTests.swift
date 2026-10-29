// The iPad split view keeps the open screens when the window changes
// between regular and compact width (Split View, Slide Over, Stage Manager).

import UIKit
import XCTest
@testable import Inza

@MainActor
final class SplitViewTests: XCTestCase {
    private var window: UIWindow!
    private var root: RootViewController!

    override func setUp() async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        window = UIWindow(windowScene: scene)
        root = RootViewController()
        window.rootViewController = root
        window.isHidden = false
    }

    override func tearDown() async throws {
        window.isHidden = true
        window = nil
        root = nil
    }

    private func width(_ size: UIUserInterfaceSizeClass) async {
        root.traitOverrides.horizontalSizeClass = size
        root.view.setNeedsLayout()
        root.view.layoutIfNeeded()
        await settle()
    }

    /// Lets a push or pop animation end.
    private func transition() async {
        try? await Task.sleep(for: .milliseconds(700))
    }

    private func top(_ column: UISplitViewController.Column) -> UIViewController? {
        (root.viewController(for: column) as? UINavigationController)?.topViewController
    }

    private func screen(_ title: String) -> UIViewController {
        let vc = UIViewController()
        vc.title = title
        return vc
    }

    func testDetailScreenSurvivesCompactWidthAndBack() async {
        await width(.regular)
        XCTAssertFalse(root.isCollapsed)
        let study = screen("Study")
        root.showDetail(study)
        XCTAssertTrue(top(.secondary) === study)

        await width(.compact)
        XCTAssertTrue(root.isCollapsed)
        XCTAssertTrue(top(.compact) === study, "the open screen is on the compact stack")
        XCTAssertEqual(root.detailScreens, [study])

        await width(.regular)
        XCTAssertFalse(root.isCollapsed)
        XCTAssertTrue(top(.secondary) === study, "and back in the detail column")
        XCTAssertTrue(top(.compact) is DeckListViewController)
    }

    /// Screens opened at compact width go to the detail column, in order.
    func testScreensPushedAtCompactWidthMoveToTheDetailColumn() async {
        await width(.compact)
        let browse = screen("Browse"), card = screen("Card")
        root.showDetail(browse)
        await transition()
        (root.viewController(for: .compact) as? UINavigationController)?.pushViewController(card, animated: false)
        await width(.regular)
        XCTAssertEqual((root.viewController(for: .secondary) as? UINavigationController)?.viewControllers, [browse, card])
    }

    /// Nothing open: the placeholder stays out of the compact stack.
    func testPlaceholderIsNotPushed() async {
        await width(.regular)
        await width(.compact)
        XCTAssertEqual((root.viewController(for: .compact) as? UINavigationController)?.viewControllers.count, 1)
        XCTAssertEqual(root.detailScreens, [])
        root.showDetail(screen("Stats"))
        await transition()
        root.closeDetail()
        await transition()
        await width(.regular)
        XCTAssertTrue(top(.secondary) is PlaceholderViewController)
    }
}
