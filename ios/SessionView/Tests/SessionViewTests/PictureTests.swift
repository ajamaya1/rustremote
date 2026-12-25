import CoreGraphics
import CoreVideo
import Foundation
import Metal
import Testing
@testable import SessionView

private func area(_ x: Int, _ y: Int, _ w: Int, _ h: Int) -> SessionPicture.Area { .init(x: x, y: y, width: w, height: h) }

private func solid(_ w: Int, _ h: Int, _ bgr: (UInt8, UInt8, UInt8)) -> Data {
    Data((0..<w * h).flatMap { _ in [bgr.0, bgr.1, bgr.2, 0] })
}

@Suite struct PictureTests {
    @Test func badSizesAndShortDataAreRefused() {
        let p = SessionPicture()
        #expect(!p.update(area(0, 0, 1, 1), data: solid(1, 1, (0, 0, 0))))
        #expect(!p.resize(width: 0, height: 5) && !p.resize(width: 5, height: 99999))
        #expect(p.resize(width: 4, height: 4))
        #expect(!p.update(area(0, 0, 2, 2), data: Data(count: 15)))
        #expect(!p.update(area(0, 0, 2, 2), data: Data(count: 16), bytesPerRow: 4))
        #expect(!p.update(area(0, 0, -2, 2), data: Data(count: 16)))
        #expect(p.update(area(0, 0, 2, 2), data: Data(count: 16)))
        // Outside: fine, but nothing to do.
        #expect(p.update(area(3, 3, 2, 2), data: Data(count: 16)))
        #expect(p.update(area(-9, 0, 2, 2), data: Data(count: 16)))
        #expect(p.update(area(.max, .max, 2, 2), data: Data(count: 16)))
    }

    @Test func changesReachEveryReaderOnce() {
        final class Count: @unchecked Sendable { var n = 0 }
        let p = SessionPicture(), count = Count()
        p.resize(width: 100, height: 100)
        let a = p.makeReader { count.n += 1 }, b = p.makeReader {}
        #expect(p.take(a).dirty == [area(0, 0, 100, 100)])
        p.update(area(1, 1, 2, 2), data: Data(count: 16))
        p.update(area(5, 5, 2, 2), data: Data(count: 16))
        #expect(count.n == 1)
        #expect(p.take(a).dirty == [area(1, 1, 2, 2), area(5, 5, 2, 2)])
        #expect(p.take(a).dirty.isEmpty)
        #expect(p.take(b).dirty == [area(0, 0, 100, 100)])
    }

    @Test func theDirtyListStaysShort() {
        var list: [SessionPicture.Area] = []
        for i in 0..<33 { SessionPicture.add(area(i * 3, 0, 2, 2), to: &list) }
        #expect(list == [area(0, 0, 98, 2)])
        SessionPicture.add(area(4, 0, 1, 1), to: &list)
        #expect(list.count == 1)
    }

    @Test func videoColoursAreRight() {
        func rgb(_ m: VideoColor, _ y: Float, _ cb: Float, _ cr: Float) -> [Float] {
            let v = SIMD4<Float>(y, cb, cr, 1)
            return [m.red, m.green, m.blue].map { ($0 * v).sum() }
        }
        func near(_ a: [Float], _ b: [Float]) -> Bool { zip(a, b).allSatisfy { abs($0 - $1) < 0.012 } }
        let hd = VideoColor(matrix: nil, height: 1080, deep: false, full: false)
        #expect(near(rgb(hd, 235 / 255, 128 / 255, 128 / 255), [1, 1, 1]))
        #expect(near(rgb(hd, 16 / 255, 128 / 255, 128 / 255), [0, 0, 0]))
        // Pure red in HD video.
        #expect(near(rgb(hd, 63 / 255, 102 / 255, 240 / 255), [1, 0, 0]))
        let deep = VideoColor(matrix: nil, height: 1080, deep: true, full: false)
        #expect(near(rgb(deep, 940 * 64 / 65535, 512 * 64 / 65535, 512 * 64 / 65535), [1, 1, 1]))
        let full = VideoColor(matrix: nil, height: 1080, deep: false, full: true)
        #expect(near(rgb(full, 1, 128 / 255, 128 / 255), [1, 1, 1]))
    }
}

