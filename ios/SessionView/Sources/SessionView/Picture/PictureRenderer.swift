import CoreGraphics
import CoreVideo
import Metal
import simd

/// Draws a `SessionPicture` with Metal. It works on any texture, so tests can check
/// real pixels without a screen.
@MainActor
final class PictureRenderer {
    /// Matches `Uniforms` in the shader.
    private struct Uniforms {
        var corners: SIMD4<Float>
        var size: SIMD2<Float>
        var scale: Float
        /// The part of the texture's height to show.
        var part: Float = 1
        var red = SIMD4<Float>.zero
        var green = SIMD4<Float>.zero
        var blue = SIMD4<Float>.zero
    }

    static let shared = MTLCreateSystemDefaultDevice().flatMap { try? PictureRenderer.Pipelines($0) }

    /// Built once and shared by every session.
    final class Pipelines {
        let device: MTLDevice
        let queue: MTLCommandQueue
        let rgb: MTLRenderPipelineState
        let video: MTLRenderPipelineState

        init(_ device: MTLDevice) throws {
            self.device = device
            guard let queue = device.makeCommandQueue() else { throw CancellationError() }
            self.queue = queue
            // Built from text, so the package doesn't need Xcode's optional Metal tools.
            let library = try device.makeLibrary(source: shader, options: nil)
            func make(_ fragment: String) throws -> MTLRenderPipelineState {
                let d = MTLRenderPipelineDescriptor()
                d.vertexFunction = library.makeFunction(name: "corner")
                d.fragmentFunction = library.makeFunction(name: fragment)
                d.colorAttachments[0].pixelFormat = .bgra8Unorm
                return try device.makeRenderPipelineState(descriptor: d)
            }
            rgb = try make("picture")
            video = try make("video")
        }
    }

    let pipelines: Pipelines
    private var texture: MTLTexture?
    private var buffer: MTLBuffer?
    private var memory: SessionPicture.Memory?
    private var cache: CVMetalTextureCache?

    init?() {
        guard let p = Self.shared else { return nil }
        pipelines = p
        CVMetalTextureCacheCreate(nil, nil, p.device, nil, &cache)
    }

    /// Draws into `target`, leaving `background` around the picture. False if there was
    /// nothing to draw with, and then the frame's changes have to be asked for again.
    @discardableResult
    func draw(
        _ frame: SessionPicture.Frame, viewport: Viewport, background: SIMD4<Double>, into target: MTLTexture,
        presenting drawable: (any MTLDrawable)? = nil, waiting: Bool = false
    ) -> Bool {
        guard let commands = pipelines.queue.makeCommandBuffer() else { return false }
        let ready = frame.video != nil || frame.live != nil || upload(frame, commands)

        let pass = MTLRenderPassDescriptor()
        pass.colorAttachments[0].texture = target
        pass.colorAttachments[0].loadAction = .clear
        pass.colorAttachments[0].storeAction = .store
        pass.colorAttachments[0].clearColor = MTLClearColor(
            red: background.x, green: background.y, blue: background.z, alpha: background.w)
        guard let encoder = commands.makeRenderCommandEncoder(descriptor: pass) else { return false }

        if viewport.isReady {
            let f = viewport.frame, w = viewport.displayScale * 2 / CGFloat(target.width)
            let h = viewport.displayScale * 2 / CGFloat(target.height)
            var u = Uniforms(
                corners: SIMD4(Float(f.minX * w - 1), Float(1 - f.minY * h), Float(f.maxX * w - 1), Float(1 - f.maxY * h)),
                size: SIMD2(Float(frame.width), Float(frame.height)),
                scale: Float(viewport.scale * viewport.displayScale))
            var drawn = false
            if let live = frame.live {
                drawLive(live, u, encoder, commands)
            } else if let video = frame.video {
                drawn = setVideo(video, &u, encoder, commands)
            } else if let texture {
                encoder.setRenderPipelineState(pipelines.rgb)
                encoder.setFragmentTexture(texture, index: 0)
                drawn = true
            }
            if drawn {
                quad(&u, encoder)
            }
        }
        encoder.endEncoding()
        if let drawable { commands.present(drawable) }
        commands.commit()
        if waiting { commands.waitUntilCompleted() }
        return ready
    }

