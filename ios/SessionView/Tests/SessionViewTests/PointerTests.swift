import CoreGraphics
import Foundation
import Testing
#if canImport(UIKit)
import UIKit
#endif
@testable import SessionView

private typealias Action = TouchEngine.Action

private func p(_ x: CGFloat, _ y: CGFloat) -> CGPoint { CGPoint(x: x, y: y) }

@Suite struct TouchTests {
    private func engine(_ mode: PointerMode = .touch, canPan: Bool = false) -> TouchEngine {
        var e = TouchEngine()
        e.mode = mode
        e.canPan = canPan
        return e
    }

    /// Moves two fingers together, in one event as UIKit does.
    private func move(_ e: inout TouchEngine, _ a: CGPoint, _ b: CGPoint, _ t: TimeInterval) -> [Action] {
        e.moved([(1, a), (2, b)], time: t)
    }

    @Test func tapClicksAtOnce() {
        var e = engine()
        #expect(e.began(1, at: p(10, 20), time: 0).isEmpty)
        #expect(e.ended(1, at: p(12, 21), time: 0.1) == [.click(.left, .point(p(10, 20)))])
        #expect(!e.isActive)
    }

    @Test func doubleTapLandsOnOneSpot() {
        var e = engine()
        _ = e.began(1, at: p(100, 100), time: 0)
        _ = e.ended(1, at: p(100, 100), time: 0.05)
        _ = e.began(2, at: p(110, 95), time: 0.2)
        #expect(e.ended(2, at: p(110, 95), time: 0.25) == [.click(.left, .point(p(100, 100)))])
        // Later or further away is a new click.
        _ = e.began(3, at: p(110, 95), time: 2)
        #expect(e.ended(3, at: p(110, 95), time: 2.05) == [.click(.left, .point(p(110, 95)))])
        _ = e.began(4, at: p(200, 95), time: 2.2)
        #expect(e.ended(4, at: p(200, 95), time: 2.25) == [.click(.left, .point(p(200, 95)))])
    }

    @Test func holdIsRightClick() throws {
        var e = engine()
        _ = e.began(1, at: p(5, 5), time: 1)
        #expect(e.deadline == 1.45)
        #expect(e.tick(at: 1.2).isEmpty)
        #expect(e.tick(at: 1.45) == [.held(p(5, 5))])
        #expect(e.deadline == nil)
        #expect(e.ended(1, at: p(6, 5), time: 2) == [.click(.right, .point(p(5, 5)))])
    }

    @Test func holdThenMoveDrags() {
        var e = engine()
        _ = e.began(1, at: p(5, 5), time: 0)
        _ = e.tick(at: 0.5)
        #expect(e.moved([(1, p(30, 5))], time: 0.6) == [.press(.point(p(5, 5))), .drag(p(30, 5))])
        #expect(e.moved([(1, p(40, 5))], time: 0.7) == [.drag(p(40, 5))])
        #expect(e.ended(1, at: p(40, 5), time: 0.8) == [.drop])
    }

    @Test func aLateTimerStillCounts() {
        var e = engine()
        _ = e.began(1, at: p(5, 5), time: 0)
        #expect(e.moved([(1, p(30, 5))], time: 0.6) == [.held(p(5, 5)), .press(.point(p(5, 5))), .drag(p(30, 5))])
    }

    @Test func cancelDropsADrag() {
        var e = engine()
        _ = e.began(1, at: p(5, 5), time: 0)
        _ = e.tick(at: 0.5)
        _ = e.moved([(1, p(30, 5))], time: 0.6)
        #expect(e.cancel() == [.drop])
        #expect(e.cancel().isEmpty)
        #expect(e.ended(1, at: p(30, 5), time: 0.7).isEmpty)
    }

    @Test func anExtraFingerDoesNotEndADrag() {
        var e = engine()
        _ = e.began(1, at: p(5, 5), time: 0)
        _ = e.tick(at: 0.5)
        _ = e.moved([(1, p(30, 5))], time: 0.6)
        _ = e.began(2, at: p(300, 300), time: 0.7)
        #expect(e.ended(2, at: p(300, 300), time: 0.8).isEmpty)
        #expect(e.moved([(1, p(50, 5))], time: 0.9) == [.drag(p(50, 5))])
        #expect(e.ended(1, at: p(50, 5), time: 1) == [.drop])
    }

    @Test func twoFingerTapIsRightClick() {
        var e = engine()
        _ = e.began(1, at: p(100, 100), time: 0)
        _ = e.began(2, at: p(140, 100), time: 0.03)
        #expect(e.ended(1, at: p(100, 100), time: 0.1) == [.click(.right, .point(p(120, 100)))])
        #expect(e.ended(2, at: p(140, 100), time: 0.12).isEmpty)
        // Resting two fingers does nothing.
        _ = e.began(1, at: p(100, 100), time: 1)
        _ = e.began(2, at: p(140, 100), time: 1)
        #expect(e.ended(1, at: p(100, 100), time: 2).isEmpty)
        #expect(e.ended(2, at: p(140, 100), time: 2).isEmpty)
    }