/// Draws to a texture and looks at the pixels.
@MainActor
@Suite(.enabled(if: MTLCreateSystemDefaultDevice() != nil, "needs a graphics chip"))
struct RendererTests {
    private func draw(_ picture: SessionPicture, _ r: PictureRenderer, _ reader: SessionPicture.Reader, _ w: Int, _ h: Int,
                      zoom: CGFloat? = nil) -> [[UInt8]] {
        let d = MTLTextureDescriptor.texture2DDescriptor(pixelFormat: .bgra8Unorm, width: w, height: h, mipmapped: false)
        d.usage = [.renderTarget, .shaderRead]
        d.storageMode = .shared
        let t = r.pipelines.device.makeTexture(descriptor: d)!
        let frame = picture.take(reader)
        var v = Viewport()
        v.setContent(CGSize(width: frame.width, height: frame.height))
        let size = CGSize(width: CGFloat(w) / 2, height: CGFloat(h) / 2)
        v.setView(size, fitArea: size, displayScale: 2)
        if let zoom { v.zoom(to: zoom, around: .zero) }
        #expect(r.draw(frame, viewport: v, background: SIMD4(0, 0, 1, 1), into: t, waiting: true))
        var bytes = [UInt8](repeating: 0, count: w * h * 4)
        t.getBytes(&bytes, bytesPerRow: w * 4, from: MTLRegionMake2D(0, 0, w, h), mipmapLevel: 0)
        return stride(from: 0, to: bytes.count, by: 4).map { Array(bytes[$0..<$0 + 4]) }
    }

    @Test func pixelsStaySharpAndInPlace() throws {
        let r = try #require(PictureRenderer()), p = SessionPicture()
        p.resize(width: 4, height: 2)
        let reader = p.makeReader {}
        // One red pixel at (1, 0), one green at (3, 1).
        p.update(area(1, 0, 1, 1), data: solid(1, 1, (0, 0, 255)))
        p.update(area(3, 1, 1, 1), data: solid(1, 1, (0, 255, 0)))
        // 4 by 2 into 16 by 16: four times as big, with blue bars above and below.
        let px = draw(p, r, reader, 16, 16)
        func at(_ x: Int, _ y: Int) -> [UInt8] { px[y * 16 + x] }
        #expect(at(0, 0) == [255, 0, 0, 255] && at(15, 15) == [255, 0, 0, 255])
        #expect(at(0, 4) == [0, 0, 0, 255])
        for x in 4..<8 { for y in 4..<8 { #expect(at(x, y) == [0, 0, 255, 255], "\(x),\(y)") } }
        for x in 12..<16 { for y in 8..<12 { #expect(at(x, y) == [0, 255, 0, 255], "\(x),\(y)") } }
        #expect(at(3, 4) == [0, 0, 0, 255] && at(8, 4) == [0, 0, 0, 255])
    }

    @Test func onlyChangesAreSentLater() throws {
        let r = try #require(PictureRenderer()), p = SessionPicture()
        p.resize(width: 8, height: 8)
        let reader = p.makeReader {}
        p.update(area(0, 0, 8, 8), data: solid(8, 8, (10, 20, 30)))
        #expect(draw(p, r, reader, 8, 8).allSatisfy { $0 == [10, 20, 30, 255] })
        p.update(area(2, 2, 1, 1), data: solid(1, 1, (200, 0, 0)))
        let px = draw(p, r, reader, 8, 8)
        #expect(px[2 * 8 + 2] == [200, 0, 0, 255] && px.filter { $0 == [10, 20, 30, 255] }.count == 63)
        // A new size starts black.
        p.resize(width: 4, height: 4)
        #expect(draw(p, r, reader, 4, 4).allSatisfy { $0 == [0, 0, 0, 255] })
    }

    @Test func videoFramesShow() throws {
        let r = try #require(PictureRenderer()), p = SessionPicture()
        let reader = p.makeReader {}
        for format in [kCVPixelFormatType_32BGRA, kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange] {
            var made: CVPixelBuffer?
            CVPixelBufferCreate(nil, 64, 64, format, [
                kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary, kCVPixelBufferMetalCompatibilityKey: true,
            ] as CFDictionary, &made)
            let b = try #require(made)
            CVPixelBufferLockBaseAddress(b, [])
            if format == kCVPixelFormatType_32BGRA {
                memset(CVPixelBufferGetBaseAddress(b)!, 200, CVPixelBufferGetDataSize(b))
            } else {
                memset(CVPixelBufferGetBaseAddressOfPlane(b, 0)!, 235, CVPixelBufferGetBytesPerRowOfPlane(b, 0) * 64)
                memset(CVPixelBufferGetBaseAddressOfPlane(b, 1)!, 128, CVPixelBufferGetBytesPerRowOfPlane(b, 1) * 32)
            }
            CVPixelBufferUnlockBaseAddress(b, [])
            p.show(b)
            let want: UInt8 = format == kCVPixelFormatType_32BGRA ? 200 : 255
            let px = draw(p, r, reader, 64, 64)
            #expect(px.allSatisfy { $0[0] >= want - 1 && $0[1] >= want - 1 && $0[2] >= want - 1 }, "\(px[0])")
        }
    }
}
