#if canImport(UIKit)
import UIKit

/// The keyboard half of both session views: a real keyboard's keys, the on-screen
/// keyboard's text, and letting go of everything when the keyboard goes elsewhere.
@MainActor
public class KeyInputView: UIView, UIKeyInput {
    public let controller: SessionController
    private var watches: [NSObjectProtocol] = []
    private let noKeyboard = UIView(frame: .zero)

    init(controller: SessionController) {
        self.controller = controller
        super.init(frame: .zero)
        isMultipleTouchEnabled = true
        inputAssistantItem.leadingBarButtonGroups = []
        inputAssistantItem.trailingBarButtonGroups = []
        watch()
    }

    @available(*, unavailable) required init?(coder: NSCoder) { fatalError("not used from a storyboard") }

    // MARK: Losing the keyboard

    private func watch() {
        let names: [Notification.Name] = [
            UIApplication.willResignActiveNotification, UIApplication.didEnterBackgroundNotification,
            UIScene.willDeactivateNotification, UIScene.didEnterBackgroundNotification,
            UIWindow.didResignKeyNotification,
        ]
        for name in names {
            watches.append(NotificationCenter.default.addObserver(forName: name, object: nil, queue: .main) { [weak self] n in
                let sender = n.object.map { ObjectIdentifier($0 as AnyObject) }
                MainActor.assumeIsolated { self?.lostFront(name, sender) }
            })
        }
    }

    private func lostFront(_ name: Notification.Name, _ sender: ObjectIdentifier?) {
        // With several windows open, only this one's news counts.
        if name == UIWindow.didResignKeyNotification, sender != window.map(ObjectIdentifier.init) { return }
        if name == UIScene.willDeactivateNotification || name == UIScene.didEnterBackgroundNotification,
           sender != window?.windowScene.map(ObjectIdentifier.init) { return }
        controller.releaseEverything()
    }

    public override func willMove(toWindow newWindow: UIWindow?) {
        super.willMove(toWindow: newWindow)
        if newWindow == nil {
            controller.releaseEverything()
            controller.onStop(self, nil)
        } else {
            controller.onStop(self) { [weak self] in self?.stopGestures() }
        }
    }

    public override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil { becomeFirstResponder() }
    }

    /// Drops half-finished gestures.
    func stopGestures() {}

    /// The controller's settings changed.
    func settingsChanged() {
        let asked = wasAsking
        wasAsking = controller.isAsking
        if controller.isSuspended || controller.isAsking {
            if isFirstResponder { resignFirstResponder() }
        } else if keyboardShown != controller.showsKeyboard {
            keyboardShown = controller.showsKeyboard
            if !isFirstResponder { becomeFirstResponder() }
            reloadInputViews()
        } else if asked, window != nil {
            becomeFirstResponder()
        }
    }

    private var keyboardShown = false
    private var wasAsking = false

    // MARK: First responder

    public override var canBecomeFirstResponder: Bool { !controller.isSuspended && !controller.isAsking }
    // The system's focus ring and Tab navigation would take keys meant for the session.
    public override var canBecomeFocused: Bool { false }
    // Three-finger undo and copy gestures belong to text fields.
    public override var editingInteractionConfiguration: UIEditingInteractionConfiguration { .none }

    /// An empty view keeps the on-screen keyboard away while a real one still works.
    public override var inputView: UIView? { keyboardShown ? nil : noKeyboard }

    @discardableResult
    public override func resignFirstResponder() -> Bool {
        let done = super.resignFirstResponder()
        if done {
            controller.releaseEverything()
            // Also how the on-screen keyboard's own hide key works. A touch brings
            // real keys back; the keyboard button brings back the keyboard.
            keyboardShown = false
            if controller.showsKeyboard { controller.showsKeyboard = false }
        }
        return done
    }

    // MARK: Real keyboard

    /// Whether the system may turn this key into text itself, for accents and input
    /// methods. If not, the key goes out as a key.
    func leavesToSystem(_ key: UIKey) -> Bool { false }

    public override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        var rest = Set<UIPress>()
        for press in presses {
            guard let key = press.key, !controller.isSuspended, !leavesToSystem(key) else {
                rest.insert(press)
                continue
            }
            let hid = HIDKey(UInt16(truncatingIfNeeded: key.keyCode.rawValue))
            controller.press(
                hid, from: .hardware, characters: Self.typed(key.characters),
                base: Self.typed(key.charactersIgnoringModifiers), flags: KeyModifiers(key.modifierFlags))
            // Caps Lock reports on and off instead of down and up; send a whole press.
            if hid == .capsLock { controller.release(hid, from: .hardware) }
        }
        if !rest.isEmpty { super.pressesBegan(rest, with: event) }
    }

    public override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        letGo(presses)
        super.pressesEnded(presses, with: event)
    }

    public override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        letGo(presses)
        super.pressesCancelled(presses, with: event)
    }

    private func letGo(_ presses: Set<UIPress>) {
        for key in presses.compactMap(\.key) {
            controller.release(HIDKey(UInt16(truncatingIfNeeded: key.keyCode.rawValue)), from: .hardware)
        }
    }

    /// UIKit names keys without text "UIKeyInputUpArrow" and so on.
    static func typed(_ s: String) -> String { s.hasPrefix("UIKeyInput") ? "" : s }

    // MARK: On-screen keyboard

    public var hasText: Bool { true }
    public func insertText(_ text: String) { controller.type(text) }
    public func deleteBackward() { controller.tap(.backspace) }

    // Remote computers do their own correcting.
    public var autocorrectionType: UITextAutocorrectionType = .no
    public var autocapitalizationType: UITextAutocapitalizationType = .none
    public var spellCheckingType: UITextSpellCheckingType = .no
    public var smartQuotesType: UITextSmartQuotesType = .no
    public var smartDashesType: UITextSmartDashesType = .no
    public var smartInsertDeleteType: UITextSmartInsertDeleteType = .no
    public var inlinePredictionType: UITextInlinePredictionType = .no
}

extension KeyModifiers {
    init(_ flags: UIKeyModifierFlags) {
        self = []
        if flags.contains(.control) { insert(.control) }
        if flags.contains(.alternate) { insert(.option) }
        if flags.contains(.command) { insert(.command) }
        if flags.contains(.shift) { insert(.shift) }
    }
}
#endif