    @Test func threeFingerTapIsMiddleClick() {
        var e = engine()
        for (i, x) in [0, 30, 60].enumerated() { _ = e.began(i, at: p(CGFloat(x), 0), time: 0) }
        #expect(e.ended(0, at: p(0, 0), time: 0.1) == [.click(.middle, .point(p(30, 0)))])
        #expect(e.ended(1, at: p(30, 0), time: 0.1).isEmpty)
        #expect(e.ended(2, at: p(60, 0), time: 0.1).isEmpty)
    }

    @Test func twoFingersScroll() {
        var e = engine()
        _ = e.began(1, at: p(100, 100), time: 0)
        _ = e.began(2, at: p(140, 100), time: 0)
        #expect(move(&e, p(100, 104), p(140, 104), 0.02).isEmpty)
        #expect(move(&e, p(100, 112), p(140, 112), 0.04) == [.scroll(CGVector(dx: 0, dy: 8), .point(p(120, 112)))])
        // Once scrolling, spreading the fingers doesn't turn it into a zoom.
        #expect(move(&e, p(60, 120), p(180, 120), 0.06) == [.scroll(CGVector(dx: 0, dy: 8), .point(p(120, 120)))])
        let end = e.ended(1, at: p(60, 120), time: 0.07)
        guard case .scrollEnded(let v, .point(p(120, 120)))? = end.last else { Issue.record("no end: \(end)"); return }
        #expect(abs(v.dy - 400) < 1)
        #expect(e.ended(2, at: p(180, 120), time: 0.08).isEmpty)
    }

    @Test func pinchZooms() {
        var e = engine()
        _ = e.began(1, at: p(100, 100), time: 0)
        _ = e.began(2, at: p(200, 100), time: 0)
        #expect(move(&e, p(90, 100), p(210, 100), 0.02) == [.zoom(1.2, around: p(150, 100), moved: .zero)])
        #expect(move(&e, p(100, 110), p(220, 110), 0.04) == [.zoom(1, around: p(160, 110), moved: CGVector(dx: 10, dy: 10))])
        #expect(e.ended(1, at: p(100, 110), time: 0.05).isEmpty)
        // The finger that is left doesn't move anything.
        #expect(e.moved([(2, p(300, 300))], time: 0.06).isEmpty)
    }

    @Test func oneFingerPansOnlyWhenZoomedIn() {
        var e = engine(canPan: true)
        _ = e.began(1, at: p(0, 0), time: 0)
        #expect(e.moved([(1, p(10, 0))], time: 0.02) == [.pan(CGVector(dx: 10, dy: 0))])
        #expect(e.ended(1, at: p(10, 0), time: 0.5) == [.panEnded(.zero)])

        e = engine(canPan: false)
        _ = e.began(1, at: p(0, 0), time: 0)
        #expect(e.moved([(1, p(10, 0))], time: 0.02) == [.hover(p(10, 0))])
        #expect(e.ended(1, at: p(10, 0), time: 0.03).isEmpty)
    }

    @Test func trackpadModeUsesThePointer() {
        var e = engine(.trackpad)
        _ = e.began(1, at: p(300, 300), time: 0)
        #expect(e.ended(1, at: p(300, 300), time: 0.1) == [.click(.left, .pointer)])

        _ = e.began(1, at: p(0, 0), time: 1)
        // Slow movement is exact.
        #expect(e.moved([(1, p(9, 0))], time: 1.1) == [.nudge(CGVector(dx: 9, dy: 0))])
        #expect(e.ended(1, at: p(9, 0), time: 1.2).isEmpty)

        _ = e.began(1, at: p(0, 0), time: 2)
        #expect(e.tick(at: 2.5) == [.held(p(0, 0))])
        #expect(e.moved([(1, p(6, 8))], time: 2.6) == [.press(.pointer), .nudge(CGVector(dx: 6, dy: 8))])
        #expect(e.ended(1, at: p(6, 8), time: 2.7) == [.drop])

        _ = e.began(1, at: p(0, 0), time: 3)
        _ = e.began(2, at: p(40, 0), time: 3)
        #expect(e.ended(1, at: p(0, 0), time: 3.1) == [.click(.right, .pointer)])
    }

    @Test func trackpadModeSpeedsUp() throws {
        var e = engine(.trackpad)
        _ = e.began(1, at: p(0, 0), time: 0)
        var last: Action?
        for i in 1...6 { last = e.moved([(1, p(CGFloat(i) * 20, 0))], time: Double(i) * 0.01).last }
        guard case .nudge(let d)? = last else { Issue.record("no movement"); return }
        #expect(d.dx > 40 && d.dx <= 60)
    }
}