    private func quad(_ u: inout Uniforms, _ encoder: MTLRenderCommandEncoder) {
        encoder.setVertexBytes(&u, length: MemoryLayout<Uniforms>.stride, index: 0)
        encoder.setFragmentBytes(&u, length: MemoryLayout<Uniforms>.stride, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
    }

    /// Each strip straight from the decoder's memory, in its place in the whole picture.
    private func drawLive(_ live: LiveFrame, _ whole: Uniforms, _ encoder: MTLRenderCommandEncoder, _ commands: MTLCommandBuffer) {
        // Neighbours get the very same number for their common edge, so there is no gap.
        func edge(_ y: Int) -> Float { whole.corners.y + (whole.corners.w - whole.corners.y) * (Float(y) / Float(live.height)) }
        for s in live.strips {
            var u = whole
            u.corners.y = edge(s.y)
            u.corners.w = edge(s.y + s.rows)
            u.size = SIMD2(Float(live.width), Float(CVPixelBufferGetHeight(s.buffer)))
            u.part = Float(s.rows) / u.size.y
            // A Mac's video always has HD colours, whatever the height of a strip.
            if setVideo(s.buffer, &u, encoder, commands, matrix: kCVImageBufferYCbCrMatrix_ITU_R_709_2 as String) {
                quad(&u, encoder)
            }
        }
    }

    /// Frees the graphics memory of a hidden session. The picture itself is kept.
    func dropTextures() {
        texture = nil
        buffer = nil
        memory = nil
        if let cache { CVMetalTextureCacheFlush(cache, 0) }
    }

    /// Copies the changed rectangles to the texture, on the graphics chip.
    private func upload(_ frame: SessionPicture.Frame, _ commands: MTLCommandBuffer) -> Bool {
        guard let new = frame.memory else {
            dropTextures()
            return true
        }
        if new !== memory {
            let d = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .bgra8Unorm, width: new.width, height: new.height, mipmapped: false)
            d.usage = .shaderRead
            d.storageMode = .private
            texture = pipelines.device.makeTexture(descriptor: d)
            // The buffer keeps the pixels alive until the graphics chip is done with them.
            buffer = pipelines.device.makeBuffer(
                bytesNoCopy: new.base, length: new.length, options: .storageModeShared,
                deallocator: { _, _ in withExtendedLifetime(new) {} })
            memory = texture != nil && buffer != nil ? new : nil
        }
        guard let texture, let buffer else { return false }
        guard !frame.dirty.isEmpty else { return true }
        guard let blit = commands.makeBlitCommandEncoder() else { return false }
        for a in frame.dirty {
            blit.copy(
                from: buffer, sourceOffset: a.y * new.bytesPerRow + a.x * 4, sourceBytesPerRow: new.bytesPerRow,
                sourceBytesPerImage: new.bytesPerRow * a.height,
                sourceSize: MTLSize(width: a.width, height: a.height, depth: 1),
                to: texture, destinationSlice: 0, destinationLevel: 0,
                destinationOrigin: MTLOrigin(x: a.x, y: a.y, z: 0))
        }
        blit.endEncoding()
        return true
    }

    // MARK: Video

    private func setVideo(
        _ video: CVPixelBuffer, _ u: inout Uniforms, _ encoder: MTLRenderCommandEncoder, _ commands: MTLCommandBuffer,
        matrix: String? = nil
    ) -> Bool {
        guard let cache else { return false }
        func plane(_ index: Int, _ format: MTLPixelFormat, _ w: Int, _ h: Int) -> MTLTexture? {
            var out: CVMetalTexture?
            CVMetalTextureCacheCreateTextureFromImage(nil, cache, video, nil, format, w, h, index, &out)
            guard let out, let texture = CVMetalTextureGetTexture(out) else { return nil }
            // Both have to outlive the drawing, or the decoder may reuse the memory.
            let keep = Kept(value: (out, video))
            commands.addCompletedHandler { _ in withExtendedLifetime(keep) {} }
            return texture
        }

        let format = CVPixelBufferGetPixelFormatType(video)
        if format == kCVPixelFormatType_32BGRA {
            guard let t = plane(0, .bgra8Unorm, CVPixelBufferGetWidth(video), CVPixelBufferGetHeight(video)) else { return false }
            encoder.setRenderPipelineState(pipelines.rgb)
            encoder.setFragmentTexture(t, index: 0)
            return true
        }

        let deep: Bool, full: Bool
        switch format {
        case kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange, kCVPixelFormatType_422YpCbCr8BiPlanarVideoRange,
             kCVPixelFormatType_444YpCbCr8BiPlanarVideoRange: (deep, full) = (false, false)
        case kCVPixelFormatType_420YpCbCr8BiPlanarFullRange, kCVPixelFormatType_422YpCbCr8BiPlanarFullRange,
             kCVPixelFormatType_444YpCbCr8BiPlanarFullRange: (deep, full) = (false, true)
        case kCVPixelFormatType_420YpCbCr10BiPlanarVideoRange, kCVPixelFormatType_422YpCbCr10BiPlanarVideoRange,
             kCVPixelFormatType_444YpCbCr10BiPlanarVideoRange: (deep, full) = (true, false)
        case kCVPixelFormatType_420YpCbCr10BiPlanarFullRange, kCVPixelFormatType_422YpCbCr10BiPlanarFullRange,
             kCVPixelFormatType_444YpCbCr10BiPlanarFullRange: (deep, full) = (true, true)
        default: return false
        }
        guard
            let light = plane(0, deep ? .r16Unorm : .r8Unorm,
                              CVPixelBufferGetWidthOfPlane(video, 0), CVPixelBufferGetHeightOfPlane(video, 0)),
            let color = plane(1, deep ? .rg16Unorm : .rg8Unorm,
                              CVPixelBufferGetWidthOfPlane(video, 1), CVPixelBufferGetHeightOfPlane(video, 1))
        else { return false }

        let name = matrix ?? CVBufferCopyAttachment(video, kCVImageBufferYCbCrMatrixKey, nil) as? String
        let m = VideoColor(matrix: name, height: CVPixelBufferGetHeight(video), deep: deep, full: full)
        u.red = m.red
        u.green = m.green
        u.blue = m.blue
        encoder.setRenderPipelineState(pipelines.video)
        encoder.setFragmentTexture(light, index: 0)
        encoder.setFragmentTexture(color, index: 1)
        return true
    }

