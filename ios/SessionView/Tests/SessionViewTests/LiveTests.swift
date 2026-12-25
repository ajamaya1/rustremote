import CoreGraphics
import CoreVideo
import Foundation
import Metal
import Testing
@testable import SessionView

/// Full-range 4:4:4, as the decoder gives it. `rows` below `y` of a made-up screen.
private func strip(_ width: Int, y: Int, rows: Int, of height: Int) -> CVPixelBuffer {
    var made: CVPixelBuffer?
    CVPixelBufferCreate(nil, width, rows, kCVPixelFormatType_444YpCbCr8BiPlanarFullRange, [
        kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary, kCVPixelBufferMetalCompatibilityKey: true,
    ] as CFDictionary, &made)
    let b = made!
    CVPixelBufferLockBaseAddress(b, [])
    let light = CVPixelBufferGetBaseAddressOfPlane(b, 0)!.assumingMemoryBound(to: UInt8.self)
    let color = CVPixelBufferGetBaseAddressOfPlane(b, 1)!.assumingMemoryBound(to: UInt8.self)
    let (lr, cr) = (CVPixelBufferGetBytesPerRowOfPlane(b, 0), CVPixelBufferGetBytesPerRowOfPlane(b, 1))
    for r in 0..<rows {
        for x in 0..<width {
            let at = y + r
            // Rows past the screen's end are garbage that must not show.
            light[r * lr + x] = at < height ? UInt8((x * 3 + at * 5) % 200 + 20) : 255
            color[r * cr + 2 * x] = at < height ? UInt8(100 + (x / 8 + at / 8) % 50) : 255
            color[r * cr + 2 * x + 1] = at < height ? UInt8(110 + (at / 8) % 30) : 0
        }
    }
    CVPixelBufferUnlockBaseAddress(b, [])
    return b
}

@Suite struct LiveFrameTests {
    @Test func onlyWholeFramesAreShown() {
        let a = strip(32, y: 0, rows: 16, of: 24), b = strip(32, y: 16, rows: 16, of: 24)
        func show(_ height: Int, _ strips: [LiveFrame.Strip]) -> Bool {
            SessionPicture().show(LiveFrame(width: 32, height: height, strips: strips, arrived: 0))
        }
        #expect(show(24, [.init(y: 0, rows: 16, buffer: a), .init(y: 16, rows: 8, buffer: b)]))
        #expect(!show(24, [.init(y: 0, rows: 16, buffer: a)]))
        #expect(!show(24, [.init(y: 0, rows: 16, buffer: a), .init(y: 15, rows: 9, buffer: b)]))
        #expect(!show(17, [.init(y: 0, rows: 17, buffer: a)]))
        #expect(!show(24, [.init(y: 0, rows: 16, buffer: a), .init(y: 16, rows: .max, buffer: b)]))
        #expect(!show(0, []))
    }

    @Test func aDroppedFrameKeepsItsSize() {
        let p = SessionPicture()
        p.show(LiveFrame(width: 32, height: 16, strips: [.init(y: 0, rows: 16, buffer: strip(32, y: 0, rows: 16, of: 16))], arrived: 0))
        p.dropLive()
        #expect(p.size == CGSize(width: 32, height: 16))
        #expect(p.take(p.makeReader {}).live?.strips.isEmpty == true)
    }

    @Test func figuresCountEachPictureOnce() {
        let f = LiveFigures()
        f.shown(1, at: 1.010, now: 9)
        f.shown(1, at: 1.030, now: 9)
        f.shown(2, at: 0, now: 2.020)
        let got = f.take()
        #expect(got.shown == 2 && abs(got.middle - 0.02) < 1e-6)
        #expect(f.take().shown == 0)
    }
}

