// Instance flags
const FLAG_UNDERLINE: u32 = 1u << 0u;
const FLAG_STRIKETHROUGH: u32 = 1u << 1u;
const FLAG_CURSOR_BLOCK: u32 = 1u << 2u;
const FLAG_CURSOR_BEAM: u32 = 1u << 3u;
const FLAG_CURSOR_UNDERLINE: u32 = 1u << 4u;
// Glyph-only instance drawn after the cells: its quad is the glyph rect (may exceed the cell), no background.
const FLAG_OVERFLOW: u32 = 1u << 5u;
// Glyph is a pre-coloured/ordinary coverage mask; reserved for future colour glyphs.

struct PushConstants {
    viewport_size: vec2<f32>,
    is_srgb: u32,
    _pad: u32,
}

var<push_constant> pc: PushConstants;

@group(0) @binding(0)
var atlas_tex: texture_2d<f32>;

@group(0) @binding(1)
var atlas_sampler: sampler;

struct InstanceInput {
    @location(0) cell_rect: vec4<f32>,
    @location(1) glyph_rect: vec4<f32>,
    @location(2) uv_rect: vec4<f32>,
    @location(3) fg_rgba: u32,
    @location(4) bg_rgba: u32,
    @location(5) flags: u32,
    @location(6) cursor_rgba: u32,
}

struct VertexOutput {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) local_px: vec2<f32>,
    @location(1) cell_size: vec2<f32>,
    @location(2) glyph_rect: vec4<f32>,
    @location(3) uv_rect: vec4<f32>,
    @location(4) fg_color: vec4<f32>,
    @location(5) bg_color: vec4<f32>,
    @location(6) cursor_color: vec4<f32>,
    @location(7) @interpolate(flat) flags: u32,
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        return c / 12.92;
    }
    return pow((c + 0.055) / 1.055, 2.4);
}

fn unpack_rgba(packed: u32) -> vec4<f32> {
    var r = f32((packed >> 24u) & 0xFFu) / 255.0;
    var g = f32((packed >> 16u) & 0xFFu) / 255.0;
    var b = f32((packed >> 8u) & 0xFFu) / 255.0;
    let a = f32(packed & 0xFFu) / 255.0;
    if pc.is_srgb != 0u {
        r = srgb_to_linear(r);
        g = srgb_to_linear(g);
        b = srgb_to_linear(b);
    }
    return vec4<f32>(r, g, b, a);
}

@vertex
fn vs_main(
    @builtin(vertex_index) vertex_index: u32,
    inst: InstanceInput,
) -> VertexOutput {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );

    let corner = quad[vertex_index];
    let cell_origin = inst.cell_rect.xy;
    let cell_size = inst.cell_rect.zw;

    // The quad covers the cell, or (for overflow glyphs) the glyph rectangle, so that Nerd Font /
    // Powerline glyphs wider than a cell are not clipped at the cell border.
    var q_min = vec2<f32>(0.0, 0.0);
    var q_max = cell_size;
    if (inst.flags & FLAG_OVERFLOW) != 0u {
        q_min = inst.glyph_rect.xy;
        q_max = inst.glyph_rect.xy + inst.glyph_rect.zw;
    }
    let local = mix(q_min, q_max, corner);
    let px = cell_origin + local;

    // WGSL NDC has (+1) at top and (-1) at bottom; naga's SPIR-V backend
    // flips Y via ADJUST_COORDINATE_SPACE for Vulkan clip space.
    let ndc = (px / max(pc.viewport_size, vec2<f32>(1.0, 1.0))) * 2.0 - 1.0;

    var out: VertexOutput;
    out.clip_pos = vec4<f32>(ndc.x, -ndc.y, 0.0, 1.0);
    out.local_px = local;
    out.cell_size = cell_size;
    out.glyph_rect = inst.glyph_rect;
    out.uv_rect = inst.uv_rect;
    out.fg_color = unpack_rgba(inst.fg_rgba);
    out.bg_color = unpack_rgba(inst.bg_rgba);
    out.cursor_color = unpack_rgba(inst.cursor_rgba);
    out.flags = inst.flags;
    return out;
}


@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    var color = in.bg_color;
    var fg = in.fg_color;
    let overflow = (in.flags & FLAG_OVERFLOW) != 0u;

    // Block cursor swaps cell background and foreground cleanly
    if (in.flags & FLAG_CURSOR_BLOCK) != 0u {
        fg = color;
        color = in.cursor_color;
    }

    // Sample glyph atlas if fragment falls within glyph bitmap bounds
    let g_min = in.glyph_rect.xy;
    let g_size = in.glyph_rect.zw;
    let g_max = g_min + g_size;

    if g_size.x > 0.0 && g_size.y > 0.0
        && in.local_px.x >= g_min.x && in.local_px.x < g_max.x
        && in.local_px.y >= g_min.y && in.local_px.y < g_max.y
    {
        let rel = (in.local_px - g_min) / g_size;
        let uv = mix(in.uv_rect.xy, in.uv_rect.zw, rel);
        let coverage = textureSampleLevel(atlas_tex, atlas_sampler, uv, 0.0).r;
        if overflow {
            if coverage <= 0.003 {
                discard;
            }
            // Blended over what is already on screen (premultiplied-style SRC_ALPHA blend).
            return vec4<f32>(fg.rgb, coverage * fg.a);
        }
        color = mix(color, fg, coverage * fg.a);
    } else if overflow {
        discard;
    }

    // Underline
    if (in.flags & FLAG_UNDERLINE) != 0u {
        let u_y = max(in.cell_size.y - 2.0, 0.0);
        if in.local_px.y >= u_y && in.local_px.y < (u_y + 1.5) {
            color = fg;
        }
    }

    // Strikethrough
    if (in.flags & FLAG_STRIKETHROUGH) != 0u {
        let s_y = in.cell_size.y * 0.5;
        if in.local_px.y >= (s_y - 0.75) && in.local_px.y < (s_y + 0.75) {
            color = fg;
        }
    }

    // Beam cursor
    if (in.flags & FLAG_CURSOR_BEAM) != 0u {
        if in.local_px.x < 2.0 {
            color = in.cursor_color;
        }
    }

    // Underline cursor
    if (in.flags & FLAG_CURSOR_UNDERLINE) != 0u {
        let c_y = max(in.cell_size.y - 2.0, 0.0);
        if in.local_px.y >= c_y {
            color = in.cursor_color;
        }
    }

    return vec4<f32>(color.rgb, 1.0);
}
