#if canImport(UIKit)
import CoreText
import UIKit

/// Draws a `TerminalScreen` and handles scrolling, selecting, copying and typing.
/// Use `TerminalSession` in SwiftUI.
@MainActor
public final class TerminalView: KeyInputView, UIEditMenuInteractionDelegate, UIGestureRecognizerDelegate {
    public let terminal: TerminalScreen
    /// Nil follows light and dark.
    public var theme: TerminalTheme? { didSet { setNeedsDisplay() } }

    private var contents: TerminalContents
    private var scroll = TerminalScroll()
    private(set) var selection: TerminalSelection? { didSet { if selection != oldValue { setNeedsDisplay() } } }
    private var font: TerminalFont
    private let inset: CGFloat = 8

    private var engine = TouchEngine()
    private var holdTimer: Timer?
    private var glide: Glide?
    private var link: CADisplayLink?
    private var lastFrame: CFTimeInterval = 0
    private var pinched: CGFloat = 0
    private var arrowRest: CGFloat = 0
    private var mouseSelects = false
    private var finger = CGPoint.zero
    private var menu: UIEditMenuInteraction!
    private var reported: SessionSize?
    private var reportTimer: Timer?

    public init(controller: SessionController, terminal: TerminalScreen) {
        self.terminal = terminal
        contents = terminal.contents
        font = TerminalFont(size: 14, scale: 2)
        super.init(controller: controller)
        isOpaque = true
        contentMode = .redraw
        // One finger scrolls; a held finger selects.
        engine.canPan = true
        menu = UIEditMenuInteraction(delegate: self)
        addInteraction(menu)
        for mask in [UIScrollTypeMask.discrete, .continuous] {
            let g = UIPanGestureRecognizer(target: self, action: mask == .discrete ? #selector(wheeled) : #selector(slid))
            g.allowedScrollTypesMask = mask
            g.allowedTouchTypes = []
            g.delegate = self
            addGestureRecognizer(g)
        }
        let pinch = UIPinchGestureRecognizer(target: self, action: #selector(pinchedPad))
        pinch.allowedTouchTypes = []
        addGestureRecognizer(pinch)
        registerForTraitChanges([
            UITraitUserInterfaceStyle.self, UITraitPreferredContentSizeCategory.self, UITraitDisplayScale.self,
            UITraitLegibilityWeight.self,
        ]) { (view: TerminalView, _) in
            view.updateFont()
            view.setNeedsDisplay()
        }
        setUpAccessibility()
        updateFont()
    }

    // MARK: Following the terminal

    public override func didMoveToWindow() {
        super.didMoveToWindow()
        if window != nil {
            terminal.watch { [weak self] in
                DispatchQueue.main.async { self?.refresh() }
            }
            updateFont()
            refresh()
            settingsChanged()
        } else {
            terminal.watch(nil)
            stopGlide()
        }
    }

    private func refresh() {
        let old = contents
        contents = terminal.take()
        let added = contents.firstScreenLine - old.firstScreenLine
        scroll.linesAdded(added, lineHeight: font.cell.height, historyCount: contents.history.count)
        if let s = selection, s.start.line < contents.dropped { selection = nil }

        if added != 0 || contents.rows != old.rows || contents.columns != old.columns || scroll.above > 0 {
            setNeedsDisplay()
        } else {
            // Redraw only the rows that differ. Unchanged rows share storage, so this is quick.
            for row in 0..<contents.rows where contents.screen[row] != old.screen[row] { redraw(row) }
            if contents.cursor != old.cursor {
                redraw(old.cursor.row)
                redraw(contents.cursor.row)
            }
        }
    }

    private func redraw(_ row: Int) {
        let y = top(of: contents.firstScreenLine + row)
        // A little extra for letters that reach into the next row.
        setNeedsDisplay(CGRect(x: 0, y: y - 2, width: bounds.width, height: font.cell.height + 4))
    }

    /// The y of a line's top edge.
    private func top(of line: Int) -> CGFloat {
        inset + CGFloat(line - contents.firstScreenLine) * font.cell.height + scroll.above
    }

    private func position(at p: CGPoint) -> TerminalPosition {
        let line = contents.firstScreenLine + Int(((p.y - inset - scroll.above) / font.cell.height).rounded(.down))
        let column = Int(((p.x - inset) / font.cell.width).rounded(.down))
        let lines = contents.lineNumbers
        return TerminalPosition(
            line: min(max(line, lines.lowerBound), lines.upperBound - 1),
            column: min(max(column, 0), contents.columns - 1))
    }

    // MARK: Size

    private func updateFont() {
        let wanted = UIFontMetrics(forTextStyle: .body).scaledValue(for: controller.terminalTextSize, compatibleWith: traitCollection)
        let scale = traitCollection.displayScale > 0 ? traitCollection.displayScale : 2
        let heavier = traitCollection.legibilityWeight == .bold
        guard font.size != wanted || font.scale != scale || font.heavier != heavier else { return }
        font = TerminalFont(size: wanted, scale: scale, heavier: heavier)
        scroll.settle(lineHeight: font.cell.height)
        setNeedsDisplay()
        report()
    }

    public override func layoutSubviews() {
        super.layoutSubviews()
        report()
    }

    /// Tells the connection how many cells fit, once the size has settled.
    private func report() {
        let w = bounds.width - inset * 2, h = bounds.height - inset * 2
        guard w > 0, h > 0, window != nil else { return }
        let size = SessionSize(
            pixelWidth: Int(w * font.scale), pixelHeight: Int(h * font.scale), displayScale: font.scale,
            columns: max(Int(w / font.cell.width), 2), rows: max(Int(h / font.cell.height), 1))
        reportTimer?.invalidate()
        guard size.columns != reported?.columns || size.rows != reported?.rows else { return }
        reportTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: false) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.reported = size
                self?.controller.resized(size)
            }
        }
    }

    // MARK: Drawing

    public override func draw(_ rect: CGRect) {
        guard let ctx = UIGraphicsGetCurrentContext() else { return }
        let theme = self.theme ?? (traitCollection.userInterfaceStyle == .dark ? .dark : .light)
        ctx.setFillColor(theme.background)
        ctx.fill(rect)
        guard !controller.isSuspended else { return }
        // No slivers of older lines in the margin above the first row.
        ctx.clip(to: CGRect(x: 0, y: inset, width: bounds.width, height: bounds.height - inset))

        let h = font.cell.height, w = font.cell.width
        let first = contents.firstScreenLine + Int(((rect.minY - inset - scroll.above) / h).rounded(.down))
        let last = contents.firstScreenLine + Int(((rect.maxY - inset - scroll.above) / h).rounded(.down))
        let lines = contents.lineNumbers.clamped(to: first..<max(last + 1, first))
        for number in lines {
            guard let line = contents[line: number] else { continue }
            let y = top(of: number)
            drawBackgrounds(ctx, line, theme, y: y)
            if let s = selection?.columns(on: number, width: contents.columns) {
                ctx.setFillColor(theme.selection)
                ctx.fill(CGRect(x: inset + CGFloat(s.lowerBound) * w, y: y, width: CGFloat(s.count) * w, height: h))
            }
            font.draw(ctx, line.cells, theme, x: inset, y: y)
        }
        drawCursor(ctx, theme)
    }

    private func drawBackgrounds(_ ctx: CGContext, _ line: TerminalLine, _ theme: TerminalTheme, y: CGFloat) {
        var i = 0
        while i < line.cells.count {
            let color = theme.colors(line.cells[i].style).background
            var j = i + 1
            while j < line.cells.count, theme.colors(line.cells[j].style).background == color { j += 1 }
            if let color {
                ctx.setFillColor(color)
                ctx.fill(CGRect(
                    x: inset + CGFloat(i) * font.cell.width, y: y, width: CGFloat(j - i) * font.cell.width,
                    height: font.cell.height))
            }
            i = j
        }
    }

    private func drawCursor(_ ctx: CGContext, _ theme: TerminalTheme) {
        let c = contents.cursor
        guard c.isVisible, (0..<contents.rows).contains(c.row), (0..<contents.columns).contains(c.column) else { return }
        let cells = contents.screen[c.row].cells
        let cell = cells.indices.contains(c.column) ? cells[c.column] : TerminalCell()
        var box = CGRect(
            x: inset + CGFloat(c.column) * font.cell.width, y: top(of: contents.firstScreenLine + c.row),
            width: font.cell.width * CGFloat(max(cell.width, 1)), height: font.cell.height)
        guard isFirstResponder else {
            ctx.setStrokeColor(UIColor(rgb: theme.cursor).cgColor)
            ctx.stroke(box.insetBy(dx: 0.5, dy: 0.5), width: 1)
            return
        }
        ctx.setFillColor(theme.cursor)
        switch c.shape {
        case .bar: box.size.width = 2
        case .underline:
            box.origin.y = box.maxY - 2
            box.size.height = 2
        case .block: break
        }
        ctx.fill(box)
        if c.shape == .block, !cell.text.isEmpty {
            var covered = cell
            covered.style.text = .rgb(UInt8(theme.background >> 16 & 255), UInt8(theme.background >> 8 & 255), UInt8(theme.background & 255))
            covered.style.marks.subtract([.inverse, .dim])
            font.draw(ctx, [covered], theme, x: box.minX, y: box.minY)
        }
    }

    public override func becomeFirstResponder() -> Bool {
        defer { redraw(contents.cursor.row) }
        return super.becomeFirstResponder()
    }

    public override func resignFirstResponder() -> Bool {
        defer { redraw(contents.cursor.row) }
        return super.resignFirstResponder()
    }

    // MARK: Scrolling

    private func scrollBy(_ dy: CGFloat) -> Bool {
        if contents.isFullScreenProgram, !contents.wantsMouse {
            arrowRest += dy
            let n = Int(arrowRest / font.cell.height)
            arrowRest -= CGFloat(n) * font.cell.height
            for _ in 0..<min(abs(n), 50) { controller.tap(n > 0 ? .up : .down) }
            return true
        }
        guard scroll.scroll(by: dy, lineHeight: font.cell.height, historyCount: contents.history.count) else { return false }
        menu.dismissMenu()
        setNeedsDisplay()
        return true
    }

    private func scrolled(_ d: CGVector, at p: CGPoint, wheel: Bool = false) {
        if contents.wantsMouse {
            moveCell(p)
            controller.scroll(by: d, wheel: wheel)
        } else {
            _ = scrollBy(d.dy)
        }
    }

    private func startGlide(_ v: CGFloat) {
        guard !contents.wantsMouse, !UIAccessibility.isReduceMotionEnabled, let g = Glide(velocity: CGVector(dx: 0, dy: v))
        else { return settle() }
        glide = g
        lastFrame = 0
        if link == nil {
            let l = CADisplayLink(target: WeakTarget(self), selector: #selector(WeakTarget.step))
            let top = Float(window?.windowScene?.screen.maximumFramesPerSecond ?? 60)
            l.preferredFrameRateRange = CAFrameRateRange(minimum: min(30, top), maximum: top, preferred: top)
            l.add(to: .main, forMode: .common)
            link = l
        }
    }

    fileprivate func step(_ l: CADisplayLink) {
        defer { lastFrame = l.targetTimestamp }
        guard lastFrame > 0 else { return }
        guard let d = glide?.step(min(l.targetTimestamp - lastFrame, 0.05)), scrollBy(d.dy) else {
            stopGlide()
            return settle()
        }
    }

    private func stopGlide() {
        glide = nil
        link?.invalidate()
        link = nil
    }

    private func settle() {
        scroll.settle(lineHeight: font.cell.height)
        setNeedsDisplay()
    }

    public func scrollToBottom() {
        scroll.toBottom()
        setNeedsDisplay()
    }

    public func gestureRecognizer(
        _ g: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer
    ) -> Bool { g.view === self && other.view === self }

    @objc private func wheeled(_ g: UIPanGestureRecognizer) { pad(g, wheel: true) }
    @objc private func slid(_ g: UIPanGestureRecognizer) { pad(g, wheel: false) }

    private func pad(_ g: UIPanGestureRecognizer, wheel: Bool) {
        if g.state == .began { stopGlide() }
        let d = g.translation(in: self)
        g.setTranslation(.zero, in: self)
        scrolled(CGVector(dx: d.x, dy: d.y), at: g.location(in: self), wheel: wheel)
        if g.state == .ended { wheel ? settle() : startGlide(g.velocity(in: self).y) }
    }

    // MARK: Text size

    @objc private func pinchedPad(_ g: UIPinchGestureRecognizer) {
        pinch(g.scale)
        g.scale = 1
    }

    /// Text grows in whole points, so it stays crisp and the columns don't jitter.
    private func pinch(_ factor: CGFloat) {
        if pinched == 0 { pinched = controller.terminalTextSize }
        pinched = min(max(pinched * factor, 8), 40)
        let size = pinched.rounded()
        if size != controller.terminalTextSize {
            controller.terminalTextSize = size
            updateFont()
        }
    }

    // MARK: Fingers, Pencil and mouse

    public override func touchesBegan(_ touches: Set<UITouch>, with event: UIEvent?) {
        stopGlide()
        pinched = 0
        if !isFirstResponder { _ = becomeFirstResponder() }
        guard !controller.isSuspended else { return }
        for t in touches {
            if t.type == .indirectPointer {
                mouseDown(t, event)
            } else {
                run(engine.began(ObjectIdentifier(t).hashValue, at: t.location(in: self), time: t.timestamp))
            }
        }
        waitForHold()
    }

    public override func touchesMoved(_ touches: Set<UITouch>, with event: UIEvent?) {
        var moves: [(id: Int, at: CGPoint)] = []
        for t in touches {
            if t.type == .indirectPointer {
                mouseDragged(t, event)
            } else {
                finger = t.location(in: self)
                moves.append((ObjectIdentifier(t).hashValue, finger))
            }
        }
        if !moves.isEmpty { run(engine.moved(moves, time: touches.first?.timestamp ?? 0)) }
        waitForHold()
    }

    public override func touchesEnded(_ touches: Set<UITouch>, with event: UIEvent?) {
        for t in touches {
            if t.type == .indirectPointer {
                controller.setButtons([])
                mouseSelects = false
            } else {
                run(engine.ended(ObjectIdentifier(t).hashValue, at: t.location(in: self), time: t.timestamp))
            }
        }
        waitForHold()
    }

    public override func touchesCancelled(_ touches: Set<UITouch>, with event: UIEvent?) {
        run(engine.cancel())
        controller.setButtons([])
        mouseSelects = false
        waitForHold()
    }

    override func stopGestures() {
        holdTimer?.invalidate()
        holdTimer = nil
        stopGlide()
        _ = engine.cancel()
        mouseSelects = false
        setNeedsDisplay()
    }

    private func waitForHold() {
        holdTimer?.invalidate()
        holdTimer = nil
        guard let deadline = engine.deadline else { return }
        let timer = Timer(timeInterval: max(deadline - ProcessInfo.processInfo.systemUptime, 0), repeats: false) { [weak self] _ in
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
            case .click(.left, .point(let p)): tapped(p)
            case .click(_, .point(let p)): showMenu(at: p)
            case .held(let p): selection = TerminalSelection(at: position(at: p), by: .word, in: contents)
            case .drag(let p): extendSelection(to: p)
            case .drop: if let p = selectionEnd { showMenu(at: p) }
            case .pan(let d): scrolled(d, at: finger)
            case .panEnded(let v): startGlide(v.dy)
            case .scroll(let d, .point(let p)): scrolled(d, at: p)
            case .scrollEnded(let v, _): startGlide(v.dy)
            case .zoom(let factor, _, _): pinch(factor)
            default: break
            }
        }
    }

    private func tapped(_ p: CGPoint) {
        if selection != nil {
            selection = nil
            menu.dismissMenu()
        } else if contents.wantsMouse {
            moveCell(p)
            controller.click(.left)
        } else {
            controller.showsKeyboard = true
        }
    }

    private func moveCell(_ p: CGPoint) {
        let at = position(at: p)
        controller.movePointer(to: CGPoint(x: at.column, y: max(at.line - contents.firstScreenLine, 0)))
    }

    private func extendSelection(to p: CGPoint) {
        selection?.extend(to: position(at: p), in: contents)
        // Past the edge, bring more text into view.
        if p.y < inset { _ = scrollBy(font.cell.height) }
        if p.y > bounds.height - inset, scroll.above > 0 { _ = scrollBy(-font.cell.height) }
    }

    private func mouseDown(_ t: UITouch, _ event: UIEvent?) {
        let p = t.location(in: self), mask = event?.buttonMask ?? .primary
        // Shift takes the mouse back from a program that wants it.
        if contents.wantsMouse, event?.modifierFlags.contains(.shift) != true {
            moveCell(p)
            controller.setButtons(PointerButtons(rawValue: mask.rawValue))
        } else if mask.contains(.secondary) {
            showMenu(at: p)
        } else {
            menu.dismissMenu()
            mouseSelects = true
            let unit: TerminalSelection.Unit = t.tapCount == 2 ? .word : t.tapCount > 2 ? .line : .character
            // A plain click only clears; dragging starts a new selection.
            selection = unit == .character ? nil : TerminalSelection(at: position(at: p), by: unit, in: contents)
            mouseStart = position(at: p)
        }
    }

    private var mouseStart: TerminalPosition?

    private func mouseDragged(_ t: UITouch, _ event: UIEvent?) {
        let p = t.location(in: self)
        if mouseSelects {
            if selection == nil, let mouseStart, position(at: p) != mouseStart {
                selection = TerminalSelection(at: mouseStart, by: .character, in: contents)
            }
            extendSelection(to: p)
        } else if contents.wantsMouse, !controller.buttons.isEmpty {
            moveCell(p)
            controller.setButtons(PointerButtons(rawValue: event?.buttonMask.rawValue ?? 1))
        }
    }

    // MARK: Copy and paste

    private var selectionEnd: CGPoint? {
        selection.map {
            CGPoint(x: inset + CGFloat($0.end.column + 1) * font.cell.width, y: top(of: $0.end.line))
        }
    }

    private func showMenu(at p: CGPoint) {
        menu.presentEditMenu(with: UIEditMenuConfiguration(identifier: nil, sourcePoint: p))
    }

    public override func canPerformAction(_ action: Selector, withSender sender: Any?) -> Bool {
        guard !controller.isSuspended else { return false }
        switch action {
        case #selector(copy(_:)): return selection != nil
        case #selector(paste(_:)): return UIPasteboard.general.hasStrings
        case #selector(selectAll(_:)): return true
        default: return false
        }
    }

    public override func copy(_ sender: Any?) {
        guard let selection else { return }
        UIPasteboard.general.string = selection.text(in: contents)
        self.selection = nil
    }

    public override func paste(_ sender: Any?) {
        guard let text = UIPasteboard.general.string else { return }
        scrollToBottom()
        controller.paste(text)
    }

    public override func selectAll(_ sender: Any?) {
        selection = TerminalSelection(all: contents)
        showMenu(at: CGPoint(x: bounds.midX, y: bounds.midY))
    }

    // MARK: Keys

    /// Plain typing goes through the system, so accents and input methods work.
    /// Everything with Control or Option, and every key without text, goes out as a key.
    override func leavesToSystem(_ key: UIKey) -> Bool {
        if key.modifierFlags.contains(.command) { return true }
        if key.modifierFlags.contains(.control) || key.modifierFlags.contains(.alternate) { return false }
        guard controller.modifiers.isEmpty, let c = Self.typed(key.characters).unicodeScalars.first else { return false }
        return c.value >= 0x20 && c.value != 0x7F
    }

    public override func insertText(_ text: String) {
        typed()
        super.insertText(text)
    }

    public override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        if presses.contains(where: { $0.key.map { HIDKey(UInt16(truncatingIfNeeded: $0.keyCode.rawValue)).modifier == nil && !$0.modifierFlags.contains(.command) } ?? false }) {
            typed()
        }
        super.pressesBegan(presses, with: event)
    }

    /// Typing goes back to the newest line and drops the selection.
    private func typed() {
        selection = nil
        if scroll.above > 0 { scrollToBottom() }
    }

    public override var keyCommands: [UIKeyCommand]? {
        func command(_ input: String, _ title: String, _ action: Selector) -> UIKeyCommand {
            let c = UIKeyCommand(title: title, action: action, input: input, modifierFlags: .command)
            c.wantsPriorityOverSystemBehavior = true
            return c
        }
        return [
            command("+", "Bigger text", #selector(biggerText)), command("=", "Bigger text", #selector(biggerText)),
            command("-", "Smaller text", #selector(smallerText)), command("0", "Usual text size", #selector(usualText)),
        ]
    }

    @objc public func biggerText() { setTextSize(controller.terminalTextSize + 1) }
    @objc public func smallerText() { setTextSize(controller.terminalTextSize - 1) }
    @objc public func usualText() { setTextSize(14) }

    private func setTextSize(_ size: CGFloat) {
        controller.terminalTextSize = size
        updateFont()
    }

    override func settingsChanged() {
        super.settingsChanged()
        updateFont()
        if controller.isSuspended { selection = nil }
        setNeedsDisplay()
    }

    // MARK: VoiceOver

    private func setUpAccessibility() {
        isAccessibilityElement = true
        accessibilityLabel = "Terminal"
        accessibilityTraits = .updatesFrequently
        func action(_ name: String, _ run: @escaping (TerminalView) -> Void) -> UIAccessibilityCustomAction {
            UIAccessibilityCustomAction(name: name) { [weak self] _ in
                guard let self, !self.controller.isSuspended else { return false }
                run(self)
                return true
            }
        }
        accessibilityCustomActions = [
            action("Copy visible text") { UIPasteboard.general.string = $0.visibleText },
            action("Paste") { $0.paste(nil) },
            action("Bigger text") { $0.biggerText() },
            action("Smaller text") { $0.smallerText() },
        ]
    }

    var visibleText: String {
        let first = contents.firstScreenLine - Int((scroll.above / font.cell.height).rounded())
        let lines = (first..<(first + contents.rows)).map { number in
            var s = (contents[line: number]?.cells ?? []).filter { $0.width != 0 }.map { $0.text.isEmpty ? " " : $0.text }.joined()
            while s.last == " " { s.removeLast() }
            return s
        }
        return lines.joined(separator: "\n").trimmingCharacters(in: .newlines)
    }

    public override var accessibilityValue: String? {
        get { controller.isSuspended ? "Hidden" : visibleText }
        set {}
    }

    public override func accessibilityActivate() -> Bool {
        _ = becomeFirstResponder()
        controller.showsKeyboard = true
        return true
    }

    public override func accessibilityScroll(_ direction: UIAccessibilityScrollDirection) -> Bool {
        let page = bounds.height * 0.9
        return switch direction {
        case .up: scrollBy(page)
        case .down: scrollBy(-page)
        default: false
        }
    }
}

/// Keeps the display link from holding on to the view.
@MainActor
private final class WeakTarget: NSObject {
    weak var view: TerminalView?
    init(_ view: TerminalView) { self.view = view }
    @objc func step(_ link: CADisplayLink) {
        if let view { view.step(link) } else { link.invalidate() }
    }
}

extension CGContext {
    fileprivate func setFillColor(_ rgb: UInt32) { setFillColor(UIColor(rgb: rgb).cgColor) }
}

/// A fixed-width font and the shapes already looked up in it.
@MainActor
final class TerminalFont {
    let size: CGFloat, scale: CGFloat
    /// The system's Bold Text setting.
    let heavier: Bool
    /// One character's box, in whole real pixels so columns line up.
    let cell: CGSize
    private let baseline: CGFloat
    private let faces: [CTFont]
    private var glyphs: [[UnicodeScalar: CGGlyph]] = [[:], [:], [:], [:]]

    init(size: CGFloat, scale: CGFloat, heavier: Bool = false) {
        self.size = size
        self.scale = scale
        self.heavier = heavier
        func face(_ weight: UIFont.Weight, italic: Bool) -> CTFont {
            let f = UIFont.monospacedSystemFont(ofSize: size, weight: weight)
            guard italic, let d = f.fontDescriptor.withSymbolicTraits(.traitItalic) else { return f as CTFont }
            return UIFont(descriptor: d, size: size) as CTFont
        }
        let plain: UIFont.Weight = heavier ? .semibold : .regular, bold: UIFont.Weight = heavier ? .heavy : .bold
        faces = [face(plain, italic: false), face(bold, italic: false), face(plain, italic: true), face(bold, italic: true)]
        var m = CTFontGetGlyphWithName(faces[0], "M" as CFString), advance = CGSize.zero
        CTFontGetAdvancesForGlyphs(faces[0], .horizontal, &m, &advance, 1)
        func whole(_ v: CGFloat) -> CGFloat { (v * scale).rounded() / scale }
        let ascent = CTFontGetAscent(faces[0]), descent = CTFontGetDescent(faces[0])
        cell = CGSize(width: max(whole(advance.width), 1 / scale), height: max(whole((ascent + descent) * 1.08), 1))
        baseline = whole((cell.height - ascent - descent) / 2 + ascent)
    }

    /// Draws cells from `x`, `y` (top left). Neighbours in one style go in one go.
    func draw(_ ctx: CGContext, _ cells: [TerminalCell], _ theme: TerminalTheme, x: CGFloat, y: CGFloat) {
        var i = 0
        var run: [CGGlyph] = [], places: [CGPoint] = []
        while i < cells.count {
            let style = cells[i].style
            var j = i
            run.removeAll(keepingCapacity: true)
            places.removeAll(keepingCapacity: true)
            let color = theme.colors(style).text
            let face = (style.marks.contains(.bold) ? 1 : 0) + (style.marks.contains(.italic) ? 2 : 0)
            ctx.setFillColor(color)
            while j < cells.count, cells[j].style == style {
                let cell = cells[j], left = x + CGFloat(j) * self.cell.width
                if !cell.text.isEmpty, cell.text != " ", !style.marks.contains(.hidden) {
                    let box = CGRect(x: left, y: y, width: self.cell.width, height: self.cell.height)
                    if fillBlock(ctx, cell.text, box) {
                        // Drawn.
                    } else if let glyph = glyph(cell.text, face) {
                        run.append(glyph)
                        places.append(CGPoint(x: left, y: 0))
                    } else {
                        drawOther(ctx, cell, face, color, x: left, y: y)
                    }
                }
                j += 1
            }
            if !run.isEmpty {
                ctx.saveGState()
                ctx.textMatrix = .identity
                ctx.translateBy(x: 0, y: y + baseline)
                ctx.scaleBy(x: 1, y: -1)
                CTFontDrawGlyphs(faces[face], run, places, run.count, ctx)
                ctx.restoreGState()
            }
            let left = x + CGFloat(i) * cell.width, width = CGFloat(j - i) * cell.width, line = max(1, (size / 14).rounded())
            if style.marks.contains(.underline) { ctx.fill(CGRect(x: left, y: y + baseline + 2, width: width, height: line)) }
            if style.marks.contains(.strikethrough) { ctx.fill(CGRect(x: left, y: y + baseline - size * 0.28, width: width, height: line)) }
            i = j
        }
    }

    private func glyph(_ text: String, _ face: Int) -> CGGlyph? {
        let scalars = text.unicodeScalars
        guard let s = scalars.first, scalars.count == 1, s.value <= 0xFFFF else { return nil }
        if let g = glyphs[face][s] { return g == 0 ? nil : g }
        var c = UniChar(s.value), g = CGGlyph(0)
        CTFontGetGlyphsForCharacters(faces[face], &c, &g, 1)
        glyphs[face][s] = g
        return g == 0 ? nil : g
    }

    /// Accents, emoji and scripts the font doesn't have, kept inside their own cells.
    private func drawOther(_ ctx: CGContext, _ cell: TerminalCell, _ face: Int, _ color: UInt32, x: CGFloat, y: CGFloat) {
        let line = CTLineCreateWithAttributedString(NSAttributedString(
            string: cell.text, attributes: [.font: faces[face] as UIFont, .foregroundColor: UIColor(rgb: color)]))
        let room = self.cell.width * CGFloat(max(cell.width, 1))
        let width = CTLineGetTypographicBounds(line, nil, nil, nil)
        ctx.saveGState()
        ctx.clip(to: CGRect(x: x, y: y, width: room, height: self.cell.height))
        ctx.textMatrix = .identity
        ctx.translateBy(x: x, y: y + baseline)
        let fit = width > room ? room / width : 1
        ctx.scaleBy(x: fit, y: -fit)
        ctx.textPosition = CGPoint(x: max((room / fit - width) / 2, 0), y: 0)
        CTLineDraw(line, ctx)
        ctx.restoreGState()
    }

    /// Lines and blocks used for frames and bars are drawn by hand, so they join up
    /// between cells whatever the font does.
    private func fillBlock(_ ctx: CGContext, _ text: String, _ r: CGRect) -> Bool {
        guard let s = text.unicodeScalars.first, text.unicodeScalars.count == 1 else { return false }
        let e = CGFloat(1)
        switch s.value {
        case 0x2588: ctx.fill(r)
        case 0x2580: ctx.fill(CGRect(x: r.minX, y: r.minY, width: r.width, height: r.height / 2))
        case 0x2581...0x2587:
            let h = r.height * CGFloat(s.value - 0x2580) / 8
            ctx.fill(CGRect(x: r.minX, y: r.maxY - h, width: r.width, height: h))
        case 0x2589...0x258F:
            ctx.fill(CGRect(x: r.minX, y: r.minY, width: r.width * CGFloat(0x2590 - s.value) / 8, height: r.height))
        case 0x2590: ctx.fill(CGRect(x: r.midX, y: r.minY, width: r.width / 2, height: r.height))
        default:
            // left, right, up, down
            let arms: (Bool, Bool, Bool, Bool)
            switch s.value {
            case 0x2500: arms = (true, true, false, false)
            case 0x2502: arms = (false, false, true, true)
            case 0x250C: arms = (false, true, false, true)
            case 0x2510: arms = (true, false, false, true)
            case 0x2514: arms = (false, true, true, false)
            case 0x2518: arms = (true, false, true, false)
            case 0x251C: arms = (false, true, true, true)
            case 0x2524: arms = (true, false, true, true)
            case 0x252C: arms = (true, true, false, true)
            case 0x2534: arms = (true, true, true, false)
            case 0x253C: arms = (true, true, true, true)
            default: return false
            }
            let x = (r.midX * scale).rounded(.down) / scale, y = (r.midY * scale).rounded(.down) / scale
            if arms.0 || arms.1 {
                let from = arms.0 ? r.minX : x, to = arms.1 ? r.maxX : x + e
                ctx.fill(CGRect(x: from, y: y, width: to - from, height: e))
            }
            if arms.2 || arms.3 {
                let from = arms.2 ? r.minY : y, to = arms.3 ? r.maxY : y + e
                ctx.fill(CGRect(x: x, y: from, width: e, height: to - from))
            }
        }
        return true
    }
}
#endif
