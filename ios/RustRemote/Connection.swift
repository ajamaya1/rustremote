import AVFAudio
import RustRemoteCore
import SessionView
import SwiftUI
import os

/// One connected computer: carries the picture in and the input out.
@MainActor
@Observable
final class Connection: SessionLink {
    enum Status: String, Decodable { case connecting, connected, reconnecting, closed }
    struct State: Decodable {
        var status = Status.connecting
        var reason: String?
        var name = ""
        var detail = ""
        var viewOnly = false
        var live = false
        var hasClipboard = false
        var question: Question?
        /// The name or password was wrong: ask before trying again.
        var loginRefused = false
    }
    /// Something only the person can answer before the connection goes on.
    struct Question: Decodable, Identifiable, Equatable {
        enum Kind: String, Decodable { case certificate, hostKey = "host_key", username, passphrase, login }
        var id: UInt64
        var type: Kind
        var server: String?
        var kind: String?
        var fingerprint: String?
        var changed: Bool?
        var prompt: String?
        var note: String?
        var echo: Bool?
        var again: Bool?
        /// Answered with yes or no, not with text.
        var isYesOrNo: Bool { type == .certificate || type == .hostKey }
    }
    enum Answer: Int32 { case no, yes, always }

    let session: Session
    private(set) var state = State()
    private(set) var hasPicture = false
    let controller = SessionController()
    let picture = SessionPicture()
    /// Instead of the picture, for SSH.
    let terminal: TerminalScreen?

    @ObservationIgnored private let feed: Feed
    @ObservationIgnored let screen: UInt64
    @ObservationIgnored private let live: LiveVideo
    @ObservationIgnored private var isClosed = false
    /// What was sent for each held key, so that letting go matches.
    @ObservationIgnored private var held: [HIDKey: UInt32] = [:]
    @ObservationIgnored private var trailing = false
    /// The right Command key is held: for a PC it is the Windows key.
    @ObservationIgnored private var holdsWindowsKey = false

    init(_ session: Session, username: String?, password: String?, remember: Bool) throws {
        struct Opened: Decodable { var screen: UInt64 }
        self.session = session
        terminal = session.protocol == .ssh ? TerminalScreen() : nil
        if session.protocol == .rdp, session.rdp.sound {
            // Beside other apps' sound, and also with the mute switch on.
            try? AVAudioSession.sharedInstance().setCategory(.playback, options: .mixWithOthers)
            try? AVAudioSession.sharedInstance().setActive(true)
        }
        let feed = Feed(picture, terminal)
        let context = Unmanaged.passRetained(feed)
        do {
            var fields: [String: Any] = session.isSaved ? ["id": session.id] : session.fields
            fields["view"] = Self.room
            if let with = session.with { fields["with"] = with }
            fields["video"] = true // LivePictures fetches it
            let json = Core.json(fields)
            let open = { (name: RrStr, pw: RrStr) in
                Core.with(json) { rr_screen_open($0, name, pw, remember, Feed.wake, context.toOpaque()) }
            }
            let reply = if let username, let password {
                Core.with(username) { n in Core.with(password) { open(n, $0) } }
            } else {
                open(RrStr(data: nil, len: 0), RrStr(data: nil, len: 0))
            }
            screen = try Core.decode(Opened.self, Core.take(reply)).screen
        } catch {
            context.release()
            throw error
        }
        self.feed = feed
        live = LiveVideo(screen, picture, isVnc: session.protocol == .vnc)
        #if targetEnvironment(simulator)
        LiveMeasure.start(picture)
        #endif
        feed.start(screen) { [weak self] in
            Task { @MainActor in self?.refresh() }
        }
        controller.link = self
        refresh()
    }

    /// Roughly the room there will be. The view says exactly once it is shown.
    private static var room: [String: Int] {
        let window = UIApplication.shared.connectedScenes.lazy.compactMap { ($0 as? UIWindowScene)?.keyWindow }.first
        guard let window else { return [:] }
        let scale = window.traitCollection.displayScale
        let size = window.bounds.size
        return ["width": Int(size.width * scale), "height": Int(max(size.height - 160, 200) * scale), "scale": Int(scale * 100)]
    }

