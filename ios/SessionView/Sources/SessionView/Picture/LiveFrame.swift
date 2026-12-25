import CoreGraphics
import CoreVideo
import Foundation
import Metal
import os

/// One picture of live video, still in the video decoder's own memory. The remote
/// screen comes in strips, from top to bottom, each a video frame of its own.
public struct LiveFrame: @unchecked Sendable {
    public struct Strip {
        public var y: Int
        /// Rows to show. The buffer may have more.
        public var rows: Int
        public var buffer: CVPixelBuffer
        public init(y: Int, rows: Int, buffer: CVPixelBuffer) {
            self.y = y
            self.rows = rows
            self.buffer = buffer
        }
    }

    public var width: Int
    public var height: Int
    public var strips: [Strip]
    /// When its last piece came in from the network, in `CACurrentMediaTime`.
    public var arrived: CFTimeInterval

    public init(width: Int, height: Int, strips: [Strip], arrived: CFTimeInterval) {
        self.width = width
        self.height = height
        self.strips = strips
        self.arrived = arrived
    }

    var isWhole: Bool {
        let largest = 1...SessionPicture.largestSide
        guard largest.contains(width), largest.contains(height) else { return false }
        var y = 0
        for s in strips {
            guard s.y == y, s.rows > 0, s.rows <= CVPixelBufferGetHeight(s.buffer), CVPixelBufferGetWidth(s.buffer) == width else { return false }
            y += s.rows
        }
        return y == height
    }
}

/// How well live video does: pictures shown, and how long each took from the network
/// to the display.
public final class LiveFigures: Sendable {
    private struct State {
        var shown = 0
        var delays: [Double] = []
        var last: CFTimeInterval = 0
    }
    private let state = OSAllocatedUnfairLock(initialState: State())

    public init() {}

    /// `at` is 0 when the system doesn't tell (as in the simulator); then it counts
    /// from when the graphics chip was done.
    func shown(_ arrived: CFTimeInterval, at: CFTimeInterval, now: CFTimeInterval) {
        state.withLock { s in
            // Zooming draws the same picture again.
            guard arrived != s.last else { return }
            s.last = arrived
            s.shown += 1
            if s.delays.count < 1000 { s.delays.append((at > 0 ? at : now) - arrived) }
        }
    }

    /// What happened since the last call: pictures, and the middle and the 95% delay in seconds.
    public func take() -> (shown: Int, middle: Double, most: Double) {
        let s = state.withLock { s in
            defer { (s.shown, s.delays) = (0, []) }
            return s
        }
        let d = s.delays.sorted()
        return d.isEmpty ? (s.shown, 0, 0) : (s.shown, d[d.count / 2], d[d.count * 95 / 100])
    }
}
