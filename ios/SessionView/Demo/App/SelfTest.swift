import SessionView
import UIKit

/// `-selftest` drives the real views on screen with made-up touches and keys and
/// prints what the pretend computer received. It covers everything below UIKit's own
/// event delivery, and works where UI tests can't run.
@MainActor
enum SelfTest {
    private static var failures = 0
    private static var checks = 0

    static func run(_ desktop: FakeDesktop, _ shell: FakeShell, show: @escaping (String) -> Void) async {
        await pause(1)
        if let v = find(PictureView.self) { await picture(v, desktop) } else { fail("no picture view") }
        show("terminal")
        await pause(1)
        if let v = find(TerminalView.self) { await terminal(v, shell) } else { fail("no terminal view") }
        print("SELFTEST \(failures == 0 ? "PASSED" : "FAILED"): \(checks) checks, \(failures) failed")
    }

    // MARK: Checks

    private static func picture(_ v: PictureView, _ d: FakeDesktop) async {
        let c = d.controller
        let middle = CGPoint(x: v.bounds.midX, y: v.bounds.midY)
        func off(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: middle.x + x, y: middle.y + y) }
        check("first responder", v.isFirstResponder)
        check("fitted", v.viewport.isFitted && v.viewport.content == CGSize(width: 1920, height: 1200))

        d.log = ""
        await touch(v, [middle])
        expect(d.log, "press0@960,600 release0@960,600", "tap")

        d.log = ""
        await touch(v, [middle], hold: 0.7)
        expect(d.log, "press1@960,600 release1@960,600", "hold")

        d.log = ""
        await touch(v, [off(-20, 0), off(20, 0)])
        expect(d.log, "press1@960,600 release1@960,600", "two-finger tap")

        d.log = ""
        await touch(v, [middle], to: [off(100, 0)], hold: 0.7)
        let x = Int(960 + 100 / v.viewport.scale)
        check("hold and drag: \(d.log)", d.log.hasPrefix(" press0@960,") && d.log.contains("@\(x)"))

        d.log = ""
        await touch(v, [off(-20, 0), off(20, 0)], to: [off(-20, 120), off(20, 120)])
        check("two-finger scroll: \(d.log)", d.log.contains("scroll:") && !d.log.contains("scroll:-") && !d.log.contains("press"))
        await pause(1.5)

        d.log = ""
        await touch(v, [off(-50, 0), off(50, 0)], to: [off(-200, 0), off(200, 0)])
        check("pinch zooms in: \(v.viewport.scale / v.viewport.fitScale)", abs(v.viewport.scale / v.viewport.fitScale - 4) < 0.1 || v.viewport.scale == 4)
        check("pinch sends nothing: \(d.log)", d.log.isEmpty)
        let before = v.viewport.origin
        await touch(v, [middle], to: [off(-80, -40)])
        await pause(1.5)
        check("one finger pans", v.viewport.origin.x < before.x - 60 && d.log.isEmpty)
        v.zoomToFit()
        await pause(1)
        check("back to fit: \(v.viewport.scale)", v.viewport.scale == v.viewport.fitScale)
        v.zoomToActualSize()
        await touch(v, [middle])
        check("a touch finishes a zoom", v.viewport.scale == v.viewport.actualScale)
        v.zoomToFit(animated: false)

        c.pointerMode = .trackpad
        await pause(0.2)
        c.movePointer(to: CGPoint(x: 500, y: 500))
        d.log = ""
        await touch(v, [middle])
        expect(d.log, "press0@500,500 release0@500,500", "trackpad tap")
        await touch(v, [middle], to: [off(60, 0)])
        check("trackpad moves the pointer: \(c.pointer)", c.pointer.x > 560 && abs(c.pointer.y - 500) < 1)
        c.pointerMode = .touch
        await pause(0.2)

