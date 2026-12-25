// Draws the app icon: assets/icon.png again, but filling the whole square. iOS
// rounds the corners itself and allows no transparency.
// Run on a Mac, in ios/: swift make-icon.swift
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

let side = 1024, rgb = CGColorSpace(name: CGColorSpace.sRGB)!
let c = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0, space: rgb,
                  bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
func colour(_ v: Int) -> CGColor {
    CGColor(srgbRed: CGFloat(v >> 16) / 255, green: CGFloat(v >> 8 & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: 1)
}
// The desktop icon's shapes and coordinates, from the top left.
c.translateBy(x: 0, y: 1024)
c.scaleBy(x: 1, y: -1)
let gradient = CGGradient(colorsSpace: rgb, colors: [colour(0x26385C), colour(0x101930)] as CFArray, locations: [0, 1])!
c.drawLinearGradient(gradient, start: .zero, end: CGPoint(x: 0, y: 1024), options: [])
// A little larger, and in the middle.
c.translateBy(x: 512, y: 512)
c.scaleBy(x: 1.13, y: 1.13)
c.translateBy(x: -512, y: -517)
func box(_ x: CGFloat, _ y: CGFloat, _ x2: CGFloat, _ y2: CGFloat, _ r: CGFloat, _ v: Int) {
    c.setFillColor(colour(v))
    c.addPath(CGPath(roundedRect: CGRect(x: x, y: y, width: x2 - x, height: y2 - y), cornerWidth: r, cornerHeight: r, transform: nil))
    c.fillPath()
}
box(226, 268, 798, 666, 46, 0xE6EDF5)
box(262, 304, 762, 630, 18, 0x101722)
box(462, 660, 562, 730, 0, 0xE6EDF5)
box(372, 726, 652, 766, 20, 0xE6EDF5)
c.setStrokeColor(colour(0xF07430))
c.setLineWidth(38)
c.setLineCap(.round)
c.setLineJoin(.round)
c.addLines(between: [CGPoint(x: 342, y: 390), CGPoint(x: 421, y: 467), CGPoint(x: 342, y: 544)])
c.strokePath()
c.addLines(between: [CGPoint(x: 472, y: 548), CGPoint(x: 592, y: 548)])
c.strokePath()

let out = URL(fileURLWithPath: "RustRemote/Assets.xcassets/AppIcon.appiconset/icon.png")
let file = CGImageDestinationCreateWithURL(out as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(file, c.makeImage()!, nil)
precondition(CGImageDestinationFinalize(file))
