import CoreGraphics
import Foundation

public enum PointerMode: CaseIterable, Hashable, Sendable {
    /// The pointer goes where the finger touches.
    case touch
    /// The screen works like a trackpad: fingers move a pointer that stays put.
    case trackpad
}

/// Turns fingers into clicks, drags, scrolling and zooming. It knows nothing about
/// UIKit: touches with a time go in, actions come out. A tap clicks at once, without
/// waiting to see whether a second tap follows.
public struct TouchEngine: Sendable {
    public typealias ID = Int

    /// Where something happens: at a point in the view, or wherever the pointer is.
    public enum Place: Equatable, Sendable {
        case point(CGPoint)
        case pointer
    }

    public enum Action: Equatable, Sendable {
        case click(PointerButton, Place)
        /// A held finger started to move: press the left button, then `drag` until `drop`.
        case press(Place)
        case drag(CGPoint)
        case drop
        /// Move the pointer without a button.
        case hover(CGPoint)
        /// Trackpad mode: move the pointer by this much, already sped up.
        case nudge(CGVector)
        /// Slide the picture.
        case pan(CGVector)
        case panEnded(CGVector)
        case scroll(CGVector, Place)
        case scrollEnded(CGVector, Place)
        case zoom(CGFloat, around: CGPoint, moved: CGVector)
        /// The finger has been held long enough for a right click or a drag.
        case held(CGPoint)
    }

    public struct Settings: Sendable {
        /// How far a finger may wander and still be a tap.
        public var slop: CGFloat = 8
        /// The same once it's being held, before a drag starts.
        public var holdSlop: CGFloat = 5
        public var holdTime: TimeInterval = 0.45
        public var doubleTapTime: TimeInterval = 0.35
        /// A second tap this close lands exactly on the first, so the remote computer
        /// sees a double-click.
        public var doubleTapDistance: CGFloat = 28
        /// The longest two-finger or three-finger tap.
        public var multiTapTime: TimeInterval = 0.35
        /// How far two fingers move apart before it's a zoom.
        public var pinchSlop: CGFloat = 14
        public init() {}
    }

    private enum State {
        case idle
        /// One finger down, not moving yet.
        case waiting(start: CGPoint, since: TimeInterval)
        case holding(start: CGPoint)
        case dragging
        case panning
        case hovering
        case nudging
        /// Two fingers down, not yet clear what for.
        case pair(center: CGPoint, spread: CGFloat, since: TimeInterval)
        case scrolling
        case zooming
        /// Three fingers down for a middle click.
        case triple(center: CGPoint, since: TimeInterval)
        /// Finished; waiting for every finger to lift.
        case spent
    }

    public var mode: PointerMode = .touch
    /// One finger slides the picture instead of moving the pointer.
    public var canPan = false
    public var settings = Settings()

    private var state = State.idle
    private var fingers: [(id: ID, at: CGPoint)] = []
    private var lastTap: (at: CGPoint, time: TimeInterval)?
    private var trail: [(at: CGPoint, time: TimeInterval)] = []

    public init() {}

    public var isActive: Bool { !fingers.isEmpty }
    public var isDragging: Bool { if case .dragging = state { true } else { false } }

    /// When `tick` has to be called for a held finger, if one is waiting.
    public var deadline: TimeInterval? {
        if case .waiting(_, let since) = state { since + settings.holdTime } else { nil }
    }

    // MARK: Input

    public mutating func began(_ id: ID, at p: CGPoint, time: TimeInterval) -> [Action] {
        guard !fingers.contains(where: { $0.id == id }) else { return [] }
        fingers.append((id, p))
        switch state {
        case .idle:
            state = .waiting(start: p, since: time)
            trail = [(p, time)]
        case .waiting(_, let since), .pair(_, _, let since):
            if fingers.count == 2 {
                state = .pair(center: center, spread: spread, since: since)
            } else {
                state = .triple(center: center, since: since)
            }
        case .panning, .hovering, .nudging:
            // A second finger joining late still means scroll or zoom.
            if fingers.count == 2 {
                state = .pair(center: center, spread: spread, since: -.infinity)
            }
        case .triple:
            state = .spent
        case .holding, .dragging, .scrolling, .zooming, .spent:
            break
        }
        return []
    }