        d.log = ""
        await touch(v, [middle], to: [off(50, 0)], type: .pencil)
        check("Pencil drags at once: \(d.log)", d.log.hasPrefix(" press0@960,") && d.log.contains("release0@"))
        d.log = ""
        await touch(v, [middle], type: .indirectPointer, buttons: .secondary)
        expect(d.log, "press1@960,600 release1@960,600", "mouse right button")
        d.log = ""
        await touch(v, [middle], type: .indirectPointer, buttons: .button(3))
        expect(d.log, "press2@960,600 release2@960,600", "mouse middle button")

        // Real keys.
        d.log = ""
        let command = press(.keyboardLeftGUI, "", .command), letter = press(.keyboardC, "c", .command)
        v.pressesBegan([command], with: nil)
        v.pressesBegan([letter], with: nil)
        v.pressesEnded([letter], with: nil)
        v.pressesEnded([command], with: nil)
        expect(d.log, "down:e3 down:6 up:6 up:e3", "Command C")
        d.log = ""
        let arrow = press(.keyboardUpArrow, "UIKeyInputUpArrow", [])
        v.pressesBegan([arrow], with: nil)
        await pause(0.8)
        check("a held key repeats: \(d.log)", d.log.components(separatedBy: "repeat:52").count > 4)
        d.log = ""
        v.resignFirstResponder()
        expect(d.log, "up:52", "losing the keyboard lets go")
        v.becomeFirstResponder()

        d.log = ""
        v.pressesBegan([press(.keyboardLeftShift, "", .shift)], with: nil)
        NotificationCenter.default.post(name: UIApplication.didEnterBackgroundNotification, object: UIApplication.shared)
        expect(d.log, "down:e1 up:e1", "going to the background lets go")

        d.log = ""
        v.pressesBegan([press(.keyboardA, "a", [])], with: nil)
        c.suspend()
        await touch(v, [middle])
        v.insertText("x")
        expect(d.log, "down:4 up:4", "locking lets go and stops input")
        await pause(0.3)
        check("locked: gave up the keyboard", !v.isFirstResponder)
        c.resume()
        await pause(0.3)
        v.becomeFirstResponder()

