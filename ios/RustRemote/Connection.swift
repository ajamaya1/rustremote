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
        var liveMissing: String?
        var hasClipboard = false
    }

    let session: Session
    private(set) var state = State()
    private(set) var hasPicture = false
    let controller = SessionController()
    let picture = SessionPicture()

    @ObservationIgnored private let feed: Feed
    @ObservationIgnored private let screen: UInt64
    @ObservationIgnored private var isClosed = false
    /// What was sent for each held key, so that letting go matches.
    @ObservationIgnored private var held: [HIDKey: UInt32] = [:]
    @ObservationIgnored private var trailing = false

    init(_ session: Session, username: String?, password: String?, remember: Bool) throws {
        struct Opened: Decodable { var screen: UInt64 }
        self.session = session
        let feed = Feed(picture)
        let context = Unmanaged.passRetained(feed)
        do {
            let json = session.isSaved ? Core.json(["id": session.id]) : session.json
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
        feed.start(screen) { [weak self] in
            Task { @MainActor in self?.refresh() }
        }
        controller.link = self
        refresh()
    }

    /// Must be called: until then the core keeps the connection.
    func close() {
        guard !isClosed else { return }
        isClosed = true
        controller.suspend()
        rr_screen_close(screen)
        // The core never calls back after this, so its reference can go.
        Unmanaged.passUnretained(feed).release()
        feed.stop()
        state.status = .closed
    }

    /// While the vault is locked: no input, no picture.
    func sleep() {
        controller.suspend()
        rr_screen_set_visible(screen, false)
    }

    func wake() {
        controller.resume()
        rr_screen_set_visible(screen, true)
        refresh()
    }

    private func refresh() {
        guard !isClosed, let new = try? Core.decode(State.self, Core.take(rr_screen_state(screen))) else { return }
        if new.status != .connected { held = [:] }
        state = new
        hasPicture = picture.size.width > 0
        // Copies stay on this device: not on to others through iCloud.
        if new.hasClipboard, !controller.isSuspended {
            let text = String(decoding: Core.bytes(rr_screen_take_clipboard(screen)), as: UTF8.self)
            if !text.isEmpty { UIPasteboard.general.setItems([["public.utf8-plain-text": text]], options: [.localOnly: true]) }
        }
    }

    // MARK: SessionLink

    func pointer(_ event: PointerEvent) {
        let x = UInt16(clamping: Int(event.position.x)), y = UInt16(clamping: Int(event.position.y))
        // VNC counts left, middle, right.
        var mask: UInt8 = 0
        if event.buttons.contains(.left) { mask |= 1 }
        if event.buttons.contains(.middle) { mask |= 2 }
        if event.buttons.contains(.right) { mask |= 4 }
        rr_screen_pointer(screen, mask, x, y)
        if case .scroll(let by) = event.action { rr_screen_scroll(screen, Float(by.x), Float(by.y)) }
        // On slow links the core holds moves back; this lets the last one out.
        if !trailing {
            trailing = true
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
                self?.trailing = false
                self?.feed.frame()
            }
        }
    }

    func key(_ event: KeyEvent) {
        switch event.phase {
        case .up:
            if let sym = held.removeValue(forKey: event.key) { rr_screen_key(screen, false, sym) }
        case .down, .repeat:
            guard let sym = held[event.key] ?? Keysym.of(event) else { return }
            held[event.key] = sym
            rr_screen_key(screen, true, sym)
        }
    }

    func text(_ text: String) { Core.with(text) { rr_screen_text(screen, $0) } }

    /// Puts it on the other computer's clipboard and pastes there. If that
    /// clipboard can't be reached, the text is typed.
    func paste(_ text: String) {
        guard Core.with(text, { rr_screen_send_clipboard(screen, $0) }) else { return self.text(text) }
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
            self?.controller.send(KeyCombination("Paste", [.leftCommand, .v]))
        }
    }
}

/// Copies the picture on its own thread, at most one round at a time. The core
/// calls `wake` from any thread.
final class Feed: Sendable {
    private struct State { var screen: UInt64 = 0; var queued = false; var hasPicture = false; var changed: (@Sendable () -> Void)? }
    private let picture: SessionPicture
    private let state = OSAllocatedUnfairLock(initialState: State())
    private let queue = DispatchQueue(label: "picture", qos: .userInteractive)

    init(_ picture: SessionPicture) { self.picture = picture }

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
        queue.async { [self] in
            let screen = state.withLock { s in
                s.queued = false
                return s.screen
            }
            guard screen != 0 else { return }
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
            if isNew {
                // The view waits for the first one.
                state.withLock { s in
                    defer { s.hasPicture = true }
                    return s.hasPicture ? nil : s.changed
                }?()
            }
            _ = rr_screen_cursor(screen, context) { context, width, height, hotX, hotY, pixels in
                guard let pixels, let image = cursorImage(width, height, pixels) else { return }
                Unmanaged<SessionPicture>.fromOpaque(context!).takeUnretainedValue()
                    .setCursor(.image(image, hotspot: CGPoint(x: hotX, y: hotY)))
            }
        }
    }
}

private func cursorImage(_ width: Int, _ height: Int, _ pixels: UnsafePointer<UInt32>) -> CGImage? {
    let data = Data(bytes: pixels, count: width * height * 4)
    guard let provider = CGDataProvider(data: data as CFData), let rgb = CGColorSpace(name: CGColorSpace.sRGB) else { return nil }
    let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
    return CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4, space: rgb,
                   bitmapInfo: info, provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
}
