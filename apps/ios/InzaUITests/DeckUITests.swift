// Deck management on screen: options (title, separate options), the
// archive, deleting a note from Browse, and the back of the
// sample deck's Japanese card. No server.

import XCTest

final class DeckUITests: XCTestCase {
    override func setUp() {
        continueAfterFailure = false
    }

    /// Two copies of the sample deck share their options. Renaming one and
    /// giving it options of its own changes only that deck's new cards.
    @MainActor
    func testRenameAndSeparateOptions() throws {
        for appearance in appearances {
            let app = launch(appearance: appearance)
            app.importSampleFromEmptyState()
            // The same package again, as a separate deck.
            app.showDecks()
            app.navigationBars["Decks"].buttons["Import"].tap()
            app.buttons["Add the sample deck"].tap()
            let separate = app.buttons["Import as a separate deck"]
            XCTAssertTrue(separate.appears(within: 30))
            XCTAssertTrue(app.buttons["Update deck"].exists, "the same title defaults to an update")
            separate.tap()
            XCTAssertTrue(app.buttons["Import deck"].appears(within: 10))
            shot(app, "30-import-separate", appearance)
            app.buttons["Import deck"].tap()
            XCTAssertTrue(app.buttons["Show answer"].appears(within: 30))
            app.showDecks()
            waitUntil(10, "two decks") { app.deckRow("Kaishi 1.5k").exists && app.cells.count == 2 }

            // Rename the first deck.
            app.deckRow("Kaishi 1.5k").press(forDuration: 1)
            app.buttons["Options"].tap()
            let title = app.textFields["Deck title"]
            XCTAssertTrue(title.appears(within: 10))
            let save = app.buttons["Save options"]
            XCTAssertFalse(save.isEnabled, "nothing changed yet")
            app.replaceText(title, with: "My kaishi")
            XCTAssertTrue(save.isEnabled, "a new title enables Save")
            save.tap()
            XCTAssertTrue(app.staticTexts["Saved"].appears(within: 10))

            // Options of its own, with 2 new cards a day.
            let split = app.buttons["Separate"]
            XCTAssertTrue(split.exists, "the two decks share their options")
            shot(app, "31-options-shared", appearance)
            split.tap()
            waitUntil(10, "options of its own") { !app.buttons["Separate"].exists }
            let perDay = app.textFields["New cards per day"]
            app.replaceText(perDay, with: "2")
            save.tap()
            XCTAssertTrue(app.staticTexts["Saved"].appears(within: 10))
            shot(app, "32-options-own", appearance)

            app.showDecks()
            let mine = app.deckRow("My kaishi")
            XCTAssertTrue(mine.appears(within: 10))
            waitUntil(10, "the renamed deck has 2 new cards") { (mine.value as? String)?.hasPrefix("2 new") == true }
            XCTAssertTrue((app.deckRow("Kaishi 1.5k").value as? String)?.hasPrefix("7 new") == true,
                          "the other deck keeps its options: \(String(describing: app.deckRow("Kaishi 1.5k").value))")
            shot(app, "33-deck-list-two-decks", appearance)
            app.terminate()
        }
    }

    /// Archive a deck from its menu; the archive restores it.
    @MainActor
    func testArchiveAndRestoreDeck() throws {
        for appearance in appearances {
            let app = launch(appearance: appearance)
            app.importSampleFromEmptyState()
            app.showDecks()
            app.deckRow("Kaishi 1.5k").press(forDuration: 1)
            app.buttons["Archive deck"].tap()
            XCTAssertTrue(app.staticTexts["No decks yet"].appears(within: 10))

            app.decksMenu("Archive")
            let restore = app.buttons["Restore Kaishi 1.5k"]
            XCTAssertTrue(restore.appears(within: 10))
            shot(app, "34-archive", appearance)
            restore.tap()
            XCTAssertTrue(app.staticTexts["Nothing archived"].appears(within: 10))
            app.showDecks()
            XCTAssertTrue(app.deckRow("Kaishi 1.5k").appears(within: 10))
            XCTAssertTrue((app.deckRow("Kaishi 1.5k").value as? String)?.hasPrefix("7 new") == true)
            app.terminate()
        }
    }

    /// Delete a note from Browse: its card leaves the list and the deck's
    /// counts, and it is not offered for restore (a delete is a tombstone,
    /// not the archive).
    @MainActor
    func testDeleteNoteFromBrowse() throws {
        let app = launch()
        app.importSampleFromEmptyState()
        app.decksMenu("Browse cards")
        let row = app.staticTexts["Symbol for oxygen?"]
        XCTAssertTrue(row.appears(within: 10))
        let before = app.cells.count
        row.press(forDuration: 1)
        app.buttons["Edit note"].tap()
        let delete = app.buttons["Delete note"]
        XCTAssertTrue(delete.appears(within: 10))
        delete.tap()
        app.alerts.buttons["Delete"].tap()
        waitUntil(10, "the note left the list") { !row.exists }
        XCTAssertEqual(app.cells.count, before - 1, "only that note's card left")

        app.showDecks()
        let deck = app.deckRow("Kaishi 1.5k")
        waitUntil(10, "the deck counts one new card less") { (deck.value as? String)?.hasPrefix("6 new") == true }
        app.decksMenu("Archive")
        XCTAssertTrue(app.staticTexts["Nothing archived"].appears(within: 10))
        app.terminate()
    }

