import os
import Network
import QuartzCore
import RustRemoteCore
import SessionView
import UIKit

/// Live video from a Mac: brings the decoder's pictures to the screen, and goes easy
/// on the iPad: nothing runs while nobody looks, and less while it is hot or low on
/// battery.
@MainActor
final class LiveVideo {
    /// Not locked, and not in the background.
    var isAwake = true { didSet { tell() } }

    /// The view comes with the first picture; before that it can't say it is shown.
    var hasPicture = false { didSet { if hasPicture != oldValue { tellSoon() } } }

    private let screen: UInt64
    private let picture: SessionPicture
    private let isVnc: Bool
    private var isShown = false
    private var told: Bool?
    private var isStopped = false
    private var watches: [NSObjectProtocol] = []
    private let network = NWPathMonitor()
    private var lastPath: NWPath?

    init(_ screen: UInt64, _ picture: SessionPicture, isVnc: Bool) {
        (self.screen, self.picture, self.isVnc) = (screen, picture, isVnc)
        guard isVnc else { return }
        picture.onShown = { [weak self] in
            self?.isShown = $0
            if $0 { self?.tell() } else { self?.tellSoon() }
        }
        func watch(_ name: Notification.Name, _ run: @escaping @MainActor (LiveVideo) -> Void) {
            watches.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { if let self { run(self) } }
            })
        }
        watch(.NSProcessInfoPowerStateDidChange) { $0.goEasy() }
        watch(ProcessInfo.thermalStateDidChangeNotification) { $0.goEasy() }
        watch(UIApplication.didReceiveMemoryWarningNotification) { if $0.told != true { $0.picture.dropLive() } }
        goEasy()
        network.pathUpdateHandler = { [weak self] path in
            MainActor.assumeIsolated { self?.moved(to: path) }
        }
        network.start(queue: .main)
    }

    /// Must be called when the connection is closed.
    func stop() {
        isStopped = true
        network.cancel()
        watches.forEach(NotificationCenter.default.removeObserver)
        watches = []
        (picture.onShown, picture.maximumRate) = (nil, nil)
    }

    /// A view that is only replaced by another comes back at once.
    private func tellSoon() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 1) { [weak self] in self?.tell() }
    }

    /// The core decodes only while someone looks.
    private func tell() {
        let visible = isAwake && (isShown || !isVnc || !hasPicture)
        guard !isStopped, visible != told else { return }
        told = visible
        rr_screen_set_visible(screen, visible)
    }

    private func goEasy() {
        let device = ProcessInfo.processInfo
        picture.maximumRate = Self.rate(lowPower: device.isLowPowerModeEnabled, heat: device.thermalState)
    }

    /// Pictures a second; nil: all of them.
    nonisolated static func rate(lowPower: Bool, heat: ProcessInfo.ThermalState) -> Float? {
        switch heat {
        case .critical: 10
        case .serious: 30
        default: lowPower ? 30 : nil
        }
    }

    /// From Wi-Fi to cellular, to another Wi-Fi, or Tailscale turned on or off.
    private func moved(to path: NWPath) {
        defer { lastPath = path }
        guard let lastPath, path != lastPath, path.status == .satisfied else { return }
        rr_screen_network_changed(screen)
    }
}

/// Fetches the newest picture. Called on the picture's own queue.
enum LivePictures {
    private final class Parts {
        var width = 0, height = 0
        var strips: [LiveFrame.Strip] = []
    }

    /// True if there was a new one.
    static func fetch(_ screen: UInt64, into picture: SessionPicture) -> Bool {
        let parts = Parts()
        let context = Unmanaged.passUnretained(parts).toOpaque()
        // Both are only called before this returns.
        let age = rr_screen_video(screen, context, { context, width, height in
            let parts = Unmanaged<Parts>.fromOpaque(context!).takeUnretainedValue()
            (parts.width, parts.height) = (width, height)
        }, { context, y, rows, buffer in
            guard let buffer else { return }
            // Swift keeps its own reference from here on.
            Unmanaged<Parts>.fromOpaque(context!).takeUnretainedValue().strips
                .append(.init(y: y, rows: rows, buffer: Unmanaged<CVPixelBuffer>.fromOpaque(buffer).takeUnretainedValue()))
        })
        guard age > 0 else { return false }
        return picture.show(LiveFrame(width: parts.width, height: parts.height, strips: parts.strips,
                                      arrived: CACurrentMediaTime() - Double(age) / 1e6))
    }
}

#if targetEnvironment(simulator)
/// For the walkthrough: writes how well live video does to the file in RR_FIGURES.
enum LiveMeasure {
    @MainActor static func start(_ picture: SessionPicture) {
        guard let path = ProcessInfo.processInfo.environment["RR_FIGURES"] else { return }
        if !FileManager.default.fileExists(atPath: path) { FileManager.default.createFile(atPath: path, contents: nil) }
        guard let file = FileHandle(forWritingAtPath: path) else { return }
        file.seekToEndOfFile()
        let last = OSAllocatedUnfairLock(initialState: CACurrentMediaTime())
        Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak picture] timer in
            guard let picture else { return timer.invalidate() }
            let f = picture.figures.take(), now = CACurrentMediaTime()
            let before = last.withLock { l in defer { l = now }; return l }
            let line = String(format: "%.1f pictures a second, %.1f ms from network to display, 95%% within %.1f ms\n",
                              Double(f.shown) / (now - before), f.middle * 1000, f.most * 1000)
            file.write(Data(line.utf8))
        }
    }
}
#endif
