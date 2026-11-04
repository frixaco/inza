// Shared steps for the UI tests, on iPhone (one stack) and iPad (the deck
// list beside the detail column), and the dev server's API for a second
// device (`TEST_RUNNER_INZA_SYNC_SERVER`, started by scripts/test-ios.sh).
//
// With `TEST_RUNNER_INZA_SCREENSHOT_DIR=/path` the tests write a screenshot
// of each step: <dir>/<iphone|ipad>-<light|dark>-<step>.png. Without it,
// each test runs once, in light mode.

import XCTest

@MainActor
var isPad: Bool { UIDevice.current.userInterfaceIdiom == .pad }

let screenshotDir: URL? = ProcessInfo.processInfo.environment["INZA_SCREENSHOT_DIR"]
    .flatMap { $0.isEmpty ? nil : URL(fileURLWithPath: $0, isDirectory: true) }

/// Both appearances when screenshots are wanted, else light only.
let appearances = screenshotDir == nil ? ["light"] : ["light", "dark"]

@MainActor
func shot(_ app: XCUIApplication, _ name: String, _ appearance: String) {
    guard let dir = screenshotDir else { return }
    try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let url = dir.appendingPathComponent("\(isPad ? "ipad" : "iphone")-\(appearance)-\(name).png")
    // In landscape `app.screenshot()` draws the turned screen into a
    // landscape image and cuts half of it off. The screen shot is whole;
    // its PNG data is turned, but the image knows its orientation, so
    // drawing it once makes it upright.
    guard XCUIDevice.shared.orientation.isLandscape else {
        try? app.screenshot().pngRepresentation.write(to: url)
        return
    }
    let image = XCUIScreen.main.screenshot().image
    let format = UIGraphicsImageRendererFormat()
    format.scale = image.scale
    let upright = UIGraphicsImageRenderer(size: image.size, format: format).image { _ in image.draw(at: .zero) }
    try? upright.pngData()?.write(to: url)
}

@MainActor
func launch(reset: Bool = true, _ arguments: [String] = [], appearance: String = "light") -> XCUIApplication {
    let app = XCUIApplication()
    app.launchArguments = (reset ? ["-resetAccount", "YES"] : []) + ["-uiStyle", appearance] + arguments
    app.launch()
    return app
}

/// Waits up to `timeout` seconds for `condition`, checking every 0.1 s.
@MainActor
func waitUntil(_ timeout: TimeInterval = 10, _ what: String, _ condition: () -> Bool) {
    let deadline = Date().addingTimeInterval(timeout)
    while !condition() {
        if Date() > deadline { return XCTFail("timed out: \(what)") }
        RunLoop.current.run(until: Date().addingTimeInterval(0.1))
    }
}

@MainActor
extension XCUIElement {
    /// Whether the element exists within `timeout` seconds. It checks at
    /// once and then every 0.1 s; `waitForExistence` checks first after
    /// about a second, also when the element is already there.
    func appears(within timeout: TimeInterval) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while !exists {
            if Date() > deadline { return false }
            RunLoop.current.run(until: Date().addingTimeInterval(0.1))
        }
        return true
    }
}

@MainActor
extension XCUIApplication {
    /// The empty account's "Add the sample deck", then Import in the
    /// preview. Study opens.
    func importSampleFromEmptyState() {
        let sample = buttons["Add the sample deck"].firstMatch
        XCTAssertTrue(sample.appears(within: 15))
        sample.tap()
        let importButton = buttons["Import deck"]
        XCTAssertTrue(importButton.appears(within: 30))
        importButton.tap()
        XCTAssertTrue(buttons["Show answer"].appears(within: 30))
    }

    /// The deck list is on screen: on iPhone, back to it; on iPad it is
    /// always in the primary column.
    func showDecks() {
        var steps = 0
        while !navigationBars["Decks"].exists, steps < 6 {
            navigationBars.buttons.element(boundBy: 0).tap()
            steps += 1
        }
        XCTAssertTrue(navigationBars["Decks"].appears(within: 5))
    }

    /// An item of the deck list's ⋯ menu.
    func decksMenu(_ item: String) {
        showDecks()
        navigationBars["Decks"].buttons["More"].tap()
        buttons[item].tap()
    }

    func openSettings() {
        showDecks()
        navigationBars["Decks"].buttons["Settings"].tap()
        XCTAssertTrue(staticTexts["Account and sync"].appears(within: 10))
    }

    /// The deck row titled `title` (a cell whose label is the title).
    func deckRow(_ title: String) -> XCUIElement {
        cells.matching(NSPredicate(format: "label == %@", title)).firstMatch
    }

    /// Replaces the text of a text field or view.
    func replaceText(_ element: XCUIElement, with text: String) {
        element.tap()
        element.press(forDuration: 1.1)
        if menuItems["Select All"].appears(within: 2) {
            menuItems["Select All"].tap()
            element.typeText(XCUIKeyboardKey.delete.rawValue)
        } else if let current = element.value as? String, !current.isEmpty {
            element.typeText(String(repeating: XCUIKeyboardKey.delete.rawValue, count: current.count + 2))
        }
        element.typeText(text)
    }

    /// A static text that contains `text`.
    func text(containing text: String) -> XCUIElement {
        staticTexts.matching(NSPredicate(format: "label CONTAINS %@", text)).firstMatch
    }

    /// Card text on the study screen. The card shows its text in read-only
    /// text views, so the text is the element's value.
    func cardText(containing text: String) -> XCUIElement {
        textViews.matching(NSPredicate(format: "value CONTAINS %@", text)).firstMatch
    }
}

