// Card media from the account store: images load from their blobs, audio
// plays with AVAudioPlayer, video in the system player. A blob that is not
// on this device yet shows a placeholder while the core fetches it from the
// server (`fetchMedia`, off the main thread); when the server has no copy
// yet, the placeholder stays and the fetch runs again after the next sync
// (SYNC §10).

import AVFoundation
import AVKit
import InzaCardView
import UIKit

@MainActor
final class CoreMediaProvider: CardMediaProvider {
    /// Asset path → blob, from `ShownCard.media`.
    var media: [String: MediaInfo] = [:]
    weak var presenter: UIViewController?
    private var player: AVAudioPlayer?
    private var queue: [String] = []

    /// Images waiting for a blob the server did not have, by src.
    private var waiting: [String: [@MainActor (UIImage?) -> Void]] = [:]
    private var observer: NSObjectProtocol?

    init() {
        observer = NotificationCenter.default.addObserver(forName: SyncController.didFinish, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.retryWaiting() }
        }
    }

    func loadImage(src: String, completion: @escaping @MainActor (UIImage?) -> Void) {
        Task {
            if let data = await bytes(for: src), let image = UIImage(data: data) {
                completion(image)
            } else if media[src] != nil {
                waiting[src, default: []].append(completion)
            }
        }
    }

    /// The bytes of `src`: local, else fetched from the server. nil while
    /// no device has uploaded the blob, or when signed out or offline.
    func bytes(for src: String) async -> Data? {
        guard let info = media[src] else { return nil }
        if let local = await AppCore.shared.media(sha256: info.sha256) { return local }
        guard let transport = await SyncController.shared.transport() else { return nil }
        let sha = info.sha256
        return (try? await AppCore.shared.run { try $0.fetchMedia(http: transport, sha256: sha) }) ?? nil
    }

    private func retryWaiting() {
        let pending = waiting
        waiting = [:]
        for (src, completions) in pending {
            for completion in completions { loadImage(src: src, completion: completion) }
        }
    }

    func play(_ slot: MediaSlot) {
        switch slot.kind {
        case .audio: playAudio([slot.src])
        case .video: playVideo(slot.src)
        case .image: break
        }
    }

    /// Plays the audio of an autoplay list in order (video is not
    /// autoplayed: it opens full screen).
    func autoplay(_ items: [PlayItem]) {
        playAudio(items.filter { $0.kind == .audio }.map(\.src))
    }

    func stop() {
        queue = []
        player?.stop()
        player = nil
    }

    private func playAudio(_ sources: [String]) {
        stop()
        queue = sources
        playNext()
    }

    private func playNext() {
        guard !queue.isEmpty else { return }
        let src = queue.removeFirst()
        Task { [weak self] in
            guard let self else { return }
            guard let data = await self.bytes(for: src) else { self.playNext(); return }
            try? AVAudioSession.sharedInstance().setCategory(.playback, mode: .default)
            let player = try? AVAudioPlayer(data: data)
            self.player = player
            let delegate = Finish { [weak self] in self?.playNext() }
            player?.delegate = delegate
            self.finish = delegate
            player?.play()
        }
    }

    private var finish: Finish?

    private func playVideo(_ src: String) {
        guard let info = media[src], let presenter else { return }
        Task {
            guard let data = await bytes(for: src) else { return }
            let ext = (src as NSString).pathExtension
            let url = FileManager.default.temporaryDirectory.appendingPathComponent("\(info.sha256).\(ext.isEmpty ? "mp4" : ext)")
            if !FileManager.default.fileExists(atPath: url.path) { try? data.write(to: url) }
            let controller = AVPlayerViewController()
            controller.player = AVPlayer(url: url)
            presenter.present(controller, animated: true) { controller.player?.play() }
        }
    }
}

private final class Finish: NSObject, AVAudioPlayerDelegate {
    let done: @MainActor () -> Void
    init(_ done: @escaping @MainActor () -> Void) { self.done = done }
    func audioPlayerDidFinishPlaying(_ player: AVAudioPlayer, successfully flag: Bool) {
        MainActor.assumeIsolated { done() }
    }
}
