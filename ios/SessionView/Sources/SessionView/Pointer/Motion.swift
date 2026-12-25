import CoreGraphics
import Foundation

/// The slowing slide after a finger lifts.
public struct Glide: Equatable, Sendable {
    public private(set) var velocity: CGVector
    /// How much speed is left after a second, on the usual iPad scrolling curve.
    private static let keptPerSecond: CGFloat = 0.135
    private static let slowest: CGFloat = 12

    /// Nil if the finger was barely moving.
    public init?(velocity: CGVector) {
        guard hypot(velocity.dx, velocity.dy) > 80 else { return nil }
        self.velocity = velocity
    }

    /// The distance for this frame, or nil once it has stopped.
    public mutating func step(_ dt: TimeInterval) -> CGVector? {
        guard hypot(velocity.dx, velocity.dy) > Self.slowest else { return nil }
        let kept = pow(Self.keptPerSecond, CGFloat(dt))
        // The exact distance under the curve, so it's the same at 60 and 120 Hz.
        let seconds = (kept - 1) / log(Self.keptPerSecond)
        let move = CGVector(dx: velocity.dx * seconds, dy: velocity.dy * seconds)
        velocity = CGVector(dx: velocity.dx * kept, dy: velocity.dy * kept)
        return move
    }
}

/// Turns exact scrolling distances into whole wheel clicks, keeping the remainder.
public struct WheelSteps: Equatable, Sendable {
    /// Points per wheel click.
    public var pointsPerStep: CGFloat
    private var restX: CGFloat = 0
    private var restY: CGFloat = 0

    public init(pointsPerStep: CGFloat = 24) { self.pointsPerStep = pointsPerStep }

    /// `atLeastOne` is for a real wheel, where every notch has to count.
    public mutating func add(_ delta: CGVector, atLeastOne: Bool = false) -> ScrollAmount {
        func axis(_ d: CGFloat, _ rest: inout CGFloat) -> Int {
            guard d.isFinite else { return 0 }
            if atLeastOne, d != 0 {
                rest = 0
                let n = Int((d / pointsPerStep).rounded())
                return n != 0 ? n : (d > 0 ? 1 : -1)
            }
            // Turning round starts afresh.
            if d * rest < 0 { rest = 0 }
            rest += d
            let n = Int(rest / pointsPerStep)
            rest -= CGFloat(n) * pointsPerStep
            return n
        }
        let x = axis(delta.dx, &restX), y = axis(delta.dy, &restY)
        return ScrollAmount(x: delta.dx, y: delta.dy, stepsX: x, stepsY: y)
    }

    public mutating func reset() {
        restX = 0
        restY = 0
    }
}
