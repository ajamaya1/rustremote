import CoreGraphics
import CoreVideo
import Foundation
import os

/// The remote screen. A connection writes changed rectangles or whole video frames
/// into it from any one thread; a view shows it. It keeps the latest picture itself,
/// so nothing is lost while the view is hidden or the app is in the background.
public final class SessionPicture: @unchecked Sendable {
    /// What the pointer looks like over the picture.
    public enum Cursor: @unchecked Sendable {
        /// A plain arrow.
        case arrow
        /// The remote computer's own shape, in remote pixels.
        case image(CGImage, hotspot: CGPoint)
        /// The remote computer hides it.
        case hidden
        /// The pointer is already part of the picture.
        case inPicture
    }

    /// A rectangle in whole remote pixels.
    public struct Area: Equatable, Sendable {
        public var x, y, width, height: Int
        public init(x: Int, y: Int, width: Int, height: Int) {
            self.x = x
            self.y = y
            self.width = width
            self.height = height
        }

        func clipped(to w: Int, _ h: Int) -> Area? {
            // Remote sizes are untrusted, so nothing here may overflow.
            let (right, o1) = x.addingReportingOverflow(width), (bottom, o2) = y.addingReportingOverflow(height)
            guard width > 0, height > 0, !o1, !o2 else { return nil }
            let l = max(x, 0), t = max(y, 0), r = min(right, w), b = min(bottom, h)
            return r > l && b > t ? Area(x: l, y: t, width: r - l, height: b - t) : nil
        }

        func joined(_ o: Area) -> Area {
            let l = min(x, o.x), t = min(y, o.y)
            return Area(x: l, y: t, width: max(x + width, o.x + o.width) - l, height: max(y + height, o.y + o.height) - t)
        }

        func holds(_ o: Area) -> Bool {
            o.x >= x && o.y >= y && o.x + o.width <= x + width && o.y + o.height <= y + height
        }
    }

    /// The pixels, page-aligned so the graphics chip can read them without a copy.
    final class Memory: @unchecked Sendable {
        let base: UnsafeMutableRawPointer
        let width: Int, height: Int, length: Int
        var bytesPerRow: Int { width * 4 }

        init?(width: Int, height: Int) {
            let page = Int(getpagesize())
            let length = (width * height * 4 + page - 1) / page * page
            // Whole memory pages of its own, which Metal needs; they start out black.
            guard let p = mmap(nil, length, PROT_READ | PROT_WRITE, MAP_ANON | MAP_PRIVATE, -1, 0), p != MAP_FAILED
            else { return nil }
            base = p
            self.width = width
            self.height = height
            self.length = length
        }

        deinit { munmap(base, length) }
    }

    /// One view's list of what it hasn't drawn yet.
    final class Reader: @unchecked Sendable {
        fileprivate var dirty: [Area] = []
        fileprivate var signalled = false
        fileprivate let onChange: @Sendable () -> Void
        init(_ onChange: @escaping @Sendable () -> Void) { self.onChange = onChange }
    }

    struct Frame: @unchecked Sendable {
        var memory: Memory?
        var dirty: [Area]
        var video: CVPixelBuffer?
        var live: LiveFrame?
        var cursor: Cursor
        var width: Int
        var height: Int
    }

    private struct State: @unchecked Sendable {
        var memory: Memory?
        var video: CVPixelBuffer?
        var live: LiveFrame?
        var cursor = Cursor.arrow
        var readers: [Weak] = []
    }

    private struct Weak { weak var reader: Reader? }

    /// The largest side a picture can have, the limit of every iPad's graphics chip.
    public static let largestSide = 16384

    /// Held while pixels are copied in. The view never waits for this one.
    private let writing = NSLock()
    private let state = OSAllocatedUnfairLock(uncheckedState: State())

    /// Live video's pictures shown, for measuring.
    public let figures = LiveFigures()
    /// A view shows this picture, or no longer does. Called on the main thread.
    @MainActor public var onShown: ((Bool) -> Void)?
    /// Pictures a second at most, to save power; nil: as many as the display can show.
    @MainActor public var maximumRate: Float? { didSet { if maximumRate != oldValue { onRate?() } } }
    @MainActor var onRate: (() -> Void)?

    public init() {}

    // MARK: From the connection

    /// Starts a new, black picture. False if the size makes no sense.
    @discardableResult
    public func resize(width: Int, height: Int) -> Bool {
        guard (1...Self.largestSide).contains(width), (1...Self.largestSide).contains(height),
              let memory = Memory(width: width, height: height) else { return false }
        writing.withLock {
            change(Area(x: 0, y: 0, width: width, height: height), startOver: true) {
                $0.memory = memory
                ($0.video, $0.live) = (nil, nil)
            }
        }
        return true
    }