@Suite struct ViewportTests {
    private func viewport(_ content: CGSize, _ view: CGSize) -> Viewport {
        var v = Viewport()
        v.setContent(content)
        v.setView(view, fitArea: view, displayScale: 2)
        return v
    }

    @Test func fitsAndCentres() {
        let v = viewport(CGSize(width: 2000, height: 1000), CGSize(width: 1000, height: 800))
        #expect(v.scale == 0.5)
        #expect(v.frame == CGRect(x: 0, y: 150, width: 1000, height: 500))
        #expect(v.remotePoint(at: p(500, 400)) == p(1000, 500))
        #expect(v.viewPoint(for: p(1000, 500)) == p(500, 400))
        // Outside the picture counts as its edge.
        #expect(v.remotePoint(at: p(-50, 0)) == p(0, 0))
        #expect(v.remotePoint(at: p(5000, 5000)) == p(1999, 999))
        #expect(!v.canPan && v.isFitted)
    }

    @Test func zoomKeepsTheSpotUnderTheFingers() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        let anchor = p(300, 200), before = v.remotePoint(at: anchor)
        for _ in 0..<5 { v.zoom(by: 1.3, around: anchor) }
        let after = v.remotePoint(at: anchor)
        #expect(abs(before.x - after.x) < 1 && abs(before.y - after.y) < 1)
        #expect(!v.isFitted && v.canPan)
    }

    @Test func zoomHasLimits() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        v.zoom(by: 1000, around: p(0, 0))
        #expect(v.scale == 4)
        v.zoom(by: 0.00001, around: p(0, 0))
        #expect(v.scale == 0.5 && v.isFitted && v.origin == .zero)
        let same = v
        for bad in [CGFloat.nan, .infinity, 0, -1] { v.zoom(by: bad, around: .zero) }
        #expect(v == same)
    }

    @Test func panStopsAtTheEdges() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        v.zoom(to: 1, around: p(0, 0))
        #expect(v.pan(by: CGVector(dx: -300, dy: 50)) == CGVector(dx: -300, dy: 0))
        #expect(v.pan(by: CGVector(dx: -5000, dy: 0)) == CGVector(dx: -700, dy: 0))
        #expect(v.remotePoint(at: p(1000, 0)).x == 1999)
    }

    @Test func revealBringsAPointIntoView() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        v.zoom(to: 1, around: p(0, 0))
        v.reveal(p(1500, 100), margin: 40)
        #expect(v.viewPoint(for: p(1500, 100)) == p(960, 100))
        let still = v
        v.reveal(p(1400, 100), margin: 40)
        #expect(v == still)
    }

    @Test func theKeyboardDoesNotShrinkThePicture() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        v.setView(CGSize(width: 1000, height: 350), fitArea: CGSize(width: 1000, height: 750), displayScale: 2)
        #expect(v.scale == 0.5 && v.canPan)
        v.reveal(p(1000, 1400))
        #expect(v.viewPoint(for: p(1000, 1400)).y <= 350)
        // But you can still zoom out to see all of it.
        v.zoom(by: 0.01, around: .zero)
        #expect(v.frame.height <= 350.001)
        v.setView(CGSize(width: 1000, height: 750), fitArea: CGSize(width: 1000, height: 750), displayScale: 2)
        // And it's back to normal once the keyboard closes.
        #expect(v.isFitted && v.scale == 0.5)
    }

    @Test func turningTheIPadKeepsTheSpot() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        v.zoom(to: 2, around: p(500, 375))
        let middle = v.remotePoint(at: p(500, 375))
        v.setView(CGSize(width: 750, height: 1000), fitArea: CGSize(width: 750, height: 1000), displayScale: 2)
        let now = v.remotePoint(at: p(375, 500))
        #expect(abs(now.x - middle.x) < 1 && abs(now.y - middle.y) < 1)
    }

    @Test func aNewDesktopSizeFitsAgain() {
        var v = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        v.zoom(to: 2, around: .zero)
        v.setContent(CGSize(width: 1000, height: 750))
        #expect(v.isFitted && v.scale == 1)
        v.setContent(.zero)
        #expect(!v.isReady)
    }

    @Test func animationEndsExactly() {
        let a = viewport(CGSize(width: 2000, height: 1500), CGSize(width: 1000, height: 750))
        var b = a
        b.zoom(to: 2, around: p(100, 100))
        #expect(Viewport.between(a, b, 1) == b)
        #expect(Viewport.between(a, b, 0).origin == a.origin)
        #expect(abs(Viewport.between(a, b, 0.5).scale - 1) < 0.0001)
    }
}

