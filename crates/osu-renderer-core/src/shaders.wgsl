struct ScreenUniform {
    screen_size: vec2<f32>, // (1920.0, 1080.0)
    _pad: vec2<f32>,
};

@group(0) @binding(0) var<uniform> u_screen: ScreenUniform;
@group(0) @binding(1) var u_atlas: texture_2d_array<f32>;
@group(0) @binding(2) var u_sampler: sampler;

struct SpriteInstance {
    @location(0) pos: vec2<f32>,
    @location(1) size: vec2<f32>,
    @location(2) origin: vec2<f32>,   // normalized [0..1]
    @location(3) rotation: f32,       // radians
    @location(4) uv_rect: vec4<f32>,  // x0, y0, x1, y1
    @location(5) color: vec4<f32>,
    @location(6) atlas_layer: u32,
    @location(7) flags: u32,          // 0=normal, 1=solid rect, 2=circular arc progress (uv_rect.x=progress, uv_rect.y=inner_r), 3=circle
    @location(8) extra: vec4<f32>,    // clip rect (x0, y0, x1, y1) in pixels when (flags & 16) != 0, or arc params
};

struct SpriteOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) local_uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) @interpolate(flat) atlas_layer: u32,
    @location(4) @interpolate(flat) flags: u32,
    @location(5) extra: vec4<f32>,
    @location(6) screen_px: vec2<f32>,
    @location(7) @interpolate(flat) rect_size: vec2<f32>,
};

@vertex
fn vs_sprite(@builtin(vertex_index) vid: u32, inst: SpriteInstance) -> SpriteOut {
    var quad = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 0.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(0.0, 1.0),
    );
    let q = quad[vid];
    let local = (q - inst.origin) * inst.size;
    let s = sin(inst.rotation);
    let c = cos(inst.rotation);
    let rotated = vec2<f32>(local.x * c - local.y * s, local.x * s + local.y * c);
    let px = inst.pos + rotated;

    let ndc = vec2<f32>(
        (px.x / u_screen.screen_size.x) * 2.0 - 1.0,
        1.0 - (px.y / u_screen.screen_size.y) * 2.0,
    );

    let uv = mix(inst.uv_rect.xy, inst.uv_rect.zw, q);
    var out: SpriteOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = uv;
    out.local_uv = q;
    out.color = inst.color;
    out.atlas_layer = inst.atlas_layer;
    out.flags = inst.flags;
    out.extra = inst.extra;
    out.screen_px = px;
    out.rect_size = abs(inst.size);
    return out;
}

@fragment
fn fs_sprite(in: SpriteOut) -> @location(0) vec4<f32> {
    let mode = in.flags & 15u;
    let has_clip = (in.flags & 16u) != 0u;
    if (has_clip) {
        if (in.screen_px.x < in.extra.x || in.screen_px.x > in.extra.z ||
            in.screen_px.y < in.extra.y || in.screen_px.y > in.extra.w) {
            discard;
        }
    }

    if (mode == 1u) {
        // Solid rect
        return in.color;
    } else if (mode == 2u) {
        // Circular ring / progress arc
        // extra.x = progress [0..1] (negative => reversed intro sweep), extra.y = inner_radius [0..0.5], extra.z = outer_radius [0..0.5]
        let p = in.local_uv - vec2<f32>(0.5, 0.5);
        let r = length(p);
        let aa = fwidth(r) * 1.25;
        let outer_a = 1.0 - smoothstep(in.extra.z - aa, in.extra.z + aa, r);
        let inner_a = smoothstep(in.extra.y - aa, in.extra.y + aa, r);
        var a = outer_a * inner_a;

        if (in.extra.x < 1.0) {
            // Angle clockwise starting from top (0, -1)
            let ang = atan2(p.x, -p.y); // [-pi, pi], 0 at top
            var frac = ang / 6.28318530718;
            if (frac < 0.0) { frac += 1.0; }
            if (in.extra.x >= 0.0) {
                if (frac > in.extra.x) { a = 0.0; }
            } else {
                // Intro sweep counterclockwise
                if (1.0 - frac > -in.extra.x) { a = 0.0; }
            }
        }
        return vec4<f32>(in.color.rgb, in.color.a * a);
    } else if (mode == 3u) {
        // Filled smooth circle
        let p = in.local_uv - vec2<f32>(0.5, 0.5);
        let r = length(p);
        let aa = fwidth(r) * 1.25;
        let a = 1.0 - smoothstep(0.5 - aa, 0.5 + aa, r);
        return vec4<f32>(in.color.rgb, in.color.a * a);
    } else if (mode == 4u) {
        // Single-channel alpha font glyph stored in R or RGBA
        let tex = textureSample(u_atlas, u_sampler, in.uv, i32(in.atlas_layer));
        return vec4<f32>(in.color.rgb, in.color.a * tex.a);
    } else if (mode == 5u) {
        // SDF rounded rectangle / capsule: uv.x = corner radius (px), uv.y = border thickness (px, 0 = filled)
        let half_sz = in.rect_size * 0.5;
        let p = abs((in.local_uv - vec2<f32>(0.5, 0.5)) * in.rect_size);
        let r = clamp(in.uv.x, 0.0, min(half_sz.x, half_sz.y));
        let q_sdf = p - (half_sz - vec2<f32>(r, r));
        let dist = length(max(q_sdf, vec2<f32>(0.0, 0.0))) + min(max(q_sdf.x, q_sdf.y), 0.0) - r;
        let aa = 0.75;
        let outer_a = 1.0 - smoothstep(-aa, aa, dist);
        let inner_a = select(1.0, smoothstep(-in.uv.y - aa, -in.uv.y + aa, dist), in.uv.y > 0.0);
        return vec4<f32>(in.color.rgb, in.color.a * outer_a * inner_a);
    }

    let tex = textureSample(u_atlas, u_sampler, in.uv, i32(in.atlas_layer));
    return tex * in.color;
}

