#include <metal_stdlib>
using namespace metal;

// Misma disposición que `Inst` en gpu.rs.
struct Inst {
    float2 pos;
    float2 size;
    // Origen en el atlas; en las formas, sus medidas (ver `fs`).
    float2 uv;
    uchar4 color;
    uint kind;
};

struct Out {
    float4 clip [[position]];
    float2 local;
    float2 size [[flat]];
    float2 uv [[flat]];
    float4 color [[flat]];
    uint kind [[flat]];
};

vertex Out vs(uint vi [[vertex_id]], uint ii [[instance_id]],
              const device Inst *list [[buffer(0)]], constant float2 &screen [[buffer(1)]]) {
    Inst in = list[ii];
    float2 corner = float2(vi & 1, vi >> 1);
    float2 p = in.pos + corner * in.size;
    Out out;
    out.clip = float4(p.x / screen.x * 2.0 - 1.0, 1.0 - p.y / screen.y * 2.0, 0.0, 1.0);
    out.local = corner * in.size;
    out.size = in.size;
    out.uv = in.uv;
    out.color = float4(in.color) / 255.0;
    out.kind = in.kind;
    return out;
}

// Distancia al borde de un rectángulo redondeado centrado en el origen.
static float edge(float2 p, float2 half_size, float r) {
    float2 q = abs(p) - half_size + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

// Toda salida lleva alfa premultiplicado.
fragment float4 fs(Out in [[stage_in]], texture2d<float> mask [[texture(0)]],
                   texture2d<float> images [[texture(1)]]) {
    float4 solid = float4(in.color.rgb * in.color.a, in.color.a);
    float2 center = in.size * 0.5;
    switch (in.kind) {
    case 0:
        if (in.uv.x <= 0.0) return solid;
        return solid * saturate(0.5 - edge(in.local - center, center, in.uv.x));
    case 1:
        return solid * mask.read(uint2(in.uv + in.local)).r;
    case 2:
        return images.read(uint2(in.uv + in.local)) * in.color.a;
    case 3: {
        // Esquina redondeada de un cuadro: uv = (esquina, grosor).
        float2 p = in.local;
        float2 c = floor((in.size - in.uv.y) * 0.5) + in.uv.y * 0.5;
        uint corner = uint(in.uv.x);
        if (corner & 1) { p.x = in.size.x - p.x; c.x = in.size.x - c.x; }
        if (corner & 2) { p.y = in.size.y - p.y; c.y = in.size.y - c.y; }
        float r = min(in.size.x - c.x, in.size.y - c.y);
        float2 q = p - c - r;
        float d = abs(length(q) - r);
        if (q.x > 0.0) d = abs(q.y + r);
        if (q.y > 0.0) d = abs(q.x + r);
        return solid * saturate(in.uv.y * 0.5 + 0.5 - d);
    }
    default: {
        // Sombra: uv = (radio, difuminado).
        float d = edge(in.local - center, center - in.uv.y, in.uv.x);
        float fade = saturate(0.5 - d / (in.uv.y * 2.0));
        return solid * fade * fade;
    }
    }
}
