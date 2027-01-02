use std::env;
use std::fs;
use std::path::PathBuf;
use windows::core::{PCSTR, s};
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::ID3DBlob;

const SHADER_HLSL: &str = r#"
cbuffer Params : register(b0) {
    float4 src_rect;     // u_min, v_min, u_span, v_span
    float4 dst_rect;     // x_min, y_min, x_span, y_span
    float4 color_params; // brightness [-1,1], contrast [-1,1], saturation [-1,1], hue_rad
    float4 extra;        // sharpness [-1,1], texel_x, texel_y, fade_alpha [0,1]
    float4 mode;         // rot (0/1/2/3), bt601 (0/1), full_range (0/1), downscale_supersample (0/1)
};

struct VSIn {
    float2 pos : POSITION;
    float2 uv  : TEXCOORD0;
};

struct PSIn {
    float4 pos : SV_POSITION;
    float2 uv  : TEXCOORD0;
};

PSIn VS_QUAD(VSIn input) {
    PSIn output;
    output.pos = float4(input.pos, 0.0, 1.0);
    output.uv = input.uv;
    return output;
}

Texture2D tex_y : register(t0);
Texture2D tex_uv : register(t1);
Texture2D tex_bgra : register(t0);
Texture2D tex_prev : register(t2);
SamplerState samp : register(s0);

bool map_uv(float2 out_uv, out float2 src_uv) {
    float2 rel = (out_uv - dst_rect.xy) / dst_rect.zw;
    if (rel.x < 0.0 || rel.x > 1.0 || rel.y < 0.0 || rel.y > 1.0) {
        src_uv = float2(0.0, 0.0);
        return false;
    }
    float rot = mode.x;
    float2 r = rel;
    if (rot > 2.5) {
        r = float2(1.0 - rel.y, rel.x);
    } else if (rot > 1.5) {
        r = float2(1.0 - rel.x, 1.0 - rel.y);
    } else if (rot > 0.5) {
        r = float2(rel.y, 1.0 - rel.x);
    }
    src_uv = src_rect.xy + r * src_rect.zw;
    return true;
}

float3 yuv_to_rgb(float y_raw, float2 uv_raw) {
    bool bt601 = mode.y > 0.5;
    bool full = mode.z > 0.5;

    float y = full ? y_raw : ((y_raw - 16.0 / 255.0) * (255.0 / 219.0));
    float u = full ? (uv_raw.x - 128.0 / 255.0) : ((uv_raw.x - 128.0 / 255.0) * (255.0 / 224.0));
    float v = full ? (uv_raw.y - 128.0 / 255.0) : ((uv_raw.y - 128.0 / 255.0) * (255.0 / 224.0));

    float3 rgb;
    if (bt601) {
        rgb.r = y + 1.402000 * v;
        rgb.g = y - 0.344136 * u - 0.714136 * v;
        rgb.b = y + 1.772000 * u;
    } else {
        rgb.r = y + 1.574800 * v;
        rgb.g = y - 0.187324 * u - 0.468124 * v;
        rgb.b = y + 1.855600 * u;
    }
    return saturate(rgb);
}

float3 apply_visual(float3 rgb) {
    float brightness = color_params.x;
    float contrast = color_params.y;
    float saturation = color_params.z;
    float hue = color_params.w;

    float c_scale = (contrast >= 0.0) ? (1.0 + contrast * 1.5) : (1.0 + contrast * 0.75);
    rgb = (rgb - 0.5) * c_scale + 0.5 + brightness * 0.45;
    rgb = saturate(rgb);

    float lum = dot(rgb, float3(0.2126, 0.7152, 0.0722));
    rgb = lerp(float3(lum, lum, lum), rgb, max(0.0, 1.0 + saturation));

    if (abs(hue) > 1e-4) {
        float3 k = float3(0.57735027, 0.57735027, 0.57735027);
        float c = cos(hue);
        rgb = rgb * c + cross(k, rgb) * sin(hue) + k * dot(k, rgb) * (1.0 - c);
    }
    return saturate(rgb);
}

