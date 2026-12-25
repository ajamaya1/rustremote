import Observation
import SessionView
import UIKit

/// A drawn 1920 by 1200 desktop. Clicks leave a mark, and a small clock keeps moving,
/// so both big and small updates are exercised.
@MainActor
@Observable
final class FakeDesktop: SessionLink {
    let controller = SessionController()
    let picture = SessionPicture()
    var log = ""
    @ObservationIgnored private let canvas: CGContext
    @ObservationIgnored private var timer: Timer?
    @ObservationIgnored private var ticks = 0
    private let width = 1920, height = 1200

    init() {
        canvas = CGContext(
            data: nil, width: 1920, height: 1200, bitsPerComponent: 8, bytesPerRow: 1920 * 4,
            space: CGColorSpace(name: CGColorSpace.sRGB)!,
            bitmapInfo: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)!
        canvas.translateBy(x: 0, y: 1200)
        canvas.scaleBy(x: 1, y: -1)
        controller.link = self
        picture.resize(width: width, height: height)
        drawDesktop()
        controller.movePointer(to: CGPoint(x: 960, y: 600))
        log = ""
        timer = Timer.scheduledTimer(withTimeInterval: 1.0 / 30, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
    }

    private func note(_ s: String) { log = String((log + " " + s).suffix(400)) }

    func pointer(_ e: PointerEvent) {
        let at = "\(Int(e.position.x)),\(Int(e.position.y))"
        switch e.action {
        case .move: if !e.buttons.isEmpty { mark(e.position, .systemOrange, 4) }
        case .down(let b):
            note("press\(b.rawValue)@\(at)")
            mark(e.position, b == .left ? .systemRed : .systemPurple, 9)
        case .up(let b): note("release\(b.rawValue)@\(at)")
        case .scroll(let s): if s.stepsY != 0 { note("scroll:\(s.stepsY)") }
        }
    }

    func key(_ e: KeyEvent) { note(describe(e)) }
    func text(_ text: String) { note("text:\(text)") }
    func resized(_ size: SessionSize) { print("size", size.pixelWidth, size.pixelHeight) }

    // MARK: Drawing

    private func draw(_ r: CGRect, _ body: () -> Void) {
        UIGraphicsPushContext(canvas)
        body()
        UIGraphicsPopContext()
        let r = r.integral.intersection(CGRect(x: 0, y: 0, width: width, height: height))
        guard !r.isEmpty, let data = canvas.data else { return }
        let area = SessionPicture.Area(x: Int(r.minX), y: Int(r.minY), width: Int(r.width), height: Int(r.height))
        let row = canvas.bytesPerRow, start = area.y * row + area.x * 4
        picture.update(area, bytes: UnsafeRawBufferPointer(start: data + start, count: row * height - start), bytesPerRow: row)
    }

    private func mark(_ p: CGPoint, _ color: UIColor, _ size: CGFloat) {
        let r = CGRect(x: p.x - size, y: p.y - size, width: size * 2, height: size * 2)
        draw(r) {
            color.setFill()
            UIBezierPath(ovalIn: r).fill()
        }
    }

    private func words(_ s: String, _ x: CGFloat, _ y: CGFloat, _ size: CGFloat, _ color: UIColor = .black, mono: Bool = false) {
        let font = mono ? UIFont.monospacedSystemFont(ofSize: size, weight: .regular) : UIFont.systemFont(ofSize: size)
        (s as NSString).draw(at: CGPoint(x: x, y: y), withAttributes: [.font: font, .foregroundColor: color])
    }

    private func tick() {
        ticks += 1
        let r = CGRect(x: 1700, y: 0, width: 220, height: 30)
        draw(r) {
            UIColor(white: 0.94, alpha: 1).setFill()
            UIRectFill(r)
            words(String(format: "%06.2f", Double(ticks) / 30), 1800, 4, 18, .black, mono: true)
            UIColor.darkGray.setFill()
            UIRectFill(CGRect(x: 1710 + CGFloat(ticks % 70), y: 10, width: 10, height: 10))
        }
    }

    private func drawDesktop() {
        draw(CGRect(x: 0, y: 0, width: width, height: height)) {
            UIColor(red: 0.62, green: 0.69, blue: 0.77, alpha: 1).setFill()
            UIRectFill(CGRect(x: 0, y: 0, width: width, height: height))
            UIColor(white: 0.94, alpha: 1).setFill()
            UIRectFill(CGRect(x: 0, y: 0, width: width, height: 30))
            words("Finder   File   Edit   View   Window   Help", 16, 4, 17)

            @MainActor func window(_ r: CGRect, _ title: String) {
                UIColor(white: 0.55, alpha: 1).setFill()
                UIRectFill(r.insetBy(dx: -1, dy: -1))
                UIColor.white.setFill()
                UIRectFill(r)
                UIColor(white: 0.9, alpha: 1).setFill()
                UIRectFill(CGRect(x: r.minX, y: r.minY, width: r.width, height: 34))
                for (i, c) in [UIColor.systemRed, .systemYellow, .systemGreen].enumerated() {
                    c.setFill()
                    UIBezierPath(ovalIn: CGRect(x: r.minX + 12 + CGFloat(i) * 22, y: r.minY + 10, width: 14, height: 14)).fill()
                }
                words(title, r.midX - 60, r.minY + 6, 17)
            }

            window(CGRect(x: 120, y: 110, width: 900, height: 620), "Test text")
            for (i, size) in [9, 10, 11, 12, 13, 14, 16, 18, 22].enumerated() {
                words("\(size) px: The quick brown fox jumps over the lazy dog 0123456789", 150, 165 + CGFloat(i) * 32, CGFloat(size))
            }
            for i in 0..<8 {
                words("let value\(i) = \(i * 17) // fixed width text at 13 pixels", 150, 480 + CGFloat(i) * 22, 13, .darkGray, mono: true)
            }

            window(CGRect(x: 1080, y: 200, width: 700, height: 500), "Lines and colours")
            // One pixel lines and a one pixel checkerboard show any blur at once.
            UIColor.black.setFill()
            for i in 0..<60 { UIRectFill(CGRect(x: 1110 + i * 4, y: 260, width: 1, height: 160)) }
            for i in 0..<40 { UIRectFill(CGRect(x: 1380, y: 260 + i * 4, width: 160, height: 1)) }
            for y in 0..<80 { for x in 0..<80 where (x + y) % 2 == 0 { UIRectFill(CGRect(x: 1580 + x, y: 260 + y, width: 1, height: 1)) } }
            for (i, c) in [UIColor.red, .green, .blue, .cyan, .magenta, .yellow, .black].enumerated() {
                c.setFill()
                UIRectFill(CGRect(x: 1110 + i * 90, y: 460, width: 80, height: 80))
            }
            for i in 0..<64 {
                UIColor(white: CGFloat(i) / 63, alpha: 1).setFill()
                UIRectFill(CGRect(x: 1110 + i * 10, y: 570, width: 10, height: 60))
            }

            window(CGRect(x: 420, y: 790, width: 1000, height: 330), "Buttons")
            for i in 0..<4 {
                UIColor(white: 0.88, alpha: 1).setFill()
                UIBezierPath(roundedRect: CGRect(x: 460 + i * 230, y: 880, width: 200, height: 60), cornerRadius: 10).fill()
                words("Button \(i + 1)", 520 + CGFloat(i) * 230, 896, 20)
            }
            // Marks each corner, to see that nothing is cut off.
            UIColor.systemRed.setFill()
            for (x, y) in [(0, 30), (width - 12, 30), (0, height - 12), (width - 12, height - 12)] {
                UIRectFill(CGRect(x: x, y: y, width: 12, height: 12))
            }
        }
    }
}