@MainActor
@Suite(.enabled(if: MTLCreateSystemDefaultDevice() != nil, "needs a graphics chip"))
struct LiveRendererTests {
    /// The picture in one piece and in strips, the last one cut off: the same pixels
    /// at any zoom, and never a gap.
    @Test func stripsLookLikeOnePicture() throws {
        let r = try #require(PictureRenderer())
        let (w, h) = (96, 90)
        let whole = [LiveFrame.Strip(y: 0, rows: h, buffer: strip(w, y: 0, rows: h, of: h))]
        let parts = stride(from: 0, to: h, by: 32).map {
            LiveFrame.Strip(y: $0, rows: min(32, h - $0), buffer: strip(w, y: $0, rows: 32, of: h))
        }
        #expect(parts.last?.rows == 26)
        for (side, zoom) in [(192, nil), (131, nil), (61, nil), (200, 1.37)] as [(Int, CGFloat?)] {
            func draw(_ strips: [LiveFrame.Strip]) -> [UInt8] {
                let p = SessionPicture(), reader = p.makeReader {}
                #expect(p.show(LiveFrame(width: w, height: h, strips: strips, arrived: 0)))
                let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: side, height: side, mipmapped: false)
                d.usage = [.renderTarget, .shaderRead]
                d.storageMode = .shared
                let t = r.pipelines.device.makeTexture(descriptor: d)!
                var v = Viewport()
                v.setContent(CGSize(width: w, height: h))
                let size = CGSize(width: CGFloat(side) / 2, height: CGFloat(side) / 2)
                v.setView(size, fitArea: size, displayScale: 2)
                if let zoom { v.zoom(to: zoom, around: CGPoint(x: 20, y: 30)) }
                // Pink shows through any gap.
                #expect(r.draw(p.take(reader), viewport: v, background: SIMD4(1, 0, 1, 1), into: t, waiting: true))
                var bytes = [UInt8](repeating: 0, count: side * side * 4)
                t.getBytes(&bytes, bytesPerRow: side * 4, from: MTLRegionMake2D(0, 0, side, side), mipmapLevel: 0)
                return bytes
            }
            let a = draw(whole), b = draw(parts)
            let off = zip(a, b).map { abs(Int($0) - Int($1)) }
            // Only the row at a seam may differ a little, when it lies between two pixels.
            let rows = Set(off.indices.filter { off[$0] > 2 }.map { $0 / (side * 4) })
            #expect(rows.count <= 4, "\(side): rows \(rows.sorted())")
            #expect(off.max()! < 24, "\(side): \(off.max()!)")
            #expect(Set(a).count > 50)
        }
    }

    /// The colours the desktop's own conversion gives for the same samples.
    @Test func coloursMatchTheDesktop() throws {
        let r = try #require(PictureRenderer())
        for (y, cb, cr, want) in [(100, 60, 200, [0, 79, 213]), (200, 128, 128, [200, 200, 200]), (30, 220, 90, [201, 31, 0]), (255, 128, 128, [255, 255, 255])] as [(UInt8, UInt8, UInt8, [Int])] {
            let b = strip(64, y: 0, rows: 64, of: 64)
            CVPixelBufferLockBaseAddress(b, [])
            memset(CVPixelBufferGetBaseAddressOfPlane(b, 0)!, Int32(y), CVPixelBufferGetBytesPerRowOfPlane(b, 0) * 64)
            let c = CVPixelBufferGetBaseAddressOfPlane(b, 1)!.assumingMemoryBound(to: UInt8.self)
            for i in 0..<CVPixelBufferGetBytesPerRowOfPlane(b, 1) * 64 { c[i] = i % 2 == 0 ? cb : cr }
            CVPixelBufferUnlockBaseAddress(b, [])
            let p = SessionPicture(), reader = p.makeReader {}
            p.show(LiveFrame(width: 64, height: 64, strips: [.init(y: 0, rows: 64, buffer: b)], arrived: 0))
            let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: 64, height: 64, mipmapped: false)
            d.usage = [.renderTarget, .shaderRead]
            d.storageMode = .shared
            let t = r.pipelines.device.makeTexture(descriptor: d)!
            var v = Viewport()
            v.setContent(CGSize(width: 64, height: 64))
            v.setView(CGSize(width: 32, height: 32), fitArea: CGSize(width: 32, height: 32), displayScale: 2)
            r.draw(p.take(reader), viewport: v, background: SIMD4(1, 0, 1, 1), into: t, waiting: true)
            var px = [UInt8](repeating: 0, count: 64 * 64 * 4)
            t.getBytes(&px, bytesPerRow: 256, from: MTLRegionMake2D(0, 0, 64, 64), mipmapLevel: 0)
            let got = px[(32 * 64 + 32) * 4..<(32 * 64 + 32) * 4 + 3].map(Int.init)
            #expect(zip(got, want).allSatisfy { abs($0 - $1) <= 2 }, "\(got), not \(want)")
        }
    }
}