float2 clamp_y_uv(float2 uv) {
    float2 pad = min(0.5 * extra.yz, 0.5 * src_rect.zw);
    float2 uv_min = src_rect.xy + pad;
    float2 uv_max = max(uv_min, src_rect.xy + src_rect.zw - pad);
    return clamp(uv, uv_min, uv_max);
}

float2 clamp_c_uv(float2 uv) {
    // 4:2:0 NV12 chroma is horizontally left-sited relative to luma pairs.
    uv.x -= 0.5 * extra.y;
    float2 pad = min(extra.yz, 0.5 * src_rect.zw);
    float2 uv_min = src_rect.xy + pad;
    float2 uv_max = max(uv_min, src_rect.xy + src_rect.zw - pad);
    return clamp(uv, uv_min, uv_max);
}

float3 sample_nv12_rgb(float2 uv) {
    float y = tex_y.Sample(samp, clamp_y_uv(uv)).r;
    float2 c = tex_uv.Sample(samp, clamp_c_uv(uv)).rg;
    return yuv_to_rgb(y, c);
}

float3 sample_nv12_ss(float2 uv) {
    if (mode.w <= 0.5) {
        return sample_nv12_rgb(uv);
    }
    float2 o = extra.yz * 0.75;
    return 0.25 * (
        sample_nv12_rgb(uv + float2(-o.x, -o.y * 0.5)) +
        sample_nv12_rgb(uv + float2( o.x * 0.5, -o.y)) +
        sample_nv12_rgb(uv + float2(-o.x * 0.5,  o.y)) +
        sample_nv12_rgb(uv + float2( o.x,  o.y * 0.5))
    );
}

float3 sample_bgra_ss(float2 uv) {
    float2 pad = min(0.5 * extra.yz, 0.5 * src_rect.zw);
    float2 uv_min = src_rect.xy + pad;
    float2 uv_max = max(uv_min, src_rect.xy + src_rect.zw - pad);
    if (mode.w <= 0.5) {
        return tex_bgra.Sample(samp, clamp(uv, uv_min, uv_max)).rgb;
    }
    float2 o = extra.yz * 0.75;
    return 0.25 * (
        tex_bgra.Sample(samp, clamp(uv + float2(-o.x, -o.y * 0.5), uv_min, uv_max)).rgb +
        tex_bgra.Sample(samp, clamp(uv + float2( o.x * 0.5, -o.y), uv_min, uv_max)).rgb +
        tex_bgra.Sample(samp, clamp(uv + float2(-o.x * 0.5,  o.y), uv_min, uv_max)).rgb +
        tex_bgra.Sample(samp, clamp(uv + float2( o.x,  o.y * 0.5), uv_min, uv_max)).rgb
    );
}

// Single-pass AMD FidelityFX Contrast Adaptive Sharpening (5-tap cross, zero ringing/halos).
float cas_apply(float c, float n, float s, float e, float w_px, float strength) {
    if (strength >= 0.0) {
        float mn = min(c, min(min(n, s), min(e, w_px)));
        float mx = max(c, max(max(n, s), max(e, w_px)));
        float amp = saturate(min(mn, 1.0 - mx) / max(mx, 1e-4));
        float k = -sqrt(amp) * lerp(0.0, 0.125, saturate(strength));
        return saturate((c + (n + s + e + w_px) * k) / (1.0 + 4.0 * k));
    }
    float avg = 0.25 * (n + s + e + w_px);
    return saturate(lerp(c, avg, saturate(-strength)));
}

float3 cas_apply_rgb(float3 c, float3 n, float3 s, float3 e, float3 w_px, float strength) {
    if (strength >= 0.0) {
        float3 mn = min(c, min(min(n, s), min(e, w_px)));
        float3 mx = max(c, max(max(n, s), max(e, w_px)));
        float3 amp = saturate(min(mn, 1.0 - mx) / max(mx, float3(1e-4, 1e-4, 1e-4)));
        float3 k = -sqrt(amp) * lerp(0.0, 0.125, saturate(strength));
        return saturate((c + (n + s + e + w_px) * k) / (1.0 + 4.0 * k));
    }
    float3 avg = 0.25 * (n + s + e + w_px);
    return saturate(lerp(c, avg, saturate(-strength)));
}

