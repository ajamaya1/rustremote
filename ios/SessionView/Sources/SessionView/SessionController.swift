import CoreGraphics
import Foundation
import Observation

/// The state of one connected session's controls, shared by the picture or terminal,
/// the key bar and the app around them. Keep one per session, for as long as the
/// session is open.
@MainActor
@Observable
public final class SessionController {
    /// Where everything goes. Held weakly: the app owns the connection.
    @ObservationIgnored public weak var link: (any SessionLink)?

    /// Fingers touch the picture directly, or move a pointer like a trackpad.
    public var pointerMode: PointerMode = .touch
    /// Whether the on-screen keyboard should show. A real keyboard works either way.
    public var showsKeyboard = false
    /// Ask the iPad to give a mouse or trackpad to this session alone.
    public var wantsPointerCapture = false
    /// Whether the iPad agreed. It can refuse, for example beside another window.
    public internal(set) var isPointerCaptured = false
    /// Set while the vault is locked. Nothing is sent and the picture is hidden.
    public private(set) var isSuspended = false
    /// Set while the app asks something over the session: what is typed is the answer,
    /// so the session leaves the keyboard alone.
    public var isAsking = false {
        didSet { if isAsking, !oldValue { releaseEverything() } }
    }
    /// Shown as the buttons on the key bar.
    public private(set) var modifiers = StickyModifiers()
    /// How far the picture is zoomed, where 1 is one remote pixel on one real pixel.
    public internal(set) var zoom: CGFloat = 1
    /// The terminal's text size in points, before the system's own text size setting.
    public var terminalTextSize: CGFloat = 14 {
        didSet {
            let inRange = min(max(terminalTextSize, 8), 40)
            if inRange != terminalTextSize { terminalTextSize = inRange }
        }
    }

    /// Where the pointer is, in remote pixels.
    @ObservationIgnored public private(set) var pointer = CGPoint.zero
    @ObservationIgnored public private(set) var buttons: PointerButtons = []

    @ObservationIgnored private var keyboard = Keyboard()
    @ObservationIgnored private var repeatTimer: Timer?
    @ObservationIgnored private var steps = WheelSteps()
    @ObservationIgnored private var stops: [ObjectIdentifier: () -> Void] = [:]
    @ObservationIgnored var clock: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }

    public init(link: (any SessionLink)? = nil) { self.link = link }

    public var heldKeys: [HIDKey] { keyboard.heldKeys }

    // MARK: Stopping

    /// Lets go of every key and button. The views call this whenever they lose the
    /// keyboard or the app leaves the front.
    public func releaseEverything() {
        for stop in stops.values { stop() }
        for b in buttons.each { release(b) }
        send(keyboard.releaseAll())
        steps.reset()
    }

    /// Call when the vault locks: lets go of everything, hides the picture and ignores
    /// all input until `resume`.
    public func suspend() {
        guard !isSuspended else { return }
        releaseEverything()
        showsKeyboard = false
        isSuspended = true
    }

    public func resume() { isSuspended = false }

    /// Lets a view drop its own half-finished gestures in `releaseEverything`.
    func onStop(_ owner: AnyObject, _ stop: (() -> Void)?) { stops[ObjectIdentifier(owner)] = stop }

    // MARK: Keys

    public func press(
        _ key: HIDKey, from source: Keyboard.Source, characters: String = "", base: String = "",
        flags: KeyModifiers? = nil
    ) {
        guard !isSuspended else { return }
        send(keyboard.press(key, from: source, characters: characters, base: base, flags: flags, at: clock()))
    }

    public func release(_ key: HIDKey, from source: Keyboard.Source) {
        send(keyboard.release(key, from: source))
    }

    public func tap(_ key: HIDKey) {
        guard !isSuspended else { return }
        send(keyboard.tap(key, at: clock()))
    }

    public func send(_ combination: KeyCombination) {
        guard !isSuspended else { return }
        send(keyboard.send(combination, at: clock()))
    }

    /// Text from the on-screen keyboard.
    public func type(_ text: String) {
        guard !isSuspended else { return }
        send(keyboard.type(text, at: clock()))
    }

    public func paste(_ text: String) {
        guard !isSuspended, !text.isEmpty else { return }
        link?.paste(text)
    }

    public func tapModifier(_ modifier: Modifier) {
        guard !isSuspended else { return }
        send(keyboard.tapModifier(modifier, at: clock()))
    }

    public func setModifier(_ modifier: Modifier, _ state: StickyModifiers.State) {
        guard !isSuspended else { return }
        send(keyboard.setModifier(modifier, state))
    }

    private func send(_ outputs: [Keyboard.Output]) {
        for o in outputs {
            switch o {
            case .key(let e): link?.key(e)
            case .text(let t): link?.text(t)
            }
        }
        if modifiers != keyboard.sticky { modifiers = keyboard.sticky }
        scheduleRepeat()
    }

    private func scheduleRepeat() {
        guard let next = keyboard.nextRepeat else {
            repeatTimer?.invalidate()
            repeatTimer = nil
            return
        }
        guard repeatTimer == nil else { return }
        // Runs only while a key is held. The common mode keeps it going during scrolling.
        let timer = Timer(timeInterval: max(next - clock(), 0.001), repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.repeatTimer = nil
                self.send(self.keyboard.tick(at: self.clock()))
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        repeatTimer = timer
    }

    // MARK: Pointer, in remote pixels

    public func movePointer(to p: CGPoint) {
        guard !isSuspended, p != pointer else { return }
        pointer = p
        link?.pointer(PointerEvent(.move, at: p, buttons: buttons))
    }

    public func press(_ button: PointerButton) {
        guard !isSuspended, !buttons.contains(PointerButtons(button)) else { return }
        if buttons.isEmpty { send(keyboard.clickDown()) }
        buttons.insert(PointerButtons(button))
        link?.pointer(PointerEvent(.down(button), at: pointer, buttons: buttons))
    }

    public func release(_ button: PointerButton) {
        guard buttons.contains(PointerButtons(button)) else { return }
        buttons.remove(PointerButtons(button))
        link?.pointer(PointerEvent(.up(button), at: pointer, buttons: buttons))
        if buttons.isEmpty { send(keyboard.clickUp()) }
    }

    public func click(_ button: PointerButton) {
        press(button)
        release(button)
    }

    /// Presses and releases whatever differs from the buttons held now.
    func setButtons(_ new: PointerButtons) {
        for b in buttons.subtracting(new).each { release(b) }
        for b in new.subtracting(buttons).each { press(b) }
    }

    /// Scrolls by points. `wheel` is for a real wheel, where every notch counts.
    public func scroll(by delta: CGVector, wheel: Bool = false) {
        guard !isSuspended, delta != .zero else { return }
        let amount = steps.add(delta, atLeastOne: wheel)
        link?.pointer(PointerEvent(.scroll(amount), at: pointer, buttons: buttons))
    }

    func resized(_ size: SessionSize) { link?.resized(size) }
}