    private struct Kept: @unchecked Sendable { let value: (CVMetalTexture, CVPixelBuffer) }
}

/// Rows that turn (brightness, blue difference, red difference, 1) into red, green and blue.
struct VideoColor: Equatable {
    var red, green, blue: SIMD4<Float>

    init(matrix: String?, height: Int, deep: Bool, full: Bool) {
        let sd: (Float, Float) = (0.299, 0.114), hd: (Float, Float) = (0.2126, 0.0722)
        // Not marked: small pictures are usually the older standard.
        var (kr, kb) = height < 720 ? sd : hd
        if matrix == kCVImageBufferYCbCrMatrix_ITU_R_601_4 as String { (kr, kb) = sd }
        if matrix == kCVImageBufferYCbCrMatrix_ITU_R_709_2 as String { (kr, kb) = hd }
        if matrix == kCVImageBufferYCbCrMatrix_ITU_R_2020 as String { (kr, kb) = (0.2627, 0.0593) }
        let kg = 1 - kr - kb
        // 10-bit samples sit in the top bits of 16.
        let unit: Float = deep ? 64 * 4 / 65535 : 1 / 255
        let top: Float = deep ? 1023 * 64 / 65535 : 1
        let y0 = full ? 0 : 16 * unit, half = 128 * unit
        let ys = 1 / (full ? top : 219 * unit), cs = 1 / (full ? top : 224 * unit)
        func row(_ cb: Float, _ cr: Float) -> SIMD4<Float> {
            SIMD4(ys, cb * cs, cr * cs, -y0 * ys - half * (cb + cr) * cs)
        }
        red = row(0, 2 * (1 - kr))
        green = row(-2 * kb * (1 - kb) / kg, -2 * kr * (1 - kr) / kg)
        blue = row(2 * (1 - kb), 0)
    }
}

/// Enlarged pixels keep crisp edges one real pixel wide, so text stays sharp at any
/// zoom. Reduced pictures are averaged, so thin lines don't come and go.
private let shader = """
#include <metal_stdlib>
using namespace metal;

struct Uniforms { float4 corners; float2 size; float scale; float part; float4 red, green, blue; };
struct Point { float4 position [[position]]; float2 uv; };

vertex Point corner(uint i [[vertex_id]], constant Uniforms &u [[buffer(0)]]) {
    float2 c = float2(i & 1, i >> 1);
    return { float4(mix(u.corners.xy, u.corners.zw, c), 0, 1), float2(c.x, c.y * u.part) };
}

constexpr sampler smooth(filter::linear, address::clamp_to_edge);

static float4 pick(texture2d<float> t, float2 uv, float2 size, float part) {
    return t.sample(smooth, float2(uv.x, min(uv.y, part - 0.5 / size.y)));
}

static float4 read(texture2d<float> t, float2 uv, float2 size, float scale, float part) {
    if (scale >= 1) {
        float2 p = uv * size, seam = floor(p + 0.5);
        return pick(t, (seam + clamp((p - seam) * scale, -0.5, 0.5)) / size, size, part);
    }
    float2 d = 0.25 / scale * saturate((0.8 - scale) * 4) / size;
    return 0.25 * (pick(t, uv + float2(d.x, d.y), size, part) + pick(t, uv + float2(-d.x, d.y), size, part)
                 + pick(t, uv + float2(d.x, -d.y), size, part) + pick(t, uv - d, size, part));
}

fragment float4 picture(Point in [[stage_in]], constant Uniforms &u [[buffer(0)]],
                        texture2d<float> t [[texture(0)]]) {
    return float4(read(t, in.uv, u.size, u.scale, u.part).rgb, 1);
}

fragment float4 video(Point in [[stage_in]], constant Uniforms &u [[buffer(0)]],
                      texture2d<float> light [[texture(0)]], texture2d<float> color [[texture(1)]]) {
    // Colours in full size stay as sharp as the brightness.
    float2 c = color.get_width() == light.get_width() && color.get_height() == light.get_height()
        ? read(color, in.uv, u.size, u.scale, u.part).rg : color.sample(smooth, in.uv).rg;
    float4 v = float4(read(light, in.uv, u.size, u.scale, u.part).r, c, 1);
    return float4(saturate(float3(dot(v, u.red), dot(v, u.green), dot(v, u.blue))), 1);
}
"""
