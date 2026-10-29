// Settings on screen: the time zone list and sign-in errors. No server.

import XCTest

final class SettingsUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// Search the time zone list, pick one; it is saved for the account.
    @MainActor
    func testTimeZoneSearchAndPick() throws {
        for appearance in appearances {
            var app = launch(appearance: appearance)
            app.openSettings()
            let zone = app.buttons["Time zone"]
            XCTAssertTrue(zone.waitForExistence(timeout: 10))
            zone.tap()
            XCTAssertTrue(app.navigationBars["Time zone"].waitForExistence(timeout: 10))
            XCTAssertTrue(app.staticTexts["This device"].exists || app.otherElements["This device"].exists)
            shot(app, "40-time-zones", appearance)
            let search = app.searchFields["Search time zones"]
            search.tap()
            search.typeText("tashkent")
            let tashkent = app.cells["Asia/Tashkent"]
            XCTAssertTrue(tashkent.waitForExistence(timeout: 5))
            XCTAssertEqual(app.cells.count, 1, "only the matching zone")
            shot(app, "41-time-zone-search", appearance)
            tashkent.tap()
            XCTAssertTrue(zone.waitForExistence(timeout: 10))
            waitUntil(5, "the button shows the zone") { zone.value as? String == "Asia/Tashkent" }
            app.terminate()

            // Saved in the account, not on the screen.
            app = launch(reset: false, appearance: appearance)
            app.openSettings()
            waitUntil(10, "the zone after a restart") { app.buttons["Time zone"].value as? String == "Asia/Tashkent" }
            app.terminate()
        }
    }

    /// Sign-in names what is wrong: an address without http(s), and a
    /// server that does not answer.
    @MainActor
    func testSignInErrors() throws {
        for appearance in appearances {
            let app = launch(appearance: appearance)
            app.openSettings()
            let server = app.textFields["Server"]
            XCTAssertTrue(server.waitForExistence(timeout: 10))
            app.replaceText(server, with: "localhost:18480")
            app.buttons["Sign in"].tap()
            XCTAssertTrue(app.text(containing: "Enter the server address with http:// or https://").waitForExistence(timeout: 10))
            shot(app, "42-sign-in-bad-address", appearance)

            // Nothing listens on this port (scripts/test-ios.sh keeps it free).
            app.replaceText(server, with: "http://localhost:18499")
            let account = app.textFields["Account name"]
            account.tap()
            account.typeText("me")
            app.buttons["Sign in"].tap()
            XCTAssertTrue(app.text(containing: "Could not reach localhost").waitForExistence(timeout: 20))
            XCTAssertTrue(app.buttons["Sign in"].exists, "still signed out")
            shot(app, "43-sign-in-unreachable", appearance)
            app.terminate()
        }
    }
}