@Suite struct MotionTests {
    @Test func glideIsTheSameAtAnyFrameRate() {
        func distance(_ hz: Double) -> CGFloat {
            var g = Glide(velocity: CGVector(dx: 0, dy: 1000))!, sum: CGFloat = 0
            while let d = g.step(1 / hz) { sum += d.dy }
            return sum
        }
        #expect(abs(distance(60) - distance(120)) < 2)
        #expect(Glide(velocity: CGVector(dx: 10, dy: 10)) == nil)
    }

    @Test func wheelStepsAddUp() {
        var w = WheelSteps(pointsPerStep: 10)
        #expect(w.add(CGVector(dx: 0, dy: 6)).stepsY == 0)
        #expect(w.add(CGVector(dx: 0, dy: 6)).stepsY == 1)
        #expect(w.add(CGVector(dx: 0, dy: 28)).stepsY == 3)
        // Turning round doesn't have to undo what was saved up.
        #expect(w.add(CGVector(dx: 0, dy: 5)).stepsY == 0)
        #expect(w.add(CGVector(dx: 0, dy: -10)).stepsY == -1)
        #expect(w.add(CGVector(dx: 0, dy: -1), atLeastOne: true).stepsY == -1)
        #expect(w.add(CGVector(dx: 31, dy: 0), atLeastOne: true).stepsX == 3)
    }
}

@MainActor
final class Recorder: SessionLink {
    var log: [String] = []
    func pointer(_ e: PointerEvent) {
        let at = "\(Int(e.position.x)),\(Int(e.position.y))"
        switch e.action {
        case .move: log.append("move \(at)")
        case .down(let b): log.append("down\(b.rawValue) \(at)")
        case .up(let b): log.append("up\(b.rawValue) \(at)")
        case .scroll(let s): log.append("scroll \(s.stepsY)")
        }
    }
    func key(_ e: KeyEvent) { log.append("\(e.phase) \(String(e.key.rawValue, radix: 16))") }
    func text(_ t: String) { log.append("text \(t)") }
}

@MainActor
@Suite struct ControllerTests {
#if canImport(UIKit)
    @Test func aQuestionGetsTheKeyboard() {
        let r = Recorder(), c = SessionController(link: r)
        let window = UIWindow(frame: CGRect(x: 0, y: 0, width: 200, height: 200)), v = KeyInputView(controller: c)
        window.addSubview(v)
        window.isHidden = false
        c.press(.leftShift, from: .hardware)
        r.log = []
        c.isAsking = true
        v.settingsChanged()
        #expect(r.log == ["up e1"] && !v.canBecomeFirstResponder && !v.isFirstResponder)
        c.isAsking = false
        v.settingsChanged()
        #expect(v.canBecomeFirstResponder)
    }
#endif

    @Test func suspendLetsGoAndIgnoresInput() {
        let r = Recorder(), c = SessionController(link: r)
        c.movePointer(to: p(3, 4))
        c.press(.left)
        c.press(.leftShift, from: .hardware)
        c.press(.a, from: .hardware)
        r.log = []
        c.suspend()
        #expect(r.log == ["up0 3,4", "up 4", "up e1"])
        c.type("secret")
        c.press(.a, from: .hardware)
        c.click(.left)
        c.movePointer(to: p(9, 9))
        c.scroll(by: CGVector(dx: 0, dy: 100))
        c.paste("x")
        c.tapModifier(.command)
        #expect(r.log.count == 3 && c.heldKeys.isEmpty && c.modifiers.isEmpty)
        c.resume()
        c.type("ok")
        #expect(r.log.last == "text ok")
    }

    @Test func commandClickFromTheBar() {
        let r = Recorder(), c = SessionController(link: r)
        c.tapModifier(.command)
        c.click(.left)
        #expect(r.log == ["down e3", "down0 0,0", "up0 0,0", "up e3"])
        #expect(c.modifiers.isEmpty)
    }

    @Test func buttonsFollowTheMouse() {
        let r = Recorder(), c = SessionController(link: r)
        c.setButtons([.left])
        c.setButtons([.left, .middle])
        c.setButtons([.back])
        #expect(r.log == ["down0 0,0", "down2 0,0", "up0 0,0", "up2 0,0", "down3 0,0"])
    }

    @Test func heldKeysRepeatByThemselves() async throws {
        let r = Recorder(), c = SessionController(link: r)
        c.press(.up, from: .bar)
        try await Task.sleep(for: .seconds(1))
        c.releaseEverything()
        let n = r.log.count
        #expect(n > 5 && r.log[1] == "repeat 52" && r.log.last == "up 52")
        try await Task.sleep(for: .seconds(0.3))
        #expect(r.log.count == n)
    }
}