float4 PS_NV12_FAST(PSIn input) : SV_TARGET {
    float2 uv;
    if (!map_uv(input.uv, uv)) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(sample_nv12_ss(uv), 1.0);
}

float4 PS_NV12_VISUAL(PSIn input) : SV_TARGET {
    float2 uv;
    if (!map_uv(input.uv, uv)) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(apply_visual(sample_nv12_ss(uv)), 1.0);
}

float4 PS_NV12_SHARP(PSIn input) : SV_TARGET {
    float2 uv;
    if (!map_uv(input.uv, uv)) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float2 d = extra.yz;
    float2 y_pad = min(0.5 * d, 0.5 * src_rect.zw);
    float2 uv_min = src_rect.xy + y_pad;
    float2 uv_max = max(uv_min, src_rect.xy + src_rect.zw - y_pad);
    float2 uv_y = clamp(uv, uv_min, uv_max);
    float yc = tex_y.Sample(samp, uv_y).r;
    float yn = tex_y.Sample(samp, clamp(uv_y - float2(0.0, d.y), uv_min, uv_max)).r;
    float ys = tex_y.Sample(samp, clamp(uv_y + float2(0.0, d.y), uv_min, uv_max)).r;
    float ye = tex_y.Sample(samp, clamp(uv_y + float2(d.x, 0.0), uv_min, uv_max)).r;
    float yw = tex_y.Sample(samp, clamp(uv_y - float2(d.x, 0.0), uv_min, uv_max)).r;
    float y = cas_apply(yc, yn, ys, ye, yw, extra.x);
    float2 c = tex_uv.Sample(samp, clamp_c_uv(uv)).rg;
    return float4(apply_visual(yuv_to_rgb(y, c)), 1.0);
}

float4 PS_BGRA_FAST(PSIn input) : SV_TARGET {
    float2 uv;
    if (!map_uv(input.uv, uv)) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(tex_bgra.Sample(samp, clamp_y_uv(uv)).rgb, 1.0);
}

float4 PS_BGRA_VISUAL(PSIn input) : SV_TARGET {
    float2 uv;
    if (!map_uv(input.uv, uv)) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    return float4(apply_visual(sample_bgra_ss(uv)), 1.0);
}

float4 PS_BGRA_SHARP(PSIn input) : SV_TARGET {
    float2 uv;
    if (!map_uv(input.uv, uv)) {
        return float4(0.0, 0.0, 0.0, 1.0);
    }
    float2 d = extra.yz;
    float2 pad = min(0.5 * d, 0.5 * src_rect.zw);
    float2 uv_min = src_rect.xy + pad;
    float2 uv_max = max(uv_min, src_rect.xy + src_rect.zw - pad);
    float2 uv_c = clamp(uv, uv_min, uv_max);
    float3 cc = tex_bgra.Sample(samp, uv_c).rgb;
    float3 cn = tex_bgra.Sample(samp, clamp(uv_c - float2(0.0, d.y), uv_min, uv_max)).rgb;
    float3 cs = tex_bgra.Sample(samp, clamp(uv_c + float2(0.0, d.y), uv_min, uv_max)).rgb;
    float3 ce = tex_bgra.Sample(samp, clamp(uv_c + float2(d.x, 0.0), uv_min, uv_max)).rgb;
    float3 cw = tex_bgra.Sample(samp, clamp(uv_c - float2(d.x, 0.0), uv_min, uv_max)).rgb;
    return float4(apply_visual(cas_apply_rgb(cc, cn, cs, ce, cw, extra.x)), 1.0);
}

