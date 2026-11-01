// The study day can change while the app is open: at the learner's day
// start (a user setting, in the account's time zone, ABOUT "Sync and
// data"), and when the clock or the time zone of the phone changes. The
// core computes "due today" at each call, so the screens only have to read
// again; this posts `DayWatch.didChange` when they should.

import UIKit

@MainActor
final class DayWatch {
    static let shared = DayWatch(core: .shared)

    /// Posted on the main queue when the study day may have changed.
    static let didChange = Notification.Name("InzaDayDidChange")

    let core: AppCore
    /// Waits (`Task.sleep`; a manual clock in tests). Throws when cancelled.
    var sleep: @Sendable (TimeInterval) async throws -> Void = { try await Task.sleep(for: .seconds($0)) }
    var now: () -> Date = Date.init

    /// When the next study day starts, once it is known.
    private(set) var nextDayStart: Date?
    private var timer: Task<Void, Never>?
    private var observers: [NSObjectProtocol] = []

    init(core: AppCore) {
        self.core = core
    }

    isolated deinit {
        timer?.cancel()
        observers.forEach(NotificationCenter.default.removeObserver)
    }

    /// Watches the clock, the time zone and the day start setting.
    func start() {
        guard observers.isEmpty else { return }
        let center = NotificationCenter.default
        // Midnight, a new time zone, or a clock set by hand or by the
        // carrier: "today" may be another day.
        for name in [UIApplication.significantTimeChangeNotification, .NSSystemTimeZoneDidChange] {
            observers.append(center.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.changed() }
            })
        }
        // A timer does not run while the app is suspended.
        observers.append(center.addObserver(forName: UIApplication.willEnterForegroundNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, let next = self.nextDayStart, self.now() >= next else { return }
                self.changed()
            }
        })
        // The day start or time zone setting changed (here or by sync).
        observers.append(center.addObserver(forName: AppCore.didChange, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.schedule() }
        })
        schedule()
    }

    /// Tells the screens, and waits for the next day start again.
    func changed() {
        NotificationCenter.default.post(name: Self.didChange, object: nil)
        schedule()
    }

    private func schedule() {
        timer?.cancel()
        timer = Task { [weak self, core] in
            guard let settings = try? await core.userSettings(), let self, !Task.isCancelled else { return }
            let zone = TimeZone(identifier: settings.timezone) ?? .current
            let next = Self.nextDayStart(after: now(), hour: settings.dayStartHour, timeZone: zone)
            nextDayStart = next
            // A second late, so the core is surely on the new day.
            do { try await sleep(next.timeIntervalSince(now()) + 1) } catch { return }
            changed()
        }
    }

    /// The first time after `date` when the clock in `timeZone` shows
    /// `hour`:00. Across a daylight saving change this is not 24 hours
    /// after the last one.
    nonisolated static func nextDayStart(after date: Date, hour: Int, timeZone: TimeZone) -> Date {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timeZone
        return calendar.nextDate(after: date, matching: DateComponents(hour: hour, minute: 0, second: 0),
                                 matchingPolicy: .nextTime) ?? date.addingTimeInterval(86_400)
    }
}