        d.log = ""
        v.insertText("h")
        v.insertText("\n")
        v.deleteBackward()
        expect(d.log, "text:h down:28 up:28 down:2a up:2a", "on-screen keyboard")
    }

    private static func terminal(_ v: TerminalView, _ s: FakeShell) async {
        let c = s.controller
        check("size arrived: \(s.log)", s.log.contains("size:"))
        s.log = ""
        v.insertText("echo hi")
        v.insertText("\n")
        await pause(0.3)
        check("typing: \(s.log)", s.log.contains("text:echo hi down:28"))
        check("the answer shows", (v.accessibilityValue ?? "").contains("you typed: echo hi"))
        s.log = ""
        let k = press(.keyboardC, "\u{3}", .control)
        v.pressesBegan([k], with: nil)
        v.pressesEnded([k], with: nil)
        check("Control C: \(s.log)", s.log.contains("down:6 up:6"))

        await touch(v, [CGPoint(x: 200, y: 100)], to: [CGPoint(x: 200, y: 400)])
        await pause(1.5)
        check("scrolls back", (v.accessibilityValue ?? "").contains("older line"))

        // The first word on a visible line of history: "older".
        await touch(v, [CGPoint(x: 20, y: 40)], hold: 0.7)
        check("copy is offered", v.canPerformAction(#selector(UIResponderStandardEditActions.copy(_:)), withSender: nil))
        v.copy(nil)
        // Not read back: reading the clipboard would ask for permission.
        check("something was copied", UIPasteboard.general.hasStrings)

        let old = c.terminalTextSize
        await touch(v, [CGPoint(x: 300, y: 300), CGPoint(x: 400, y: 300)], to: [CGPoint(x: 250, y: 300), CGPoint(x: 450, y: 300)])
        check("pinch makes text bigger: \(c.terminalTextSize)", c.terminalTextSize > old + 5)
        s.log = ""
        v.usualText()
        await pause(0.5)
        check("back to the usual size: \(s.log)", c.terminalTextSize == 14)
    }

    // MARK: For screenshots

    static func zoom(_ factor: CGFloat) { find(PictureView.self)?.zoom(by: factor) }

    static func select() async {
        guard let v = find(TerminalView.self) else { return }
        await touch(v, [CGPoint(x: 60, y: 316)], to: [CGPoint(x: 330, y: 334)], hold: 0.7)
    }

    // MARK: Made-up events

    private final class FakeTouch: UITouch {
        var at = CGPoint.zero, time = 0.0, kind = UITouch.TouchType.direct
        override var type: UITouch.TouchType { kind }
        override var timestamp: TimeInterval { time }
        override var tapCount: Int { 1 }
        override func location(in view: UIView?) -> CGPoint { at }
        override func preciseLocation(in view: UIView?) -> CGPoint { at }
    }

    private final class FakeEvent: UIEvent {
        var mask = UIEvent.ButtonMask.primary
        override var buttonMask: UIEvent.ButtonMask { mask }
        override var modifierFlags: UIKeyModifierFlags { [] }
    }

    private final class FakeKey: UIKey {
        var code = UIKeyboardHIDUsage.keyboardA, typed = "", flags: UIKeyModifierFlags = []
        override var keyCode: UIKeyboardHIDUsage { code }
        override var characters: String { typed }
        override var charactersIgnoringModifiers: String { typed }
        override var modifierFlags: UIKeyModifierFlags { flags }
    }

    private final class FakePress: UIPress {
        var made: UIKey?
        override var key: UIKey? { made }
    }

    private static func press(_ code: UIKeyboardHIDUsage, _ typed: String, _ flags: UIKeyModifierFlags) -> UIPress {
        let k = FakeKey(), p = FakePress()
        (k.code, k.typed, k.flags) = (code, typed, flags)
        p.made = k
        return p
    }

    private static func touch(
        _ v: UIView, _ from: [CGPoint], to: [CGPoint]? = nil, hold: TimeInterval = 0.05,
        type: UITouch.TouchType = .direct, buttons: UIEvent.ButtonMask = .primary
    ) async {
        let event = FakeEvent()
        event.mask = buttons
        let touches = from.map { p in
            let t = FakeTouch()
            (t.at, t.kind) = (p, type)
            return t
        }
        func stamp() { for t in touches { t.time = ProcessInfo.processInfo.systemUptime } }
        stamp()
        v.touchesBegan(Set(touches), with: event)
        await pause(hold)
        if let to {
            for i in 1...12 {
                for (n, t) in touches.enumerated() {
                    let f = CGFloat(i) / 12
                    t.at = CGPoint(x: from[n].x + (to[n].x - from[n].x) * f, y: from[n].y + (to[n].y - from[n].y) * f)
                }
                stamp()
                v.touchesMoved(Set(touches), with: event)
                await pause(0.016)
            }
        }
        stamp()
        v.touchesEnded(Set(touches), with: event)
    }

    // MARK: Helpers

    private static func pause(_ s: TimeInterval) async { try? await Task.sleep(for: .seconds(s)) }

    private static func find<T: UIView>(_ type: T.Type) -> T? {
        func search(_ v: UIView) -> T? { v as? T ?? v.subviews.lazy.compactMap(search).first }
        return UIApplication.shared.connectedScenes.compactMap { ($0 as? UIWindowScene)?.keyWindow }.lazy.compactMap(search).first
    }

    private static func expect(_ got: String, _ want: String, _ name: String) {
        // Rounding to whole screen pixels can move a click by one remote pixel.
        let near = got.trimmingCharacters(in: .whitespaces)
            .replacing("@959,", with: "@960,").replacing(",599", with: ",600").replacing(",601", with: ",600")
        check("\(name): \(got)", near == want)
    }

    private static func check(_ name: String, _ ok: Bool) {
        checks += 1
        if ok { print("  ok   \(name)") } else { fail(name) }
    }

    private static func fail(_ name: String) {
        failures += 1
        print("  FAIL \(name)")
    }
}