float4 PS_NV12_CROSSFADE(PSIn input) : SV_TARGET {
    float3 next_rgb = float3(0.0, 0.0, 0.0);
    float2 uv;
    if (map_uv(input.uv, uv)) {
        float y = tex_y.Sample(samp, clamp_y_uv(uv)).r;
        float2 c = tex_uv.Sample(samp, clamp_c_uv(uv)).rg;
        next_rgb = apply_visual(yuv_to_rgb(y, c));
    }
    float3 prev_rgb = tex_prev.Sample(samp, input.uv).rgb;
    return float4(lerp(prev_rgb, next_rgb, saturate(extra.w)), 1.0);
}

float4 PS_BGRA_CROSSFADE(PSIn input) : SV_TARGET {
    float3 next_rgb = float3(0.0, 0.0, 0.0);
    float2 uv;
    if (map_uv(input.uv, uv)) {
        next_rgb = apply_visual(tex_bgra.Sample(samp, clamp_y_uv(uv)).rgb);
    }
    float3 prev_rgb = tex_prev.Sample(samp, input.uv).rgb;
    return float4(lerp(prev_rgb, next_rgb, saturate(extra.w)), 1.0);
}
"#;

fn compile_shader(entry: PCSTR, target: PCSTR) -> Vec<u8> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    let res = unsafe {
        D3DCompile(
            SHADER_HLSL.as_ptr() as *const core::ffi::c_void,
            SHADER_HLSL.len(),
            s!("vespera_shaders.hlsl"),
            None,
            None,
            entry,
            target,
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(err) = res {
        let msg = errors
            .as_ref()
            .map(|blob| unsafe {
                let ptr = blob.GetBufferPointer() as *const u8;
                let len = blob.GetBufferSize();
                String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned()
            })
            .unwrap_or_default();
        panic!("D3DCompile failed for entry {:?}: {err} — {msg}", entry);
    }
    let blob = code.expect("compiled shader blob");
    unsafe {
        let ptr = blob.GetBufferPointer() as *const u8;
        let len = blob.GetBufferSize();
        std::slice::from_raw_parts(ptr, len).to_vec()
    }
}

fn format_bytes(name: &str, bytes: &[u8]) -> String {
    let mut out = format!("pub static {name}: &[u8] = &[\n");
    for chunk in bytes.chunks(16) {
        out.push_str("   ");
        for b in chunk {
            out.push_str(&format!(" 0x{b:02X},"));
        }
        out.push('\n');
    }
    out.push_str("];\n");
    out
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let entries: [(&str, PCSTR, PCSTR); 9] = [
        ("VS_QUAD", s!("VS_QUAD"), s!("vs_4_0_level_9_1")),
        ("PS_NV12_FAST", s!("PS_NV12_FAST"), s!("ps_4_0")),
        ("PS_NV12_VISUAL", s!("PS_NV12_VISUAL"), s!("ps_4_0")),
        ("PS_NV12_SHARP", s!("PS_NV12_SHARP"), s!("ps_4_0")),
        ("PS_NV12_CROSSFADE", s!("PS_NV12_CROSSFADE"), s!("ps_4_0")),
        ("PS_BGRA_FAST", s!("PS_BGRA_FAST"), s!("ps_4_0_level_9_1")),
        ("PS_BGRA_VISUAL", s!("PS_BGRA_VISUAL"), s!("ps_4_0_level_9_3")),
        ("PS_BGRA_SHARP", s!("PS_BGRA_SHARP"), s!("ps_4_0_level_9_3")),
        ("PS_BGRA_CROSSFADE", s!("PS_BGRA_CROSSFADE"), s!("ps_4_0_level_9_3")),
    ];
    let mut generated = String::from("// Auto-generated precompiled D3D11 bytecode.\n");
    for (name, entry, target) in entries {
        let bytecode = compile_shader(entry, target);
        generated.push_str(&format_bytes(name, &bytecode));
    }
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    fs::write(out_dir.join("shaders.rs"), generated).expect("write shaders.rs");
}