    func answer(_ q: Question, _ answer: Answer, text: String = "") {
        _ = Core.with(text) { rr_screen_answer(screen, q.id, answer.rawValue, $0) }
        refresh()
    }

    /// Must be called: until then the core keeps the connection.
    func close() {
        guard !isClosed else { return }
        isClosed = true
        controller.suspend()
        live.stop()
        rr_screen_close(screen)
        // The core never calls back after this, so its reference can go.
        Unmanaged.passUnretained(feed).release()
        feed.stop()
        state.status = .closed
    }

    /// While the vault is locked: no input, no picture.
    func sleep() {
        controller.suspend()
        live.isAwake = false
    }

    func wake() {
        controller.resume()
        live.isAwake = true
        refresh()
    }

    private func refresh() {
        guard !isClosed, let new = try? Core.decode(State.self, Core.take(rr_screen_state(screen))) else { return }
        if new.status != .connected { held = [:] }
        state = new
        if controller.isAsking != (new.question != nil) { controller.isAsking.toggle() }
        hasPicture = terminal != nil ? feed.hasPicture : picture.size.width > 0
        live.hasPicture = hasPicture
        // Copies stay on this device: not on to others through iCloud.
        if new.hasClipboard, !controller.isSuspended {
            let text = String(decoding: Core.bytes(rr_screen_take_clipboard(screen)), as: UTF8.self)
            if !text.isEmpty { UIPasteboard.general.setItems([["public.utf8-plain-text": text]], options: [.localOnly: true]) }
        }
    }

    // MARK: SessionLink

    func pointer(_ event: PointerEvent) {
        Used.last = Date()
        let x = UInt16(clamping: Int(event.position.x)), y = UInt16(clamping: Int(event.position.y))
        // The core counts left, middle, right.
        var mask: UInt8 = 0
        if event.buttons.contains(.left) { mask |= 1 }
        if event.buttons.contains(.middle) { mask |= 2 }
        if event.buttons.contains(.right) { mask |= 4 }
        if event.buttons.contains(.back) { mask |= 8 }
        if event.buttons.contains(.forward) { mask |= 16 }
        rr_screen_pointer(screen, mask, x, y)
        if case .scroll(let by) = event.action { rr_screen_scroll(screen, Float(by.x), Float(by.y)) }
        // On slow links VNC holds moves back; this lets the last one out.
        if session.protocol == .vnc, !trailing {
            trailing = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
                self?.trailing = false
                self?.feed.frame()
            }
        }
    }

    func key(_ event: KeyEvent) {
        Used.last = Date()
        guard session.protocol == .vnc else { return press(event) }
        switch event.phase {
        case .up:
            if let sym = held.removeValue(forKey: event.key) { rr_screen_key(screen, false, sym) }
        case .down, .repeat:
            guard let sym = held[event.key] ?? Keysym.of(event) else { return }
            held[event.key] = sym
            rr_screen_key(screen, true, sym)
        }
    }

    /// For the others the core needs to know which key it is.
    private func press(_ event: KeyEvent) {
        if event.key == .rightCommand { holdsWindowsKey = event.phase != .up }
        var modifiers = UInt8(event.modifiers.rawValue & 15)
        // On a real keyboard Command is Ctrl, so that Command+C copies. The bar
        // has a Windows key in its place.
        if event.modifiers.contains(.command), holdsWindowsKey || controller.modifiers[.command] != .off {
            modifiers = modifiers & ~4 | 16
        }
        Core.with(event.characters) { typed in
            Core.with(event.baseCharacters) { rr_screen_press(screen, event.key.rawValue, event.phase != .up, modifiers, typed, $0) }
        }
    }

    func resized(_ size: SessionSize) {
        rr_screen_resize(screen, UInt32(max(size.pixelWidth, 0)), UInt32(max(size.pixelHeight, 0)), UInt32(size.displayScale * 100),
                         UInt16(clamping: size.columns), UInt16(clamping: size.rows))
    }

    func text(_ text: String) {
        Used.last = Date()
        Core.with(text) { rr_screen_text(screen, $0) }
    }

    /// Puts it on the other computer's clipboard and pastes there. If that
    /// clipboard can't be reached, the text is typed; not if sharing is forbidden.
    func paste(_ text: String) {
        let result = Int(Core.with(text) { rr_screen_send_clipboard(screen, $0) })
        if terminal != nil || result == RR_CLIP_NOT_ALLOWED { return } // that was the pasting, or it isn't allowed
        guard result == RR_CLIP_SENT else { return self.text(text) }
        let keys: [HIDKey] = session.protocol == .rdp ? [.leftControl, .v] : [.leftCommand, .v]
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
            self?.controller.send(KeyCombination("Paste", keys))
        }
    }
}

