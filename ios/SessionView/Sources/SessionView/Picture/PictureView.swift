#if canImport(UIKit)
import GameController
import QuartzCore
import UIKit

/// The remote screen: draws the picture and turns touches, mouse and Pencil into
/// pointer events. Use `PictureSession` in SwiftUI.
@MainActor
public final class PictureView: KeyInputView, CAMetalDisplayLinkDelegate, UIPointerInteractionDelegate,
    UIPencilInteractionDelegate, UIGestureRecognizerDelegate {
    public let picture: SessionPicture
    public private(set) var viewport = Viewport()

    private let renderer = PictureRenderer()
    private var reader: SessionPicture.Reader?
    private var link: CAMetalDisplayLink?
    private var needsDraw = true
    private var quietFrames = 0
    private var lastFrame: CFTimeInterval = 0

    private var engine = TouchEngine()
    private var holdTimer: Timer?
    private var glide: (Glide, scrolls: Bool)?
    private var zooming: (from: Viewport, to: Viewport, start: CFTimeInterval)?

    private var pencil: (touch: UITouch, start: CGPoint, moved: Bool)?
    private let arrow = UIImageView(image: PictureView.arrowImage)
    private var cursor = SessionPicture.Cursor.arrow
    /// A mouse or trackpad is over the picture.
    private var isHovering = false
    private var pointerInteraction: UIPointerInteraction?
    private var mice: [NSObjectProtocol] = []

    /// The space the picture would have without the on-screen keyboard.
    var fitArea: CGSize? { didSet { if fitArea != oldValue { setNeedsLayout() } } }
    private var reported: SessionSize?
    private var reportTimer: Timer?

    public override class var layerClass: AnyClass { CAMetalLayer.self }
    private var metal: CAMetalLayer { layer as! CAMetalLayer }

    public init(controller: SessionController, picture: SessionPicture) {
        self.picture = picture
        super.init(controller: controller)
        isOpaque = true
        backgroundColor = SessionStyle.page
        metal.device = renderer?.pipelines.device
        metal.pixelFormat = .bgra8Unorm
        metal.colorspace = CGColorSpace(name: CGColorSpace.sRGB)
        metal.framebufferOnly = true
        metal.maximumDrawableCount = 2
        metal.isOpaque = true

        arrow.isHidden = true
        arrow.layer.anchorPoint = .zero
        arrow.isUserInteractionEnabled = false
        addSubview(arrow)
        setUpPointer()
        setUpAccessibility()
        registerForTraitChanges([UITraitUserInterfaceStyle.self, UITraitDisplayScale.self]) { (view: PictureView, _) in
            view.setNeedsLayout()
            view.redraw()
        }
    }

    // MARK: Drawing

    public override func didMoveToWindow() {
        super.didMoveToWindow()
        link?.invalidate()
        link = nil
        reader = nil
        picture.onShown?(window != nil)
        guard window != nil else {
            stopMouse()
            renderer?.dropTextures()
            return
        }
        reader = picture.makeReader { [weak self] in
            DispatchQueue.main.async { self?.redraw() }
        }
        let link = CAMetalDisplayLink(metalLayer: metal)
        link.delegate = self
        // One frame between drawing and showing, the shortest there is.
        link.preferredFrameLatency = 1
        let top = Float(window?.windowScene?.screen.maximumFramesPerSecond ?? 60)
        link.add(to: .main, forMode: .common)
        self.link = link
        picture.onRate = { [weak self] in
            let top = min(top, self?.picture.maximumRate ?? top)
            self?.link?.preferredFrameRateRange = CAFrameRateRange(minimum: min(30, top), maximum: top, preferred: top)
        }
        picture.onRate?()
        redraw()
        settingsChanged()
    }

    /// Wakes the display link, which sleeps while nothing changes.
    private func redraw() {
        needsDraw = true
        quietFrames = 0
        link?.isPaused = false
    }

    public nonisolated func metalDisplayLink(_ link: CAMetalDisplayLink, needsUpdate update: CAMetalDisplayLink.Update) {
        // The link runs on the main run loop.
        nonisolated(unsafe) let update = update
        MainActor.assumeIsolated { self.step(update) }
    }

    private func step(_ update: CAMetalDisplayLink.Update) {
        let now = update.targetPresentationTimestamp
        animate(now)
        lastFrame = now
        guard needsDraw, let renderer, let reader else {
            quietFrames += 1
            if quietFrames > 30 {
                link?.isPaused = true
                lastFrame = 0
            }
            return
        }
        quietFrames = 0
        needsDraw = false
        let target = update.drawable.texture
        // The layer was just resized; the next drawable will match.
        guard target.width == Int(metal.drawableSize.width), target.height == Int(metal.drawableSize.height) else {
            needsDraw = true
            return
        }
        var frame = picture.take(reader)
        let size = CGSize(width: frame.width, height: frame.height)
        if size != viewport.content {
            viewport.setContent(size)
            zooming = nil
            viewportChanged()
            updateAccessibility()
        }
        setCursor(frame.cursor)
        if controller.isSuspended {
            // Leave only the background, and keep the changes for later.
            picture.forget(reader)
            frame.memory = nil
            (frame.video, frame.live) = (nil, nil)
        }
        if let live = frame.live {
            let figures = picture.figures
            #if targetEnvironment(simulator)
            // It has no presented handler: count from here.
            let now = CACurrentMediaTime()
            figures.shown(live.arrived, at: now, now: now)
            #else
            update.drawable.addPresentedHandler { figures.shown(live.arrived, at: $0.presentedTime, now: CACurrentMediaTime()) }
            #endif
        }
        let done = renderer.draw(
            frame, viewport: controller.isSuspended ? Viewport() : viewport, background: background,
            into: target, presenting: update.drawable)
        if !done {
            picture.forget(reader)
            needsDraw = true
        }
    }

    private var background: SIMD4<Double> {
        var r: CGFloat = 0, g: CGFloat = 0, b: CGFloat = 0, a: CGFloat = 0
        SessionStyle.page.resolvedColor(with: traitCollection).getRed(&r, green: &g, blue: &b, alpha: &a)
        return SIMD4(r, g, b, 1)
    }

    public override func layoutSubviews() {
        super.layoutSubviews()
        let scale = traitCollection.displayScale > 0 ? traitCollection.displayScale : 2
        contentScaleFactor = scale
        let pixels = CGSize(width: (bounds.width * scale).rounded(), height: (bounds.height * scale).rounded())
        guard pixels.width > 0, pixels.height > 0 else { return }
        if metal.drawableSize != pixels { metal.drawableSize = pixels }
        let area = fitArea ?? bounds.size
        // Moving the pointer's picture lays out too; that mustn't stop a zoom.
        guard bounds.size != viewport.view || area != viewport.fitArea || scale != viewport.displayScale else { return }
        finishZoom()
        let shrank = bounds.height < viewport.view.height
        viewport.setView(bounds.size, fitArea: area, displayScale: scale)
        // The keyboard came up: keep the spot being worked on in view.
        if shrank, viewport.isReady { viewport.reveal(controller.pointer) }
        viewportChanged()
        report()
    }

    private func viewportChanged() {
        engine.canPan = viewport.canPan
        let zoom = viewport.scale * viewport.displayScale
        if abs(controller.zoom - zoom) > 0.0001 { controller.zoom = zoom }
        placeArrow()
        redraw()
    }

    private func report() {
        let area = fitArea ?? bounds.size, scale = viewport.displayScale
        let size = SessionSize(
            pixelWidth: Int((area.width * scale).rounded()), pixelHeight: Int((area.height * scale).rounded()),
            displayScale: scale)
        guard size != reported else { return }
        reportTimer?.invalidate()
        reportTimer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.reported = size
                self?.controller.resized(size)
            }
        }
    }

    // MARK: Moving the picture

    /// Shows the whole picture.
    public func zoomToFit(animated: Bool = true) {
        var to = viewport
        to.fit()
        go(to, animated)
    }

    /// One remote pixel on one real pixel, around the pointer.
    public func zoomToActualSize(animated: Bool = true) {
        zoom(to: viewport.actualScale, animated)
    }

    public func zoom(by factor: CGFloat, animated: Bool = true) { zoom(to: viewport.scale * factor, animated) }

    private func zoom(to scale: CGFloat, _ animated: Bool) {
        var to = zooming?.to ?? viewport
        var anchor = to.viewPoint(for: controller.pointer)
        if !bounds.contains(anchor) { anchor = CGPoint(x: bounds.midX, y: bounds.midY) }
        to.zoom(to: scale, around: anchor)
        go(to, animated)
    }

    private func go(_ to: Viewport, _ animated: Bool) {
        glide = nil
        if animated, !UIAccessibility.isReduceMotionEnabled, window != nil {
            zooming = (viewport, to, 0)
        } else {
            zooming = nil
            viewport = to
        }
        viewportChanged()
    }

    /// Touching the screen skips to the end of a zoom, so taps land where they should.
    private func finishZoom() {
        guard let to = zooming?.to else { return }
        zooming = nil
        viewport = to
        viewportChanged()
    }

    private func animate(_ now: CFTimeInterval) {
        if var z = zooming {
            if z.start == 0 { z.start = now }
            zooming = z
            let t = min((now - z.start) / 0.22, 1)
            viewport = .between(z.from, z.to, 1 - pow(1 - t, 3))
            if t >= 1 { zooming = nil }
            viewportChanged()
        }
        if var g = glide {
            guard lastFrame > 0 else { return redraw() }
            if let move = g.0.step(min(now - lastFrame, 0.05)) {
                glide = g
                if g.scrolls {
                    controller.scroll(by: move)
                    redraw()
                } else {
                    let went = viewport.pan(by: move)
                    if went == .zero { glide = nil }
                    viewportChanged()
                }
            } else {
                glide = nil
            }
        }
    }

    private func startGlide(_ velocity: CGVector, scrolls: Bool) {
        guard !UIAccessibility.isReduceMotionEnabled, let g = Glide(velocity: velocity) else { return }
        glide = (g, scrolls)
        redraw()
    }

    // MARK: Fingers

    public override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        glide = nil
        finishZoom()
        if !isFirstResponder { becomeFirstResponder() }
        guard !controller.isSuspended else { return }
        engine.mode = controller.pointerMode
        for t in touches {
            switch t.type {
            case .indirectPointer: mouse(t, event)
            case .pencil: pencilBegan(t)
            default:
                // A resting palm while writing isn't a finger.
                if pencil == nil {
                    run(engine.began(ObjectIdentifier(t).hashValue, at: t.location(in: self), time: t.timestamp))
                }
            }
        }
        waitForHold()
    }

    public override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        var moves: [(id: Int, at: CGPoint)] = []
        for t in touches {
            switch t.type {
            case .indirectPointer: mouse(t, event)
            case .pencil: pencilMoved(t)
            default: moves.append((ObjectIdentifier(t).hashValue, t.location(in: self)))
            }
        }
        if !moves.isEmpty { run(engine.moved(moves, time: touches.first?.timestamp ?? 0)) }
        waitForHold()
    }

    public override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            switch t.type {
            case .indirectPointer:
                controller.movePointer(to: viewport.remotePoint(at: t.location(in: self)))
                controller.setButtons([])
            case .pencil: pencilEnded(t)
            default: run(engine.ended(ObjectIdentifier(t).hashValue, at: t.location(in: self), time: t.timestamp))
            }
        }
        waitForHold()
    }

    public override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        run(engine.cancel())
        pencil = nil
        controller.setButtons([])
        waitForHold()
    }

    override func stopGestures() {
        holdTimer?.invalidate()
        holdTimer = nil
        glide = nil
        pencil = nil
        run(engine.cancel())
        redraw()
    }

    private func waitForHold() {
        holdTimer?.invalidate()
        holdTimer = nil
        guard let deadline = engine.deadline else { return }
        let wait = max(deadline - ProcessInfo.processInfo.systemUptime, 0)
        let timer = Timer(timeInterval: wait, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.run(self.engine.tick(at: ProcessInfo.processInfo.systemUptime))
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        holdTimer = timer
    }

    private func run(_ actions: [TouchEngine.Action]) {
        for action in actions {
            switch action {
            case .click(let button, let place):
                go(to: place)
                controller.click(button)
            case .press(let place):
                go(to: place)
                controller.press(.left)
            case .drag(let p), .hover(let p):
                controller.movePointer(to: viewport.remotePoint(at: p))
            case .drop:
                controller.release(.left)
            case .nudge(let d):
                nudge(d)
            case .pan(let d):
                viewport.pan(by: d)
                viewportChanged()
            case .panEnded(let v):
                startGlide(v, scrolls: false)
            case .scroll(let d, let place):
                go(to: place)
                controller.scroll(by: d)
            case .scrollEnded(let v, _):
                startGlide(v, scrolls: true)
            case .zoom(let factor, let center, let moved):
                viewport.zoom(by: factor, around: center)
                viewport.pan(by: moved)
                viewportChanged()
            case .held(let p):
                showRing(at: engine.mode == .trackpad ? viewport.viewPoint(for: controller.pointer) : p)
            }
        }
        placeArrow()
    }

    private func go(to place: TouchEngine.Place) {
        if case .point(let p) = place { controller.movePointer(to: viewport.remotePoint(at: p)) }
    }

    /// Moves the pointer by a distance on this screen, taking the picture along when it
    /// reaches the edge.
    private func nudge(_ d: CGVector) {
        guard viewport.isReady else { return }
        let p = controller.pointer
        controller.movePointer(to: viewport.clampRemote(
            CGPoint(x: p.x + d.dx / viewport.scale, y: p.y + d.dy / viewport.scale)))
        if viewport.canPan {
            viewport.reveal(controller.pointer)
            viewportChanged()
        }
        placeArrow()
    }

    /// A short ring where a finger has been held long enough.
    private func showRing(at p: CGPoint) {
        let ring = CAShapeLayer()
        ring.path = UIBezierPath(ovalIn: CGRect(x: -34, y: -34, width: 68, height: 68)).cgPath
        ring.position = p
        ring.fillColor = nil
        ring.strokeColor = SessionStyle.accent.resolvedColor(with: traitCollection).cgColor
        ring.lineWidth = 3
        ring.opacity = 0
        layer.addSublayer(ring)
        CATransaction.begin()
        CATransaction.setCompletionBlock { ring.removeFromSuperlayer() }
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.fromValue = 0.9
        fade.toValue = 0
        fade.duration = 0.45
        ring.add(fade, forKey: nil)
        CATransaction.commit()
    }

    // MARK: Pencil

    private func pencilBegan(_ t: UITouch) {
        guard pencil == nil else { return }
        run(engine.cancel())
        let p = t.preciseLocation(in: self)
        pencil = (t, p, false)
        controller.movePointer(to: viewport.remotePoint(at: p))
        controller.press(.left)
    }

    private func pencilMoved(_ t: UITouch) {
        guard let now = pencil, now.touch === t else { return }
        let p = t.preciseLocation(in: self)
        // A tap with a tiny slip is still a click.
        guard now.moved || hypot(p.x - now.start.x, p.y - now.start.y) > 3 else { return }
        pencil?.moved = true
        controller.movePointer(to: viewport.remotePoint(at: p))
        placeArrow()
    }

    private func pencilEnded(_ t: UITouch) {
        guard pencil?.touch === t else { return }
        pencilMoved(t)
        pencil = nil
        controller.release(.left)
    }

    /// Double-tapping or squeezing the Pencil is a right click.
    public func pencilInteraction(_ interaction: UIPencilInteraction, didReceiveTap tap: UIPencilInteraction.Tap) {
        pencilRightClick(tap.hoverPose?.location)
    }

    public func pencilInteraction(_ interaction: UIPencilInteraction, didReceiveSqueeze squeeze: UIPencilInteraction.Squeeze) {
        if squeeze.phase == .ended { pencilRightClick(squeeze.hoverPose?.location) }
    }

    private func pencilRightClick(_ p: CGPoint?) {
        guard pencil == nil else { return }
        if let p { controller.movePointer(to: viewport.remotePoint(at: p)) }
        controller.click(.right)
    }

    // MARK: Mouse and trackpad

    private func setUpPointer() {
        let hover = UIHoverGestureRecognizer(target: self, action: #selector(hovered))
        hover.delegate = self
        addGestureRecognizer(hover)
        // Wheels click in notches; trackpads slide. They need different treatment.
        for mask in [UIScrollTypeMask.discrete, .continuous] {
            let scroll = UIPanGestureRecognizer(
                target: self, action: mask == .discrete ? #selector(wheeled) : #selector(slid))
            scroll.allowedScrollTypesMask = mask
            scroll.allowedTouchTypes = []
            scroll.delegate = self
            addGestureRecognizer(scroll)
        }
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(pinched))
        pinch.allowedTouchTypes = []
        pinch.delegate = self
        addGestureRecognizer(pinch)

        let style = UIPointerInteraction(delegate: self)
        addInteraction(style)
        pointerInteraction = style
        addInteraction(UIPencilInteraction(delegate: self))
    }

    public func gestureRecognizer(
        _ g: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool { g.view === self && other.view === self }

    private func mouse(_ t: UITouch, _ event: UIEvent?) {
        guard !controller.isPointerCaptured else { return }
        controller.movePointer(to: viewport.remotePoint(at: t.location(in: self)))
        // UIKit's bits are in our order: left, right, middle, then the rest.
        controller.setButtons(PointerButtons(rawValue: event?.buttonMask.rawValue ?? 1))
        placeArrow()
    }

    @objc private func hovered(_ g: UIHoverGestureRecognizer) {
        isHovering = g.state == .began || g.state == .changed
        if isHovering, controller.buttons.isEmpty, !controller.isPointerCaptured, !engine.isActive {
            controller.movePointer(to: viewport.remotePoint(at: g.location(in: self)))
        }
        placeArrow()
    }

    @objc private func wheeled(_ g: UIPanGestureRecognizer) { scrolled(g, wheel: true) }
    @objc private func slid(_ g: UIPanGestureRecognizer) { scrolled(g, wheel: false) }

    private func scrolled(_ g: UIPanGestureRecognizer, wheel: Bool) {
        guard !controller.isPointerCaptured else { return }
        if g.state == .began { glide = nil }
        let d = g.translation(in: self)
        g.setTranslation(.zero, in: self)
        controller.scroll(by: CGVector(dx: d.x, dy: d.y), wheel: wheel)
        if g.state == .ended, !wheel {
            let v = g.velocity(in: self)
            startGlide(CGVector(dx: v.x, dy: v.y), scrolls: true)
        }
    }

    @objc private func pinched(_ g: UIPinchGestureRecognizer) {
        finishZoom()
        viewport.zoom(by: g.scale, around: g.location(in: self))
        g.scale = 1
        viewportChanged()
    }

    public func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
        if case .arrow = cursor { return nil }
        return controller.isSuspended ? nil : .hidden()
    }

    // MARK: The pointer's picture

    private func setCursor(_ new: SessionPicture.Cursor) {
        switch (cursor, new) {
        case (.arrow, .arrow), (.hidden, .hidden), (.inPicture, .inPicture): return
        case (.image(let a, let p), .image(let b, let q)) where a === b && p == q: return
        default: break
        }
        cursor = new
        if case .image(let image, _) = new {
            arrow.image = UIImage(cgImage: image)
        } else {
            arrow.image = Self.arrowImage
        }
        pointerInteraction?.invalidate()
        placeArrow()
    }

    /// Draws the pointer when the system isn't already doing so.
    private func placeArrow() {
        let p = viewport.viewPoint(for: controller.pointer)
        let steady = controller.pointerMode == .trackpad || controller.isPointerCaptured
        var hidden = controller.isSuspended || !viewport.isReady
        switch cursor {
        case .arrow:
            hidden = hidden || !steady
            arrow.frame = CGRect(origin: p, size: Self.arrowImage.size)
        case .image(let image, let hot):
            hidden = hidden || !(steady || isHovering)
            let s = viewport.scale
            arrow.frame = CGRect(
                x: p.x - hot.x * s, y: p.y - hot.y * s, width: CGFloat(image.width) * s, height: CGFloat(image.height) * s)
        case .hidden, .inPicture:
            hidden = true
        }
        arrow.isHidden = hidden
    }

    private static let arrowImage: UIImage = {
        let path = UIBezierPath()
        let points = [(1, 1), (1, 17.5), (5, 13.8), (7.6, 19.8), (10.4, 18.6), (7.9, 12.8), (13.2, 12.8)]
        path.move(to: CGPoint(x: points[0].0, y: points[0].1))
        for p in points.dropFirst() { path.addLine(to: CGPoint(x: p.0, y: p.1)) }
        path.close()
        path.lineJoinStyle = .round
        path.lineWidth = 1.6
        return UIGraphicsImageRenderer(size: CGSize(width: 15, height: 21)).image { _ in
            UIColor.black.setFill()
            UIColor.white.setStroke()
            path.fill()
            path.stroke()
        }
    }()

    // MARK: Capturing a mouse

    /// The iPad gave or took back the mouse.
    func captureChanged(_ captured: Bool) {
        guard captured != controller.isPointerCaptured else { return }
        controller.setButtons([])
        controller.isPointerCaptured = captured
        if captured { startMouse() } else { stopMouse() }
        placeArrow()
    }

    private func startMouse() {
        GCMouse.mice().forEach(listen)
        mice.append(NotificationCenter.default.addObserver(forName: .GCMouseDidConnect, object: nil, queue: .main) { [weak self] n in
            nonisolated(unsafe) let mouse = n.object as? GCMouse
            MainActor.assumeIsolated { if let mouse { self?.listen(mouse) } }
        })
    }

    private func stopMouse() {
        mice.forEach(NotificationCenter.default.removeObserver)
        mice = []
        for input in GCMouse.mice().compactMap(\.mouseInput) {
            input.mouseMovedHandler = nil
            for b in [input.leftButton, input.rightButton, input.middleButton].compactMap({ $0 }) + (input.auxiliaryButtons ?? []) {
                b.pressedChangedHandler = nil
            }
            input.scroll.valueChangedHandler = nil
        }
    }

    private func listen(_ mouse: GCMouse) {
        guard let input = mouse.mouseInput else { return }
        mouse.handlerQueue = .main
        input.mouseMovedHandler = { [weak self] _, x, y in
            // This one counts up as positive.
            MainActor.assumeIsolated { self?.nudge(CGVector(dx: CGFloat(x), dy: -CGFloat(y))) }
        }
        func hook(_ button: GCControllerButtonInput?, _ which: PointerButton) {
            button?.pressedChangedHandler = { [weak self] _, _, down in
                MainActor.assumeIsolated {
                    if down { self?.controller.press(which) } else { self?.controller.release(which) }
                }
            }
        }
        hook(input.leftButton, .left)
        hook(input.rightButton, .right)
        hook(input.middleButton, .middle)
        for (i, b) in (input.auxiliaryButtons ?? []).enumerated() { hook(b, PointerButton(rawValue: 3 + i)) }
        input.scroll.valueChangedHandler = { [weak self] _, x, y in
            MainActor.assumeIsolated { self?.controller.scroll(by: CGVector(dx: CGFloat(x), dy: CGFloat(y))) }
        }
    }

    // MARK: Settings and VoiceOver

    override func settingsChanged() {
        super.settingsChanged()
        engine.mode = engine.isActive ? engine.mode : controller.pointerMode
        placeArrow()
        redraw()
    }

    private func setUpAccessibility() {
        isAccessibilityElement = true
        accessibilityLabel = "Remote screen"
        accessibilityHint = "Touches go to the remote computer."
        accessibilityTraits = [.allowsDirectInteraction, .updatesFrequently]
        accessibilityDirectTouchOptions = .requiresActivation
        func action(_ name: String, _ run: @escaping (PictureView) -> Void) -> UIAccessibilityCustomAction {
            UIAccessibilityCustomAction(name: name) { [weak self] _ in
                guard let self, !self.controller.isSuspended else { return false }
                run(self)
                return true
            }
        }
        accessibilityCustomActions = [
            action("Click") { $0.controller.click(.left) },
            action("Right click") { $0.controller.click(.right) },
            action("Zoom in") { $0.zoom(by: 1.5) },
            action("Zoom out") { $0.zoom(by: 1 / 1.5) },
            action("Show whole screen") { $0.zoomToFit() },
        ]
    }

    private func updateAccessibility() {
        let s = viewport.content
        accessibilityValue = s.width > 0 ? "\(Int(s.width)) by \(Int(s.height))" : "No picture yet"
    }
}
#endif
