import CoreGraphics

/// Where the remote picture sits in the view: how big it is drawn and how far it has
/// been moved. All sizes are in points except `content`, which is in remote pixels.
public struct Viewport: Equatable, Sendable {
    /// Size of the remote picture in remote pixels.
    public private(set) var content: CGSize = .zero
    /// The part of the screen the picture can use right now.
    public private(set) var view: CGSize = .zero
    /// The same without the on-screen keyboard. "Fit" is measured against this, so
    /// opening the keyboard doesn't shrink the picture.
    public private(set) var fitArea: CGSize = .zero
    /// Real pixels per point.
    public private(set) var displayScale: CGFloat = 2
    /// Points per remote pixel.
    public private(set) var scale: CGFloat = 1
    /// The picture's top left corner in the view.
    public private(set) var origin: CGPoint = .zero
    /// The picture follows "Fit" when the space changes.
    public private(set) var isFitted = true

    public init() {}

    public var isReady: Bool {
        content.width > 0 && content.height > 0 && view.width > 0 && view.height > 0
            && fitArea.width > 0 && fitArea.height > 0
    }

    public var fitScale: CGFloat { Self.fit(content, in: fitArea) }

    /// Zoomed all the way out, the whole picture shows even above the keyboard.
    public var minScale: CGFloat { min(fitScale, Self.fit(content, in: view)) }

    /// Zoomed all the way in, a remote pixel is 4 points, or more if the picture is tiny.
    public var maxScale: CGFloat { max(4, fitScale * 2) }

    /// One remote pixel on one real pixel.
    public var actualScale: CGFloat { 1 / displayScale }

    /// The picture's place in the view, on whole real pixels so it stays sharp.
    public var frame: CGRect {
        CGRect(
            x: (origin.x * displayScale).rounded() / displayScale,
            y: (origin.y * displayScale).rounded() / displayScale,
            width: content.width * scale, height: content.height * scale)
    }

    /// Part of the picture is outside the view.
    public var canPan: Bool {
        content.width * scale > view.width + 0.5 || content.height * scale > view.height + 0.5
    }

    private static func fit(_ content: CGSize, in area: CGSize) -> CGFloat {
        guard content.width > 0, content.height > 0, area.width > 0, area.height > 0 else { return 1 }
        return min(area.width / content.width, area.height / content.height)
    }

    // MARK: Changes from outside

    public mutating func setContent(_ size: CGSize) {
        guard size != content else { return }
        content = size
        // A new size is a new desktop; an old zoom means nothing there.
        fit()
    }

    public mutating func setView(_ size: CGSize, fitArea area: CGSize, displayScale newScale: CGFloat) {
        guard size != view || area != fitArea || newScale != displayScale else { return }
        let middle = remotePoint(at: CGPoint(x: view.width / 2, y: view.height / 2))
        let hadView = view.width > 0 && area != fitArea
        view = size
        fitArea = area
        displayScale = newScale
        // Zoomed out to see everything above the keyboard, which has now gone.
        if scale < minScale { isFitted = true }
        if isFitted {
            scale = fitScale
        } else if hadView {
            // Turned or resized: keep looking at the same spot.
            scale = min(max(scale, minScale), maxScale)
            origin = CGPoint(x: size.width / 2 - middle.x * scale, y: size.height / 2 - middle.y * scale)
        }
        clamp()
    }

    // MARK: Moving around

    public mutating func fit() {
        isFitted = true
        scale = fitScale
        origin = .zero
        clamp()
    }

    /// Zooms so that whatever is under `anchor` stays under it.
    public mutating func zoom(by factor: CGFloat, around anchor: CGPoint) {
        zoom(to: scale * factor, around: anchor)
    }

    public mutating func zoom(to newScale: CGFloat, around anchor: CGPoint) {
        guard isReady, newScale.isFinite, newScale > 0 else { return }
        let target = min(max(newScale, minScale), maxScale)
        let ratio = target / scale
        origin.x = anchor.x - (anchor.x - origin.x) * ratio
        origin.y = anchor.y - (anchor.y - origin.y) * ratio
        scale = target
        isFitted = abs(target - fitScale) < fitScale * 0.001
        clamp()
    }

    /// Moves the picture. Returns how far it really went, as edges stop it.
    @discardableResult
    public mutating func pan(by delta: CGVector) -> CGVector {
        let before = origin
        origin.x += delta.dx
        origin.y += delta.dy
        clamp()
        return CGVector(dx: origin.x - before.x, dy: origin.y - before.y)
    }

    /// Moves just enough to bring a remote point into view, `margin` points from the edge.
    public mutating func reveal(_ remote: CGPoint, margin: CGFloat = 40) {
        let p = viewPoint(for: remote)
        let mx = min(margin, view.width / 2), my = min(margin, view.height / 2)
        let x = min(max(p.x, mx), view.width - mx), y = min(max(p.y, my), view.height - my)
        pan(by: CGVector(dx: x - p.x, dy: y - p.y))
    }

    private mutating func clamp() {
        func axis(_ origin: CGFloat, _ length: CGFloat, _ room: CGFloat) -> CGFloat {
            length <= room ? (room - length) / 2 : min(0, max(room - length, origin))
        }
        origin.x = axis(origin.x, content.width * scale, view.width)
        origin.y = axis(origin.y, content.height * scale, view.height)
    }

    // MARK: Converting points

    /// The remote point under a point in the view, held inside the picture.
    public func remotePoint(at p: CGPoint) -> CGPoint {
        guard scale > 0 else { return .zero }
        return clampRemote(CGPoint(x: (p.x - frame.minX) / scale, y: (p.y - frame.minY) / scale))
    }

    public func viewPoint(for remote: CGPoint) -> CGPoint {
        CGPoint(x: frame.minX + remote.x * scale, y: frame.minY + remote.y * scale)
    }

    public func clampRemote(_ p: CGPoint) -> CGPoint {
        CGPoint(x: min(max(p.x, 0), max(content.width - 1, 0)), y: min(max(p.y, 0), max(content.height - 1, 0)))
    }

    /// Part way between two places, for a short animation. `t` runs from 0 to 1.
    static func between(_ a: Viewport, _ b: Viewport, _ t: CGFloat) -> Viewport {
        guard t < 1 else { return b }
        var v = b
        // Zoom in equal ratios, or it seems to speed up as it goes.
        v.scale = a.scale * pow(b.scale / a.scale, t)
        let f = abs(b.scale - a.scale) < 1e-6 ? t : (v.scale - a.scale) / (b.scale - a.scale)
        v.origin = CGPoint(x: a.origin.x + (b.origin.x - a.origin.x) * f, y: a.origin.y + (b.origin.y - a.origin.y) * f)
        return v
    }
}