    /// Copies one changed rectangle in. Pixels are blue, green, red, unused. Parts
    /// outside the picture are skipped. False if there are too few bytes.
    @discardableResult
    public func update(_ area: Area, bytes: UnsafeRawBufferPointer, bytesPerRow: Int) -> Bool {
        writing.withLock {
            guard let memory = state.withLock({ $0.memory }), area.width > 0, area.height > 0,
                  area.width <= Self.largestSide, area.height <= Self.largestSide,
                  bytesPerRow >= area.width * 4, let source = bytes.baseAddress else { return false }
            let (rows, tooBig) = bytesPerRow.multipliedReportingOverflow(by: area.height - 1)
            guard !tooBig, rows <= bytes.count - area.width * 4 else { return false }
            guard let part = area.clipped(to: memory.width, memory.height) else { return true }

            let from = source + (part.y - area.y) * bytesPerRow + (part.x - area.x) * 4
            let to = memory.base + part.y * memory.bytesPerRow + part.x * 4
            if part.width == memory.width, bytesPerRow == memory.bytesPerRow {
                memcpy(to, from, part.height * bytesPerRow)
            } else {
                for row in 0..<part.height {
                    memcpy(to + row * memory.bytesPerRow, from + row * bytesPerRow, part.width * 4)
                }
            }
            change(part) { ($0.video, $0.live) = (nil, nil) }
            return true
        }
    }

    @discardableResult
    public func update(_ area: Area, data: Data, bytesPerRow: Int? = nil) -> Bool {
        data.withUnsafeBytes { update(area, bytes: $0, bytesPerRow: bytesPerRow ?? area.width * 4) }
    }

    /// Shows a whole video frame. It isn't copied, so don't change it afterwards.
    /// BGRA and the usual 8-bit and 10-bit video formats work, if backed by an IOSurface.
    public func show(_ frame: CVPixelBuffer) {
        writing.withLock { change(nil) { ($0.video, $0.live) = (frame, nil) } }
    }

    /// Shows a picture of live video, which isn't copied either. False if it isn't whole.
    @discardableResult
    public func show(_ frame: LiveFrame) -> Bool {
        guard frame.isWhole else { return false }
        writing.withLock { change(nil) { ($0.video, $0.live, $0.memory) = (nil, frame, nil) } }
        return true
    }

    /// Lets go of live video's last picture, when nobody sees it and memory is short.
    public func dropLive() {
        writing.withLock { change(nil) { $0.live?.strips = [] } } // the size stays
    }

    public func setCursor(_ cursor: Cursor) { change(nil) { $0.cursor = cursor } }

    // MARK: For the view

    /// Size in remote pixels.
    public var size: CGSize {
        let f = state.withLockUnchecked { Self.size($0) }
        return CGSize(width: f.0, height: f.1)
    }

    /// `onChange` is called on the writer's thread, once until the next `take`.
    func makeReader(onChange: @escaping @Sendable () -> Void) -> Reader {
        let reader = Reader(onChange)
        state.withLockUnchecked { s in
            s.readers.removeAll { $0.reader == nil }
            s.readers.append(Weak(reader: reader))
            if let m = s.memory { reader.dirty = [Area(x: 0, y: 0, width: m.width, height: m.height)] }
        }
        return reader
    }

    func take(_ reader: Reader) -> Frame {
        state.withLockUnchecked { s in
            defer {
                reader.signalled = false
                // While video plays, the pixels underneath wait for their turn.
                if s.video == nil { reader.dirty = [] }
            }
            // `live` has nothing underneath.
            let (w, h) = Self.size(s)
            return Frame(memory: s.memory, dirty: s.video == nil ? reader.dirty : [], video: s.video,
                         live: s.live, cursor: s.cursor, width: w, height: h)
        }
    }

    /// The reader's textures are gone, so it needs the whole picture again.
    func forget(_ reader: Reader) {
        state.withLockUnchecked { s in
            if let m = s.memory { reader.dirty = [Area(x: 0, y: 0, width: m.width, height: m.height)] }
        }
    }

    private static func size(_ s: State) -> (Int, Int) {
        if let l = s.live { return (l.width, l.height) }
        if let v = s.video { return (CVPixelBufferGetWidth(v), CVPixelBufferGetHeight(v)) }
        return (s.memory?.width ?? 0, s.memory?.height ?? 0)
    }

    private func change(_ area: Area?, startOver: Bool = false, _ edit: (inout State) -> Void) {
        let wake: [Reader] = state.withLockUnchecked { s in
            edit(&s)
            var wake: [Reader] = []
            for reader in s.readers.compactMap(\.reader) {
                if startOver { reader.dirty = [] }
                if let area { Self.add(area, to: &reader.dirty) }
                if !reader.signalled {
                    reader.signalled = true
                    wake.append(reader)
                }
            }
            return wake
        }
        for reader in wake { reader.onChange() }
    }

    /// Keeps the list short: a long one costs more than the pixels it saves.
    static func add(_ area: Area, to list: inout [Area]) {
        if list.contains(where: { $0.holds(area) }) { return }
        list.removeAll { area.holds($0) }
        list.append(area)
        if list.count > 32, let first = list.first { list = [list.reduce(first) { $0.joined($1) }] }
    }
}