    /// Browse: Set due date and Delete review history (SYNC §5.2). The
    /// first card studied is oxygen; deleting its history makes it new
    /// again (SYNC §7); a due date in 3 days takes a new card out of today.
    @MainActor
    func testSetDueDateAndDeleteReviewHistory() throws {
        let app = launch()
        app.importSampleFromEmptyState()
        app.buttons["Show answer"].tap()
        app.buttons["Good"].tap()
        app.showDecks()
        let deck = app.deckRow("Kaishi 1.5k")
        waitUntil(10, "one card in learning") { (deck.value as? String)?.hasPrefix("6 new, 1 learning") == true }

        app.decksMenu("Browse cards")
        let row = app.staticTexts["Symbol for oxygen?"]
        XCTAssertTrue(row.appears(within: 10))
        row.press(forDuration: 1)
        app.buttons["Delete review history…"].tap()
        XCTAssertTrue(app.alerts["Delete review history?"].appears(within: 5))
        shot(app, "70-delete-history", appearance)
        app.alerts.buttons["Delete history"].tap()
        app.showDecks()
        waitUntil(10, "the card is new again") { (deck.value as? String)?.hasPrefix("7 new, 0 learning") == true }

        app.decksMenu("Browse cards")
        XCTAssertTrue(row.appears(within: 10))
        row.press(forDuration: 1)
        app.buttons["Set due date…"].tap()
        let alert = app.alerts["Set due date"]
        XCTAssertTrue(alert.appears(within: 5))
        alert.textFields.firstMatch.typeText("x")
        alert.buttons["Set"].tap()
        XCTAssertTrue(app.alerts["Could not set the due date"].appears(within: 5), "a wrong text says why")
        app.alerts.buttons.firstMatch.tap()

        row.press(forDuration: 1)
        app.buttons["Set due date…"].tap()
        alert.textFields.firstMatch.typeText("3")
        shot(app, "71-set-due", appearance)
        alert.buttons["Set"].tap()

        app.showDecks()
        waitUntil(10, "due in 3 days: out of today") {
            (deck.value as? String)?.hasPrefix("6 new, 0 learning, 0 to review") == true
        }
        app.terminate()
    }

    /// Browse: Select picks two cards; Suspend in Actions suspends both
    /// and ends the selection, and the Suspended tab counts them.
    @MainActor
    func testSuspendSelectedCardsFromBrowse() throws {
        let app = launch(appearance: appearance)
        app.importSampleFromEmptyState()
        app.decksMenu("Browse cards")
        let first = app.staticTexts["Symbol for oxygen?"]
        XCTAssertTrue(first.appears(within: 10))
        app.navigationBars.buttons["Select"].tap()
        first.tap()
        app.cells.element(boundBy: 1).tap()
        XCTAssertTrue(app.navigationBars["2 selected"].appears(within: 5))
        shot(app, "72-browse-selected", appearance)
        app.navigationBars.buttons["Actions"].tap()
        XCTAssertTrue(app.buttons["Reposition…"].isEnabled, "both cards are new")
        shot(app, "73-browse-actions", appearance)
        app.buttons["Suspend"].tap()
        XCTAssertTrue(app.navigationBars["Browse"].appears(within: 10), "the selection ends")
        let suspended = app.buttons["Suspended"]
        waitUntil(10, "two cards are suspended") { suspended.value as? String == "2 cards" }
        app.terminate()
    }

    private var appearance: String { ProcessInfo.processInfo.environment["INZA_APPEARANCE"] ?? "light" }

    /// The back of the Japanese card: meaning, reading, the example with
    /// its audio and image, translation and notes, with no empty band
    /// between them.
    @MainActor
    func testJapaneseCardBack() throws {
        for appearance in appearances {
            let app = launch(appearance: appearance)
            app.importSampleFromEmptyState()
            app.buttons["Show answer"].tap()
            app.buttons["Good"].tap()
            XCTAssertTrue(app.cardText(containing: "私").appears(within: 10))
            shot(app, "36-japanese-front", appearance)
            app.buttons["Show answer"].tap()
            let image = app.images["A man introducing himself to three people"]
            XCTAssertTrue(image.appears(within: 10))
            // The answer's parts in order (the reading, ruby, is between
            // the first two), the image below the example, and no empty
            // band between one part and the next (a part label is about
            // 20 pt).
            let parts = ["I (polite, general)", "はアンです。", "I am Ann.", "Can also be read"].map(app.cardText(containing:))
            let order = [parts[0], parts[1], image, parts[2], parts[3]].map(\.frame)
            XCTAssertEqual(order.map(\.minY), order.map(\.minY).sorted(), "the parts in order, the image below the example")
            for (a, b) in zip(order.dropFirst(), order.dropFirst(2)) {
                XCTAssertLessThan(b.minY - a.maxY, 64, "an empty band between \(a) and \(b)")
            }
            if screenshotDir != nil { RunLoop.current.run(until: Date().addingTimeInterval(1)) }
            shot(app, "37-japanese-back", appearance)
            app.swipeUp()
            shot(app, "38-japanese-back-end", appearance)
            app.terminate()
        }
    }
}
