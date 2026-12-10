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

    /// Lets the compact stack's push or pop animation end.
    private func transition() async {
        let nav = root.viewController(for: .compact) as? UINavigationController
        await eventually("the push or pop ends") { nav?.transitionCoordinator == nil }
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

/// The window turns (rotation, a resized iPad window): the study dock's
/// "Show answer" keeps its title in the middle. Before pass 3 the title
/// stayed at the top left after an animated resize.
@MainActor
final class RotationTests: XCTestCase {
    func testAnswerBarTitleStaysCentredAfterRotation() async throws {
        let dir = try temporaryDirectory()
        defer { try? FileManager.default.removeItem(at: dir) }
        let core = makeCore(in: dir)
        try await importSample(into: core)
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        window.frame = CGRect(x: 0, y: 0, width: 402, height: 874)
        let study = StudyViewController(deck: nil, core: core)
        window.rootViewController = UINavigationController(rootViewController: study)
        window.isHidden = false
        defer { window.isHidden = true }
        func button(in v: UIView) -> InzaButton? {
            if let b = v as? InzaButton, b.configuration?.title == "Show answer" { return b }
            return v.subviews.lazy.compactMap(button(in:)).first
        }
        func animating(_ v: UIView) -> Bool { !(v.layer.animationKeys() ?? []).isEmpty || v.subviews.contains(where: animating) }
        await eventually("the card shows", timeout: 20) { button(in: study.view).map { !$0.isHidden } ?? false }
        for size in [CGSize(width: 874, height: 402), CGSize(width: 402, height: 874)] {
            window.rootViewController?.traitOverrides.verticalSizeClass = size.width > size.height ? .compact : .regular
            UIView.animate(withDuration: 0.3) {
                window.frame = CGRect(origin: .zero, size: size)
                window.layoutIfNeeded()
            }
            let b = try XCTUnwrap(button(in: study.view))
            await eventually("the resize animation ends") { !animating(window) }
            window.layoutIfNeeded()
            let label = try XCTUnwrap(b.titleLabel)
            let centre = label.convert(CGPoint(x: label.bounds.midX, y: label.bounds.midY), to: b)
            XCTAssertEqual(centre.x, b.bounds.midX, accuracy: 2, "\(size)")
            XCTAssertEqual(centre.y, b.bounds.midY, accuracy: 2, "\(size)")
        }
    }
}
