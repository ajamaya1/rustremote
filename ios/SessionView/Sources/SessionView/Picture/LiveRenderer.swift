import CoreVideo
import Metal
import simd

/// Draws live video straight from the decoder's memory, a strip at a time. Where two
/// strips meet, the colours blend as if they were one picture.
extension PictureRenderer {
    /// Matches `Live` in the shader.
    private struct Uniforms {
        var corners: SIMD4<Float>
        /// Of the strip's texture, and the rows of it to show.
        var size: SIMD2<Float>
        var rows: Float
        var scale: Float
        /// 1 if there is a strip above, and below.
        var beside: SIMD2<Float>
        var red, green, blue: SIMD4<Float>
    }

    private struct Planes {
        let light, color: MTLTexture
    }

    private struct Kept: @unchecked Sendable { let value: [Any] }

    /// `corners`: of the whole picture. False if it couldn't be drawn.
    func drawLive(
        _ live: LiveFrame, corners: SIMD4<Float>, scale: Float, _ encoder: MTLRenderCommandEncoder, _ commands: MTLCommandBuffer
    ) -> Bool {
        guard let cache else { return false }
        // Everything has to outlive the drawing, or the decoder may reuse the memory.
        var kept: [Any] = [live]
        func plane(_ buffer: CVPixelBuffer, _ index: Int, _ format: MTLPixelFormat) -> MTLTexture? {
            var out: CVMetalTexture?
            CVMetalTextureCacheCreateTextureFromImage(
                nil, cache, buffer, nil, format, CVPixelBufferGetWidthOfPlane(buffer, index),
                CVPixelBufferGetHeightOfPlane(buffer, index), index, &out)
            guard let out else { return nil }
            kept.append(out)
            return CVMetalTextureGetTexture(out)
        }
        var planes: [Planes] = []
        for s in live.strips {
            // The only kind the core lets through, see `Pixels::open` there.
            guard CVPixelBufferGetPixelFormatType(s.buffer) == kCVPixelFormatType_444YpCbCr8BiPlanarFullRange,
                  let light = plane(s.buffer, 0, .r8Unorm), let color = plane(s.buffer, 1, .rg8Unorm) else { return false }
            planes.append(Planes(light: light, color: color))
        }
        let keep = Kept(value: kept)
        commands.addCompletedHandler { _ in withExtendedLifetime(keep) {} }

        // A Mac's video always has HD colours.
        let m = VideoColor(matrix: kCVImageBufferYCbCrMatrix_ITU_R_709_2 as String, height: live.height, deep: false, full: true)
        // Neighbours get the very same number for their common edge, so there is no gap.
        func edge(_ y: Int) -> Float { corners.y + (corners.w - corners.y) * (Float(y) / Float(live.height)) }
        encoder.setRenderPipelineState(pipelines.live)
        for (i, s) in live.strips.enumerated() {
            let above = planes[max(i - 1, 0)], own = planes[i], below = planes[min(i + 1, planes.count - 1)]
            var u = Uniforms(
                corners: SIMD4(corners.x, edge(s.y), corners.z, edge(s.y + s.rows)),
                size: SIMD2(Float(own.light.width), Float(own.light.height)), rows: Float(s.rows), scale: scale,
                beside: SIMD2(i > 0 ? Float(above.light.height) : 0, i + 1 < planes.count ? 1 : 0),
                red: m.red, green: m.green, blue: m.blue)
            encoder.setVertexBytes(&u, length: MemoryLayout<Uniforms>.stride, index: 0)
            encoder.setFragmentBytes(&u, length: MemoryLayout<Uniforms>.stride, index: 0)
            encoder.setFragmentTextures([own.light, own.color, above.light, above.color, below.light, below.color], range: 0..<6)
            encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        }
        return true
    }
}

/// The same scaling as for other pictures: see `read` in PictureRenderer. Added to the
/// text there.
let liveShader = """

struct Live { float4 corners; float2 size; float rows; float scale; float2 beside; float4 red, green, blue; };

vertex Point liveCorner(uint i [[vertex_id]], constant Live &u [[buffer(0)]]) {
    float2 c = float2(i & 1, i >> 1);
    // In whole texels, from the strip's top left.
    return { float4(mix(u.corners.xy, u.corners.zw, c), 0, 1), c * float2(u.size.x, u.rows) };
}

struct Strips { texture2d<float> own, above, below; };

/// The colour at `p` texels; past the edge it goes on in the next strip.
static float2 across(Strips t, float2 p, constant Live &u) {
    float x = p.x / u.size.x, h = u.size.y, y = p.y - 0.5, last = u.rows - 1;
    if (y < 0 && u.beside.x > 0) {
        float2 a = t.above.sample(smooth, float2(x, (u.beside.x - 0.5) / u.beside.x)).rg;
        return mix(a, t.own.sample(smooth, float2(x, 0.5 / h)).rg, max(y + 1, 0.0));
    }
    if (y > last && u.beside.y > 0) {
        float2 b = t.below.sample(smooth, float2(x, 0.5 / t.below.get_height())).rg;
        return mix(t.own.sample(smooth, float2(x, (last + 0.5) / h)).rg, b, min(y - last, 1.0));
    }
    return t.own.sample(smooth, float2(x, (clamp(y, 0.0, last) + 0.5) / h)).rg;
}

static float2 readLive(Strips t, float2 p, constant Live &u) {
    if (u.scale >= 1) {
        float2 seam = floor(p + 0.5);
        return across(t, seam + clamp((p - seam) * u.scale, -0.5, 0.5), u);
    }
    float2 d = 0.25 / u.scale * saturate((0.8 - u.scale) * 4);
    return 0.25 * (across(t, p + d, u) + across(t, p + float2(-d.x, d.y), u)
                 + across(t, p + float2(d.x, -d.y), u) + across(t, p - d, u));
}

fragment float4 live(Point in [[stage_in]], constant Live &u [[buffer(0)]],
                     texture2d<float> light [[texture(0)]], texture2d<float> color [[texture(1)]],
                     texture2d<float> lightAbove [[texture(2)]], texture2d<float> colorAbove [[texture(3)]],
                     texture2d<float> lightBelow [[texture(4)]], texture2d<float> colorBelow [[texture(5)]]) {
    float4 v = float4(readLive({ light, lightAbove, lightBelow }, in.uv, u).r,
                      readLive({ color, colorAbove, colorBelow }, in.uv, u), 1);
    return float4(saturate(float3(dot(v, u.red), dot(v, u.green), dot(v, u.blue))), 1);
}
"""