/// The dev server: tokens and core operations on the server replica
/// (`POST /v1/api/ops/{op}`), which syncs to the app like another device.
struct ServerAPI {
    let server: URL
    let account: String

    /// The server from scripts/test-ios.sh, or a skip.
    static func fromEnvironment(account: String) throws -> ServerAPI {
        guard let s = ProcessInfo.processInfo.environment["INZA_SYNC_SERVER"], let url = URL(string: s) else {
            throw XCTSkip("run scripts/test-ios.sh (or set TEST_RUNNER_INZA_SYNC_SERVER) to test against a server")
        }
        return ServerAPI(server: url, account: account)
    }

    /// The app's launch arguments for this account.
    var signIn: [String] { ["-devSignIn", account, "-server", server.absoluteString] }

    private func post(_ path: String, _ body: Any, token: String?) throws -> Any {
        try postJSON(server.appendingPathComponent(path), body, token: token)
    }

    /// A core operation as the server device; returns its `result`.
    @discardableResult
    func op(_ name: String, _ args: [String: Any]) throws -> Any {
        let token = (try post("dev-issuer/token", ["sub": account], token: nil) as? [String: Any])?["access_token"] as? String
        let out = try post("v1/api/ops/\(name)", args, token: token) as? [String: Any]
        return out?["result"] ?? NSNull()
    }

    /// The note as the server has it.
    func note(_ key: String) throws -> [String: Any]? {
        ((try? op("note", ["key": key])) as? [String: Any])?["note"] as? [String: Any]
    }

    /// Sets the HTML of a note's prompt on the server.
    func setPrompt(_ key: String, _ html: String) throws {
        guard var note = try note(key) else { throw XCTSkip("the server has no note \(key)") }
        note["prompt"] = [["html": html]]
        try op("edit_note", ["key": key, "note": note])
    }

    /// The prompt HTML of a note on the server.
    func prompt(_ key: String) throws -> String? {
        guard let prompt = try note(key)?["prompt"] else { return nil }
        if let s = prompt as? String { return s }
        return ((prompt as? [[String: Any]])?.first)?["html"] as? String
    }
}

/// A blocking JSON POST; the answer must be 200.
func postJSON(_ url: URL, _ body: Any, token: String? = nil) throws -> Any {
    var request = URLRequest(url: url)
    request.httpMethod = "POST"
    request.setValue("application/json", forHTTPHeaderField: "Content-Type")
    if let token { request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization") }
    request.httpBody = try JSONSerialization.data(withJSONObject: body)
    let done = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var result: (Data?, Int, Error?) = (nil, 0, nil)
    URLSession.shared.dataTask(with: request) { data, response, error in
        result = (data, (response as? HTTPURLResponse)?.statusCode ?? 0, error)
        done.signal()
    }.resume()
    done.wait()
    if let error = result.2 { throw error }
    let object = try JSONSerialization.jsonObject(with: result.0 ?? Data())
    guard result.1 == 200 else { throw NSError(domain: "postJSON", code: result.1, userInfo: ["body": object]) }
    return object
}

/// The fault proxy of scripts/test-ios.sh (fault-proxy.py) in front of the
/// server. An app signed in through `server` can be taken offline.
struct FaultProxy {
    let server: URL
    let control: URL

    static func fromEnvironment() throws -> FaultProxy {
        let env = ProcessInfo.processInfo.environment
        guard let s = env["INZA_FAULT_SERVER"].flatMap(URL.init(string:)), let c = env["INZA_FAULT_PROXY"].flatMap(URL.init(string:)) else {
            throw XCTSkip("run scripts/test-ios.sh (or set TEST_RUNNER_INZA_FAULT_SERVER and TEST_RUNNER_INZA_FAULT_PROXY)")
        }
        return FaultProxy(server: s, control: c)
    }

    /// Offline: new connections are refused and open ones (the live
    /// socket) are reset. Online: every fault is removed.
    func offline(_ on: Bool) throws {
        if on {
            try post("refuse", ["on": "1"])
            try post("drop")
        } else {
            try post("reset")
        }
    }

    /// One control call (see fault-proxy.py) on the server route.
    @discardableResult
    func post(_ path: String, _ query: [String: String] = [:]) throws -> [String: Any] {
        var c = URLComponents(url: control.appendingPathComponent(path), resolvingAgainstBaseURL: false)!
        c.queryItems = (query.merging(["route": "server"]) { a, _ in a }).map { URLQueryItem(name: $0.key, value: $0.value) }
        return (try postJSON(c.url!, [:]) as? [String: Any]) ?? [:]
    }

    /// The import's sync stops in the middle: the live socket is refused,
    /// so the import goes over POST, and the first request with a large
    /// body stops until `release`. `up`: halfway through its body (the
    /// server has nothing yet); `down`: the server stored it, and its reply
    /// waits.
    func stallTheFirstLargeSync(_ dir: String) throws {
        try post("rule", ["mode": "status", "status": "503", "match": "GET /v1/sync/live", "count": "-1"])
        try post("rule", ["mode": "stall", "match": "POST /v1/sync ", "min_length": "20000", "dir": dir, "after": dir == "up" ? "10000" : "0"])
    }

    private var stats: [String: Any] { ((try? post("stats"))?["server"] as? [String: Any]) ?? [:] }

    /// Requests that stopped for `release` since the proxy started.
    var stalled: Int { stats["stalled"] as? Int ?? 0 }

    func release() throws { try post("release") }
}
