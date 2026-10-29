// Card media from the account store: images load from their blobs, audio
// plays with AVAudioPlayer, video in the system player. Blobs that are not
// on this device yet stay placeholders (SYNC §10).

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

    func loadImage(src: String, completion: @escaping @MainActor (UIImage?) -> Void) {
        guard let info = media[src], info.available else { return completion(nil) }
        Task {
            let data = await AppCore.shared.media(sha256: info.sha256)
            completion(data.flatMap(UIImage.init(data:)))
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
        guard let info = media[src], info.available else { return playNext() }
        Task { [weak self] in
            guard let data = await AppCore.shared.media(sha256: info.sha256) else { self?.playNext(); return }
            guard let self else { return }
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
        guard let info = media[src], info.available, let presenter else { return }
        Task {
            guard let data = await AppCore.shared.media(sha256: info.sha256) else { return }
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
