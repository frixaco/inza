// Sync on screen, against the dev server from scripts/test-ios.sh. The
// server's own replica (`/v1/api/ops`) is the other device. Each test uses
// a new account. Skipped without `TEST_RUNNER_INZA_SYNC_SERVER`.

import XCTest

final class SyncUITests: XCTestCase {
    private let oxygen = "example/kaishi:oxygen"

    override func setUp() {
        continueAfterFailure = false
    }

    private var appearance: String { ProcessInfo.processInfo.environment["INZA_APPEARANCE"] ?? "light" }

    /// Signs in, imports the sample deck, and waits until the server has it.
    @MainActor
    private func signedInWithSample(_ api: ServerAPI, through proxy: FaultProxy? = nil) throws -> XCUIApplication {
        let app = launch(proxy.map { ["-devSignIn", api.account, "-server", $0.server.absoluteString] } ?? api.signIn, appearance: appearance)
        app.importSampleFromEmptyState()
        waitUntil(30, "the import reached the server") { (try? api.note(oxygen)) != nil }
        return app
    }

    /// SYNC §8.8: back in the foreground, the app pulls what another device
    /// changed meanwhile.
    @MainActor
    func testReturnToForegroundPullsChanges() throws {
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-fg-\(UUID().uuidString)")
        let app = try signedInWithSample(api)
        app.decksMenu("Browse cards")
        XCTAssertTrue(app.staticTexts["Symbol for oxygen?"].waitForExistence(timeout: 10))

        XCUIDevice.shared.press(.home)
        try api.setPrompt(oxygen, "Changed while away")
        app.activate()
        XCTAssertTrue(app.staticTexts["Changed while away"].waitForExistence(timeout: 20))
        shot(app, "50-foreground-pull", appearance)
        app.terminate()
    }

    /// SYNC §6.1, §6.2: the server and the phone change one field
    /// differently; the phone shows both, the learner keeps the phone's,
    /// and the server gets it. The phone is offline while both change:
    /// online, the live channel brings the server's change at once.
    @MainActor
    func testConflictShowsBothVersionsAndResolves() throws {
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-conflict-\(UUID().uuidString)")
        let proxy = try FaultProxy.fromEnvironment()
        try proxy.offline(false)
        let app = try signedInWithSample(api, through: proxy)
        try proxy.offline(true)
        defer { try? proxy.offline(false) }
        try api.setPrompt(oxygen, "Server version")

        app.decksMenu("Browse cards")
        let row = app.staticTexts["Symbol for oxygen?"]
        XCTAssertTrue(row.waitForExistence(timeout: 10))
        row.press(forDuration: 1)
        app.buttons["Edit note"].tap()
        let prompt = app.textViews["Prompt"]
        XCTAssertTrue(prompt.waitForExistence(timeout: 10))
        app.replaceText(prompt, with: "Phone version")
        app.navigationBars["Edit note"].buttons["Save"].tap()

        try proxy.offline(false)
        // Sync now, not after the backoff of the offline failures.
        app.openSettings()
        app.buttons["Sync now"].tap()
        app.showDecks()
        let issues = app.buttons["1 sync issue to resolve"]
        XCTAssertTrue(issues.waitForExistence(timeout: 30))
        shot(app, "51-deck-list-issue", appearance)
        issues.tap()
        let keep = app.buttons["Keep chosen versions"]
        XCTAssertTrue(keep.waitForExistence(timeout: 10))
        XCTAssertFalse(keep.isEnabled, "every field needs a choice")
        XCTAssertTrue(app.buttons["Kept on the server: Server version"].exists)
        let phone = app.buttons["Other device: Phone version"]
        XCTAssertTrue(phone.exists)
        phone.tap()
        XCTAssertTrue(keep.isEnabled)
        shot(app, "52-conflict-chosen", appearance)
        keep.tap()
        XCTAssertTrue(app.staticTexts["No sync issues"].waitForExistence(timeout: 10))
        waitUntil(30, "the server has the phone's version") { (try? api.prompt(oxygen)) == "Phone version" }
        app.terminate()
    }

    /// Offline, study goes on and the review waits on the device; at the
    /// next start with a network it reaches the server.
    @MainActor
    func testOfflineReviewSyncsLater() throws {
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-offline-\(UUID().uuidString)")
        var app = try signedInWithSample(api)
        app.terminate()

        func reviewsOnServer() -> Int? {
            ((try? api.op("stats", ["filter": ["decks": [String]()], "days": 1])) as? [String: Any])?["reviews_today"] as? Int
        }
        XCTAssertEqual(reviewsOnServer(), 0)

        app = launch(reset: false, ["-simulateOffline", "YES"], appearance: appearance)
        let deck = app.deckRow("Kaishi 1.5k")
        XCTAssertTrue(deck.waitForExistence(timeout: 15))
        deck.tap()
        XCTAssertTrue(app.buttons["Show answer"].waitForExistence(timeout: 10))
        app.buttons["Show answer"].tap()
        app.buttons["Good"].tap()
        app.openSettings()
        app.buttons["Sync now"].tap()
        XCTAssertTrue(app.text(containing: "Offline. Changes stay on this device").waitForExistence(timeout: 20))
        shot(app, "53-offline", appearance)
        XCTAssertEqual(reviewsOnServer(), 0)
        app.terminate()

        app = launch(reset: false, appearance: appearance)
        waitUntil(30, "the review reached the server") { reviewsOnServer() == 1 }
        app.terminate()
    }

    /// Two installs of one account: A imports the sample deck and uploads
    /// its media; B (a new database) syncs and shows the card with the
    /// sentence audio and the image.
    @MainActor
    func testMediaReachesSecondDevice() throws {
        let api = try ServerAPI.fromEnvironment(account: "ios-ui-media-\(UUID().uuidString)")
        let a = try signedInWithSample(api)
        a.openSettings()
        XCTAssertTrue(a.text(containing: "2 uploaded").waitForExistence(timeout: 30))
        shot(a, "54-media-a-settings", appearance)
        a.terminate()

        let b = launch(api.signIn, appearance: appearance)
        let deck = b.deckRow("Kaishi 1.5k")
        XCTAssertTrue(deck.waitForExistence(timeout: 30))
        b.openSettings()
        let media = b.staticTexts.matching(NSPredicate(format: "label CONTAINS 'downloaded' OR label CONTAINS 'Media up to date'")).firstMatch
        XCTAssertTrue(media.waitForExistence(timeout: 30))
        b.showDecks()
        deck.tap()
        let reveal = b.buttons["Show answer"]
        XCTAssertTrue(reveal.waitForExistence(timeout: 15))
        reveal.tap()
        b.buttons["Good"].tap()
        XCTAssertTrue(reveal.waitForExistence(timeout: 10))
        reveal.tap()
        XCTAssertTrue(b.buttons["Play Sentence audio"].waitForExistence(timeout: 10))
        XCTAssertTrue(b.images["A man introducing himself to three people"].waitForExistence(timeout: 10))
        RunLoop.current.run(until: Date().addingTimeInterval(1.5))
        shot(b, "55-media-b-card", appearance)
        b.terminate()
    }
}