/// Copies the picture on its own thread, at most one round at a time. The core
/// calls `wake` from any thread.
final class Feed: Sendable {
    private struct State { var screen: UInt64 = 0; var queued = false; var hasPicture = false; var changed: (@Sendable () -> Void)? }
    private let picture: SessionPicture
    private let terminal: TerminalFeed?
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let queue = DispatchQueue(label: "picture", qos: .userInteractive)

    init(_ picture: SessionPicture, _ terminal: TerminalScreen?) {
        self.picture = picture
        self.terminal = terminal.map(TerminalFeed.init)
    }

    var hasPicture: Bool { state.withLock { $0.hasPicture } }

    func start(_ screen: UInt64, changed: @escaping @Sendable () -> Void) {
        state.withLock { ($0.screen, $0.changed) = (screen, changed) }
        frame()
    }

    func stop() { state.withLock { ($0.screen, $0.changed) = (0, nil) } }

    static let wake: RrWake = { context, what in
        guard let context else { return }
        let feed = Unmanaged<Feed>.fromOpaque(context).takeUnretainedValue()
        if Int(what) == RR_WAKE_PICTURE { feed.frame() } else { feed.state.withLock { $0.changed }?() }
    }

    func frame() {
        let first = state.withLock { s in
            defer { s.queued = true }
            return !s.queued
        }
        guard first else { return }
        // Text can come much faster than anyone sees it.
        queue.asyncAfter(deadline: .now() + (terminal == nil ? 0 : 0.016)) { [self] in
            let screen = state.withLock { s in
                s.queued = false
                return s.screen
            }
            guard screen != 0 else { return }
            if let terminal {
                if terminal.read(screen) { sayFirst() }
                return
            }
            // Valid during these calls only, which `self` outlives.
            let context = Unmanaged.passUnretained(picture).toOpaque()
            let isNew = rr_screen_frame(screen, context, { context, width, height in
                Unmanaged<SessionPicture>.fromOpaque(context!).takeUnretainedValue().resize(width: width, height: height)
            }, { context, x, y, width, height, pixels, stride in
                guard let pixels else { return }
                let bytes = UnsafeRawBufferPointer(start: pixels, count: ((height - 1) * stride + width) * 4)
                Unmanaged<SessionPicture>.fromOpaque(context!).takeUnretainedValue()
                    .update(.init(x: x, y: y, width: width, height: height), bytes: bytes, bytesPerRow: stride * 4)
            })
            if LivePictures.fetch(screen, into: picture) || isNew { sayFirst() }
            _ = rr_screen_cursor(screen, context) { context, width, height, hotX, hotY, pixels in
                let picture = Unmanaged<SessionPicture>.fromOpaque(context!).takeUnretainedValue()
                if width == 0 { return picture.setCursor(.hidden) }
                guard let pixels, let image = cursorImage(width, height, pixels) else { return }
                picture.setCursor(.image(image, hotspot: CGPoint(x: hotX, y: hotY)))
            }
        }
    }

    /// The view waits for the first picture.
    private func sayFirst() {
        state.withLock { s in
            defer { s.hasPicture = true }
            return s.hasPicture ? nil : s.changed
        }?()
    }
}

private func cursorImage(_ width: Int, _ height: Int, _ pixels: UnsafePointer<UInt32>) -> CGImage? {
    let data = Data(bytes: pixels, count: width * height * 4)
    guard let provider = CGDataProvider(data: data as CFData), let rgb = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
    let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
    return CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4, space: rgb,
                   bitmapInfo: info, provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
}
