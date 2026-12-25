// Makes the app icon from assets/icon.png: the same picture without the rounded
// corners and the clear border, which iOS adds and doesn't allow.
// Run on a Mac, in ios/: swift make-icon.swift
import AppKit
import ImageIO
import UniformTypeIdentifiers

let source = CGImageSourceCreateWithURL(URL(fileURLWithPath: "../assets/icon.png") as CFURL, nil)!
let old = CGImageSourceCreateImageAtIndex(source, 0, nil)!
let side = 1024, rgb = CGColorSpace(name: CGColorSpace.sRGB)!
let c = CGContext(data: nil, width: side, height: side, bitsPerComponent: 8, bytesPerRow: 0, space: rgb,
                  bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)!
// The tile is 824 pixels wide with a border of 100. Its gradient runs top to bottom.
let grow = CGFloat(side) / 824
func colour(_ y: Int) -> CGColor {
    let pixel = NSBitmapImageRep(cgImage: old).colorAt(x: 512, y: y)!.usingColorSpace(.sRGB)!
    return CGColor(srgbRed: pixel.redComponent, green: pixel.greenComponent, blue: pixel.blueComponent, alpha: 1)
}
let gradient = CGGradient(colorsSpace: rgb, colors: [colour(104), colour(919)] as CFArray, locations: [0, 1])!
c.drawLinearGradient(gradient, start: CGPoint(x: 0, y: side), end: .zero, options: [])
// Only the middle, so the old rounded corners don't show.
c.clip(to: CGRect(x: 140, y: 140, width: 744, height: 744))
c.interpolationQuality = .high
c.draw(old, in: CGRect(x: -100 * grow, y: -100 * grow, width: 1024 * grow, height: 1024 * grow))
let out = URL(fileURLWithPath: "RustRemote/Assets.xcassets/AppIcon.appiconset/icon.png")
let file = CGImageDestinationCreateWithURL(out as CFURL, UTType.png.identifier as CFString, 1, nil)!
CGImageDestinationAddImage(file, c.makeImage()!, nil)
precondition(CGImageDestinationFinalize(file))