    /// All fingers that moved in one event go in together, so two fingers don't look
    /// like they take turns.
    public mutating func moved(_ moves: [(id: ID, at: CGPoint)], time: TimeInterval) -> [Action] {
        let before = (first: fingers.first?.at, center: center, spread: spread)
        for m in moves {
            if let i = fingers.firstIndex(where: { $0.id == m.id }) { fingers[i].at = m.at }
        }
        guard let first = fingers.first?.at, let oldFirst = before.first else { return [] }
        let step = CGVector(dx: first.x - oldFirst.x, dy: first.y - oldFirst.y)
        let centerStep = CGVector(dx: center.x - before.center.x, dy: center.y - before.center.y)

        switch state {
        case .waiting(let start, let since):
            if time - since >= settings.holdTime {
                state = .holding(start: start)
                return [.held(start)] + moved([], time: time)
            }
            guard distance(first, start) > settings.slop else { return [] }
            lastTap = nil
            track(first, time)
            if mode == .trackpad {
                state = .nudging
                return [.nudge(speedUp(step, time))]
            }
            state = canPan ? .panning : .hovering
            return [canPan ? .pan(step) : .hover(first)]
        case .holding(let start):
            guard distance(first, start) > settings.holdSlop else { return [] }
            state = .dragging
            if mode == .trackpad {
                return [.press(.pointer), .nudge(CGVector(dx: first.x - start.x, dy: first.y - start.y))]
            }
            return [.press(.point(start)), .drag(first)]
        case .dragging:
            guard step != .zero else { return [] }
            track(first, time)
            return [mode == .trackpad ? .nudge(speedUp(step, time)) : .drag(first)]
        case .panning:
            track(first, time)
            return step == .zero ? [] : [.pan(step)]
        case .hovering:
            return step == .zero ? [] : [.hover(first)]
        case .nudging:
            guard step != .zero else { return [] }
            track(first, time)
            return [.nudge(speedUp(step, time))]
        case .pair(let start, let startSpread, _):
            if abs(spread - startSpread) > settings.pinchSlop, startSpread > 0 {
                state = .zooming
                return [.zoom(ratio(before.spread), around: center, moved: centerStep)]
            }
            guard distance(center, start) > settings.slop else { return [] }
            state = .scrolling
            trail = []
            track(center, time)
            return [.scroll(centerStep, scrollPlace)]
        case .scrolling:
            track(center, time)
            return centerStep == .zero ? [] : [.scroll(centerStep, scrollPlace)]
        case .zooming:
            guard spread != before.spread || centerStep != .zero else { return [] }
            return [.zoom(ratio(before.spread), around: center, moved: centerStep)]
        case .triple(let start, _):
            if distance(center, start) > settings.slop * 2 { state = .triple(center: start, since: -.infinity) }
            return []
        case .idle, .spent:
            return []
        }
    }

    public mutating func ended(_ id: ID, at p: CGPoint, time: TimeInterval) -> [Action] {
        guard fingers.contains(where: { $0.id == id }) else { return [] }
        var out = moved([(id, p)], time: time)
        let place = scrollPlace
        let wasFirst = fingers.first?.id == id
        fingers.removeAll { $0.id == id }

        switch state {
        case .waiting(let start, _):
            out.append(tap(at: start, time: time))
        case .holding(let start):
            out.append(.click(.right, mode == .trackpad ? .pointer : .point(start)))
        case .dragging:
            // Only the finger that drags can let go.
            if !wasFirst { return out }
            out.append(.drop)
        case .panning:
            out.append(.panEnded(velocity(at: time)))
        case .scrolling:
            out.append(.scrollEnded(velocity(at: time), place))
        case .pair(let center, _, let since):
            if time - since <= settings.multiTapTime {
                out.append(.click(.right, mode == .trackpad ? .pointer : .point(center)))
            }
        case .triple(let center, let since):
            if time - since <= settings.multiTapTime {
                out.append(.click(.middle, mode == .trackpad ? .pointer : .point(center)))
            }
        case .idle, .hovering, .nudging, .zooming, .spent:
            break
        }
        state = fingers.isEmpty ? .idle : .spent
        return out
    }

    /// The system took the touches away. Lets go of a drag and forgets the rest.
    public mutating func cancel() -> [Action] {
        defer {
            state = .idle
            fingers = []
            trail = []
            lastTap = nil
        }
        return isDragging ? [.drop] : []
    }

    /// Call at `deadline`.
    public mutating func tick(at time: TimeInterval) -> [Action] {
        guard case .waiting(let start, let since) = state, time - since >= settings.holdTime - 0.001 else { return [] }
        state = .holding(start: start)
        lastTap = nil
        return [.held(start)]
    }

    // MARK: Sums

    private var center: CGPoint {
        guard !fingers.isEmpty else { return .zero }
        let n = CGFloat(fingers.count)
        return CGPoint(x: fingers.reduce(0) { $0 + $1.at.x } / n, y: fingers.reduce(0) { $0 + $1.at.y } / n)
    }

    private var spread: CGFloat { fingers.count < 2 ? 0 : distance(fingers[0].at, fingers[1].at) }

    private var scrollPlace: Place { mode == .trackpad ? .pointer : .point(center) }

    private func distance(_ a: CGPoint, _ b: CGPoint) -> CGFloat { hypot(a.x - b.x, a.y - b.y) }

    private func ratio(_ before: CGFloat) -> CGFloat { before > 1 ? max(spread, 1) / before : 1 }

    private mutating func tap(at p: CGPoint, time: TimeInterval) -> Action {
        guard mode == .touch else { return .click(.left, .pointer) }
        if let last = lastTap, time - last.time <= settings.doubleTapTime,
           distance(last.at, p) <= settings.doubleTapDistance {
            lastTap = (last.at, time)
            return .click(.left, .point(last.at))
        }
        lastTap = (p, time)
        return .click(.left, .point(p))
    }

    private mutating func track(_ p: CGPoint, _ time: TimeInterval) {
        // Lifting a finger reports its last place again; that isn't slowing down.
        if trail.last?.at != p { trail.append((p, time)) }
        trail.removeAll { time - $0.time > 0.1 }
    }

    private func velocity(at time: TimeInterval) -> CGVector {
        guard let a = trail.first, let b = trail.last, b.time - a.time > 0.005, time - b.time < 0.05 else { return .zero }
        let dt = CGFloat(b.time - a.time)
        return CGVector(dx: (b.at.x - a.at.x) / dt, dy: (b.at.y - a.at.y) / dt)
    }

    /// Slow movement is exact, fast movement covers more ground.
    private func speedUp(_ d: CGVector, _ time: TimeInterval) -> CGVector {
        let v = velocity(at: time)
        let gain = 1 + min(max((hypot(v.dx, v.dy) - 150) / 500, 0), 2)
        return CGVector(dx: d.dx * gain, dy: d.dy * gain)
    }
}
