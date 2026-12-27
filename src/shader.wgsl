struct Uniforms { screen: vec2<f32>, pad: vec2<f32> }
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var atlas: texture_2d<f32>;

struct In {
    @builtin(vertex_index) vi: u32,
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    // Origen en el atlas; en las formas, sus medidas (ver `fs`).
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) kind: u32,
}

struct Out {
    @builtin(position) clip: vec4<f32>,
    @location(0) local: vec2<f32>,
    @location(1) @interpolate(flat) size: vec2<f32>,
    @location(2) @interpolate(flat) uv: vec2<f32>,
    @location(3) @interpolate(flat) color: vec4<f32>,
    @location(4) @interpolate(flat) kind: u32,
}

@vertex
fn vs(in: In) -> Out {
    let corner = vec2<f32>(f32(in.vi & 1u), f32(in.vi >> 1u));
    let p = in.pos + corner * in.size;
    var out: Out;
    out.clip = vec4<f32>(p.x / u.screen.x * 2.0 - 1.0, 1.0 - p.y / u.screen.y * 2.0, 0.0, 1.0);
    out.local = corner * in.size;
    out.size = in.size;
    out.uv = in.uv;
    out.color = in.color;
    out.kind = in.kind;
    return out;
}

// Toda salida lleva alfa premultiplicado.
@fragment
fn fs(in: Out) -> @location(0) vec4<f32> {
    let solid = vec4<f32>(in.color.rgb * in.color.a, in.color.a);
    if in.kind == 0u {
        let r = in.uv.x;
        if r <= 0.0 { return solid; }
        let half = in.size * 0.5;
        let q = abs(in.local - half) - half + vec2<f32>(r);
        let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
        return solid * clamp(0.5 - d, 0.0, 1.0);
    }
    if in.kind == 3u {
        // Esquina redondeada de un cuadro: uv = (esquina, grosor).
        var p = in.local;
        var center = floor((in.size - in.uv.y) * 0.5) + in.uv.y * 0.5;
        let corner = u32(in.uv.x);
        if (corner & 1u) == 1u { p.x = in.size.x - p.x; center.x = in.size.x - center.x; }
        if (corner & 2u) == 2u { p.y = in.size.y - p.y; center.y = in.size.y - center.y; }
        let r = min(in.size.x - center.x, in.size.y - center.y);
        let q = p - center - vec2<f32>(r);
        var d = abs(length(q) - r);
        if q.x > 0.0 { d = abs(q.y + r); }
        if q.y > 0.0 { d = abs(q.x + r); }
        return solid * clamp(in.uv.y * 0.5 + 0.5 - d, 0.0, 1.0);
    }
    if in.kind == 4u {
        // Sombra: uv = (radio, difuminado).
        let r = in.uv.x;
        let half = in.size * 0.5;
        let q = abs(in.local - half) - (half - in.uv.y) + vec2<f32>(r);
        let d = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
        let fade = clamp(0.5 - d / (in.uv.y * 2.0), 0.0, 1.0);
        return solid * fade * fade;
    }
    let t = textureLoad(atlas, vec2<i32>(in.uv + in.local), 0);
    if in.kind == 1u { return solid * t.a; }
    return t * in.color.a;
}