// =========================================================
// Slider Path Pipeline (Exact LegacySliderBody Shading + Z)
// =========================================================

struct SliderUniform {
    screen_size: vec2<f32>,
    playfield_origin: vec2<f32>, // virtual -> pixel origin of (0,0) in playfield
    playfield_scale: f32,
    _pad0: f32,
    _pad1: vec2<f32>,
    border_color: vec4<f32>,
    outer_color: vec4<f32>,
    inner_color: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u_slider: SliderUniform;

struct SliderVertex {
    @location(0) pos: vec2<f32>, // playfield coordinates
    @location(1) radial_dist: f32, // 0 at spine center, 1 at outer edge
};

struct SliderOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) radial_dist: f32,
};

@vertex
fn vs_slider(v: SliderVertex) -> SliderOut {
    let px = u_slider.playfield_origin + v.pos * u_slider.playfield_scale;
    let ndc = vec2<f32>(
        (px.x / u_slider.screen_size.x) * 2.0 - 1.0,
        1.0 - (px.y / u_slider.screen_size.y) * 2.0,
    );
    var out: SliderOut;
    out.clip_pos = vec4<f32>(ndc, clamp(v.radial_dist, 0.0, 0.9999), 1.0);
    out.radial_dist = v.radial_dist;
    return out;
}

@fragment
fn fs_slider(in: SliderOut) -> @location(0) vec4<f32> {
    // Convert radial_dist (0=center..1=outer) -> position (0=outer..1=center) matching LegacySliderBody.ColourAt
    // Outputs premultiplied RGBA so 4x MSAA resolve is mathematically exact along borders and shadows.
    let pos = 1.0 - clamp(in.radial_dist, 0.0, 1.0);
    let shadow_portion = 1.0 - (59.0 / 64.0); // 0.078125
    let border_portion = 0.1875;

    let aa = max(fwidth(pos) * 1.65, 0.003);
    let outer_fade = smoothstep(0.0, aa, pos);
    let shadow_a = 0.25 * clamp(pos / shadow_portion, 0.0, 1.0) * outer_fade;
    let shadow_premul = vec4<f32>(0.0, 0.0, 0.0, shadow_a);

    if (pos <= shadow_portion - aa) {
        return shadow_premul;
    }

    let border_premul = vec4<f32>(u_slider.border_color.rgb * u_slider.border_color.a, u_slider.border_color.a);
    let b_blend = smoothstep(shadow_portion - aa, shadow_portion + aa, pos);

    if (pos <= border_portion - aa) {
        return mix(shadow_premul, border_premul, b_blend);
    }

    let grad_t = clamp((pos - border_portion) / (1.0 - border_portion), 0.0, 1.0);
    let body_col = mix(u_slider.outer_color, u_slider.inner_color, grad_t);
    let body_premul = vec4<f32>(body_col.rgb * body_col.a, body_col.a);
    let inner_blend = smoothstep(border_portion - aa, border_portion + aa, pos);
    let base_premul = mix(shadow_premul, border_premul, b_blend);
    return mix(base_premul, body_premul, inner_blend);
}

// =========================================================
// Fullscreen Slider Layer Composite & 2x SSAA Downsample
// =========================================================

@group(0) @binding(0) var u_layer_tex: texture_2d<f32>;
@group(0) @binding(1) var u_layer_samp: sampler;
@group(0) @binding(2) var<uniform> u_layer_alpha: vec4<f32>; // rgb = tint, a = alpha (for downsample: xy = 1/src_size)

struct BlitOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_blit(@builtin(vertex_index) vid: u32) -> BlitOut {
    var pos = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -1.0),
        vec2<f32>(3.0, -1.0),
        vec2<f32>(-1.0, 3.0),
    );
    let p = pos[vid];
    var out: BlitOut;
    out.clip_pos = vec4<f32>(p, 0.0, 1.0);
    out.uv = vec2<f32>((p.x + 1.0) * 0.5, (1.0 - p.y) * 0.5);
    return out;
}

@fragment
fn fs_blit(in: BlitOut) -> @location(0) vec4<f32> {
    let c = textureSample(u_layer_tex, u_layer_samp, in.uv);
    return vec4<f32>(c.rgb * u_layer_alpha.rgb, c.a * u_layer_alpha.a);
}

@fragment
fn fs_blit_premul(in: BlitOut) -> @location(0) vec4<f32> {
    let c = textureSample(u_layer_tex, u_layer_samp, in.uv);
    return vec4<f32>(c.rgb * u_layer_alpha.rgb * u_layer_alpha.a, c.a * u_layer_alpha.a);
}

@fragment
fn fs_downsample_2x(in: BlitOut) -> @location(0) vec4<f32> {
    // 4 bilinear taps at +-0.5 source texel covers a full 4x4 texel neighborhood of the 2x SSAA buffer
    let step = u_layer_alpha.xy * 0.5;
    let c0 = textureSample(u_layer_tex, u_layer_samp, in.uv + vec2<f32>(-step.x, -step.y));
    let c1 = textureSample(u_layer_tex, u_layer_samp, in.uv + vec2<f32>(step.x, -step.y));
    let c2 = textureSample(u_layer_tex, u_layer_samp, in.uv + vec2<f32>(-step.x, step.y));
    let c3 = textureSample(u_layer_tex, u_layer_samp, in.uv + vec2<f32>(step.x, step.y));
    return (c0 + c1 + c2 + c3) * 0.25;
}
