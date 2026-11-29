use ab_glyph::{Font, FontArc, PxScale, ScaleFont};
use anyhow::{Context, Result, anyhow};
use bytemuck::{Pod, Zeroable};
use glam::Vec2;
use std::collections::HashMap;
use wgpu::util::DeviceExt;

pub const ATLAS_SIZE: u32 = 2048;
pub const ATLAS_MIP_LEVELS: u32 = 4;
pub const MAX_ATLAS_LAYERS: u32 = 48;
pub const MSAA_SAMPLES: u32 = 4;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct ScreenUniform {
    pub screen_size: [f32; 2],
    pub _pad: [f32; 2],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct SpriteInstance {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub origin: [f32; 2],
    pub rotation: f32,
    pub uv_rect: [f32; 4],
    pub color: [f32; 4],
    pub atlas_layer: u32,
    pub flags: u32,
    pub extra: [f32; 4],
}

impl SpriteInstance {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SpriteInstance>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Instance,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 8, shader_location: 1, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 16, shader_location: 2, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 24, shader_location: 3, format: wgpu::VertexFormat::Float32 },
                wgpu::VertexAttribute { offset: 28, shader_location: 4, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 44, shader_location: 5, format: wgpu::VertexFormat::Float32x4 },
                wgpu::VertexAttribute { offset: 60, shader_location: 6, format: wgpu::VertexFormat::Uint32 },
                wgpu::VertexAttribute { offset: 64, shader_location: 7, format: wgpu::VertexFormat::Uint32 },
                wgpu::VertexAttribute { offset: 68, shader_location: 8, format: wgpu::VertexFormat::Float32x4 },
            ],
        }
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct SliderUniform {
    pub screen_size: [f32; 2],
    pub playfield_origin: [f32; 2],
    pub playfield_scale: f32,
    pub _pad0: f32,
    pub _pad1: [f32; 2],
    pub border_color: [f32; 4],
    pub outer_color: [f32; 4],
    pub inner_color: [f32; 4],
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct SliderVertex {
    pub pos: [f32; 2],
    pub radial_dist: f32,
}

impl SliderVertex {
    pub fn desc() -> wgpu::VertexBufferLayout<'static> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<SliderVertex>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &[
                wgpu::VertexAttribute { offset: 0, shader_location: 0, format: wgpu::VertexFormat::Float32x2 },
                wgpu::VertexAttribute { offset: 8, shader_location: 1, format: wgpu::VertexFormat::Float32 },
            ],
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AtlasRegion {
    pub layer: u32,
    pub uv_rect: [f32; 4],
    pub width: u32,
    pub height: u32,
    pub scale_adjust: f32,
}

impl AtlasRegion {
    pub fn display_width(&self) -> f32 {
        self.width as f32 / self.scale_adjust
    }
    pub fn display_height(&self) -> f32 {
        self.height as f32 / self.scale_adjust
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GlyphEntry {
    pub region: AtlasRegion,
    pub advance: f32,
    pub offset_x: f32,
    pub offset_y: f32,
}

#[derive(Debug, Clone, Copy)]
struct AtlasShelf {
    layer: u32,
    y: u32,
    height: u32,
    cur_x: u32,
}

pub struct TextureAtlas {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    cur_layer: u32,
    cur_y: u32,
    shelves: Vec<AtlasShelf>,
    pub white_region: AtlasRegion,
    pub transparent_region: AtlasRegion,
    font: Option<FontArc>,
    glyphs: HashMap<(char, bool), GlyphEntry>,
}

const GLYPH_BASE_PX: f32 = 72.0;

fn downsample_rgba_2x_premul(src: &[u8], w: u32, h: u32) -> Vec<u8> {
    let nw = (w >> 1).max(1);
    let nh = (h >> 1).max(1);
    let mut out = vec![0u8; (nw * nh * 4) as usize];
    for y in 0..nh {
        let sy0 = (y * 2).min(h - 1);
        let sy1 = (y * 2 + 1).min(h - 1);
        for x in 0..nw {
            let sx0 = (x * 2).min(w - 1);
            let sx1 = (x * 2 + 1).min(w - 1);
            let coords = [(sx0, sy0), (sx1, sy0), (sx0, sy1), (sx1, sy1)];
            let (mut sr, mut sg, mut sb, mut sa) = (0.0_f32, 0.0_f32, 0.0_f32, 0.0_f32);
            for (cx, cy) in coords {
                let off = ((cy * w + cx) * 4) as usize;
                let a = src[off + 3] as f32 / 255.0;
                sr += src[off] as f32 * a;
                sg += src[off + 1] as f32 * a;
                sb += src[off + 2] as f32 * a;
                sa += a;
            }
            let dst = ((y * nw + x) * 4) as usize;
            let avg_a = (sa * 0.25).clamp(0.0, 1.0);
            if sa > 1e-5 {
                out[dst] = (sr / sa).round().clamp(0.0, 255.0) as u8;
                out[dst + 1] = (sg / sa).round().clamp(0.0, 255.0) as u8;
                out[dst + 2] = (sb / sa).round().clamp(0.0, 255.0) as u8;
            }
            out[dst + 3] = (avg_a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

impl TextureAtlas {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue) -> Self {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("sprite_atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_SIZE,
                height: ATLAS_SIZE,
                depth_or_array_layers: MAX_ATLAS_LAYERS,
            },
            mip_level_count: ATLAS_MIP_LEVELS,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor {
            dimension: Some(wgpu::TextureViewDimension::D2Array),
            ..Default::default()
        });

        let font = load_system_font();

        let dummy = AtlasRegion {
            layer: 0,
            uv_rect: [0.0; 4],
            width: 1,
            height: 1,
            scale_adjust: 1.0,
        };
        let mut atlas = Self {
            texture,
            view,
            cur_layer: 0,
            cur_y: 0,
            shelves: Vec::new(),
            white_region: dummy,
            transparent_region: dummy,
            font,
            glyphs: HashMap::new(),
        };

        let white = [255u8; 4];
        atlas.white_region = atlas.upload_rgba_raw(queue, 1, 1, 1.0, &white).unwrap();
        let transparent = [0u8; 4];
        atlas.transparent_region = atlas.upload_rgba_raw(queue, 1, 1, 1.0, &transparent).unwrap();
        atlas
    }

    pub fn upload_rgba(
        &mut self,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        scale_adjust: f32,
        rgba: &[u8],
    ) -> Result<AtlasRegion> {
        if width == 0 || height == 0 || rgba.chunks_exact(4).all(|px| px[3] == 0) {
            return Ok(self.transparent_region);
        }
        self.upload_rgba_raw(queue, width, height, scale_adjust, rgba)
    }

    fn upload_rgba_raw(
        &mut self,
        queue: &wgpu::Queue,
        mut width: u32,
        mut height: u32,
        mut scale_adjust: f32,
        rgba: &[u8],
    ) -> Result<AtlasRegion> {
        let owned: Option<Vec<u8>> = if width > ATLAS_SIZE - 16 || height > ATLAS_SIZE - 16 {
            let max_d = (ATLAS_SIZE - 16) as f32;
            let s = (max_d / width as f32).min(max_d / height as f32);
            let nw = ((width as f32 * s).round() as u32).max(1);
            let nh = ((height as f32 * s).round() as u32).max(1);
            let img = image::RgbaImage::from_raw(width, height, rgba.to_vec())
                .ok_or_else(|| anyhow!("Invalid RGBA buffer"))?;
            let resized = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::CatmullRom);
            scale_adjust *= s;
            width = nw;
            height = nh;
            Some(resized.into_raw())
        } else {
            None
        };
        let pixels: &[u8] = owned.as_deref().unwrap_or(rgba);

        // Align regions to multiples of 8 (1 << (ATLAS_MIP_LEVELS - 1)) so every mip level stays grid-isolated
        let pad = 8u32;
        let alloc_w = (width + pad * 2 + 7) & !7;
        let alloc_h = (height + pad * 2 + 7) & !7;

        // Try reusing an existing compatible shelf across previously opened layers first
        let mut chosen_shelf = None;
        for (i, s) in self.shelves.iter().enumerate() {
            if s.cur_x + alloc_w <= ATLAS_SIZE
                && alloc_h <= s.height
                && s.height <= alloc_h.saturating_mul(2).max(96)
            {
                chosen_shelf = Some(i);
                break;
            }
        }
        // Second pass: any shelf with enough space regardless of height ratio
        if chosen_shelf.is_none() {
            for (i, s) in self.shelves.iter().enumerate() {
                if s.cur_x + alloc_w <= ATLAS_SIZE && alloc_h <= s.height {
                    chosen_shelf = Some(i);
                    break;
                }
            }
        }

        let (layer, x0, y0) = if let Some(idx) = chosen_shelf {
            let s = &mut self.shelves[idx];
            let x = s.cur_x;
            s.cur_x += alloc_w;
            (s.layer, x, s.y)
        } else {
            if self.cur_y + alloc_h > ATLAS_SIZE {
                if self.cur_layer + 1 >= MAX_ATLAS_LAYERS {
                    anyhow::bail!("Texture atlas out of layers (limit {MAX_ATLAS_LAYERS})");
                }
                self.cur_layer += 1;
                self.cur_y = 0;
            }
            let sy = self.cur_y;
            let sh = alloc_h;
            let layer = self.cur_layer;
            self.cur_y += sh;
            self.shelves.push(AtlasShelf {
                layer,
                y: sy,
                height: sh,
                cur_x: alloc_w,
            });
            (layer, 0, sy)
        };

        let px = x0 + pad;
        let py = y0 + pad;

        // Build padded buffer with full clamped edges (safe across all 4 mip levels)
        let mut padded = vec![0u8; (alloc_w * alloc_h * 4) as usize];
        for y in 0..height {
            let src_row = &pixels[(y * width * 4) as usize..((y + 1) * width * 4) as usize];
            let dst_row_start = ((y + pad) * alloc_w * 4) as usize;
            let dst_off = dst_row_start + (pad * 4) as usize;
            padded[dst_off..dst_off + (width * 4) as usize].copy_from_slice(src_row);
            let l_px = &src_row[0..4];
            let r_px = &src_row[(width as usize - 1) * 4..width as usize * 4];
            for cx in 0..pad {
                let off = dst_row_start + (cx * 4) as usize;
                padded[off..off + 4].copy_from_slice(l_px);
            }
            for cx in (pad + width)..alloc_w {
                let off = dst_row_start + (cx * 4) as usize;
                padded[off..off + 4].copy_from_slice(r_px);
            }
        }
        let row_bytes = (alloc_w * 4) as usize;
        let first_inner = padded[(pad as usize) * row_bytes..(pad as usize + 1) * row_bytes].to_vec();
        let last_inner = padded[((pad + height - 1) as usize) * row_bytes..((pad + height) as usize) * row_bytes].to_vec();
        for cy in 0..pad {
            let off = (cy as usize) * row_bytes;
            padded[off..off + row_bytes].copy_from_slice(&first_inner);
        }
        for cy in (pad + height)..alloc_h {
            let off = (cy as usize) * row_bytes;
            padded[off..off + row_bytes].copy_from_slice(&last_inner);
        }

        let mut mip_w = alloc_w;
        let mut mip_h = alloc_h;
        let mut mip_data = padded;
        for mip in 0..ATLAS_MIP_LEVELS {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: mip,
                    origin: wgpu::Origin3d {
                        x: x0 >> mip,
                        y: y0 >> mip,
                        z: layer,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &mip_data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(mip_w * 4),
                    rows_per_image: Some(mip_h),
                },
                wgpu::Extent3d {
                    width: mip_w,
                    height: mip_h,
                    depth_or_array_layers: 1,
                },
            );
            if mip + 1 < ATLAS_MIP_LEVELS && mip_w >= 2 && mip_h >= 2 {
                let nw = mip_w >> 1;
                let nh = mip_h >> 1;
                mip_data = downsample_rgba_2x_premul(&mip_data, mip_w, mip_h);
                mip_w = nw;
                mip_h = nh;
            }
        }

        let inv = 1.0 / ATLAS_SIZE as f32;
        Ok(AtlasRegion {
            layer,
            uv_rect: [
                px as f32 * inv,
                py as f32 * inv,
                (px + width) as f32 * inv,
                (py + height) as f32 * inv,
            ],
            width,
            height,
            scale_adjust,
        })
    }

    pub fn get_or_rasterize_glyph(&mut self, queue: &wgpu::Queue, ch: char) -> Option<GlyphEntry> {
        if let Some(&g) = self.glyphs.get(&(ch, false)) {
            return Some(g);
        }
        let font = self.font.as_ref()?;
        let px_scale = PxScale::from(72.0);
        let scaled = font.as_scaled(px_scale);
        let glyph_id = font.glyph_id(ch);
        let advance = scaled.h_advance(glyph_id);
        let q_glyph = glyph_id.with_scale_and_position(px_scale, ab_glyph::point(0.0, 0.0));

        let Some(outlined) = font.outline_glyph(q_glyph) else {
            let entry = GlyphEntry {
                region: self.white_region,
                advance,
                offset_x: 0.0,
                offset_y: 0.0,
            };
            self.glyphs.insert((ch, false), entry);
            return Some(entry);
        };

        let bounds = outlined.px_bounds();
        let w = bounds.width().ceil().max(1.0) as u32;
        let h = bounds.height().ceil().max(1.0) as u32;
        let mut rgba = vec![255u8; (w * h * 4) as usize];
        for px in rgba.chunks_exact_mut(4) {
            px[3] = 0;
        }
        outlined.draw(|x, y, c| {
            if x < w && y < h {
                let idx = ((y * w + x) * 4) as usize;
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = (c.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        });

        let region = self.upload_rgba(queue, w, h, 1.0, &rgba).ok()?;
        let entry = GlyphEntry {
            region,
            advance,
            offset_x: bounds.min.x,
            offset_y: bounds.min.y,
        };
        self.glyphs.insert((ch, false), entry);
        Some(entry)
    }

    pub fn measure_text(&mut self, queue: &wgpu::Queue, text: &str, font_px: f32) -> (f32, f32) {
        let scale = font_px / GLYPH_BASE_PX;
        let mut w = 0.0_f32;
        for ch in text.chars() {
            if let Some(g) = self.get_or_rasterize_glyph(queue, ch) {
                w += g.advance * scale;
            }
        }
        (w, font_px)
    }

    pub fn push_text_instances(
        &mut self,
        queue: &wgpu::Queue,
        out: &mut Vec<SpriteInstance>,
        text: &str,
        pos: [f32; 2],
        font_px: f32,
        align_x: f32, // 0=left, 0.5=center, 1=right
        align_y: f32, // 0=top, 0.5=center, 1=bottom
        color: [f32; 4],
    ) {
        let scale = font_px / GLYPH_BASE_PX;
        let (total_w, _) = self.measure_text(queue, text, font_px);
        let mut pen_x = pos[0] - total_w * align_x;
        let baseline_y = pos[1] - font_px * align_y + font_px * 0.82;

        for ch in text.chars() {
            let Some(g) = self.get_or_rasterize_glyph(queue, ch) else {
                continue;
            };
            if !ch.is_whitespace() && g.region.width > 1 {
                out.push(SpriteInstance {
                    pos: [pen_x + g.offset_x * scale, baseline_y + g.offset_y * scale],
                    size: [g.region.width as f32 * scale, g.region.height as f32 * scale],
                    origin: [0.0, 0.0],
                    rotation: 0.0,
                    uv_rect: g.region.uv_rect,
                    color,
                    atlas_layer: g.region.layer,
                    flags: 4,
                    extra: [0.0; 4],
                });
            }
            pen_x += g.advance * scale;
        }
    }
}

fn load_system_font() -> Option<FontArc> {
    let candidates = [
        r"C:\Windows\Fonts\segoeui.ttf",
        r"C:\Windows\Fonts\arial.ttf",
        r"C:\Windows\Fonts\tahoma.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            if let Ok(font) = FontArc::try_from_vec(bytes) {
                return Some(font);
            }
        }
    }
    None
}

pub struct GpuContext {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub adapter_name: String,
    pub width: u32,
    pub height: u32,
    pub render_width: u32,
    pub render_height: u32,
    pub ssaa_scale: u32,
    pub main_msaa: wgpu::TextureView,
    pub main_resolve_tex: wgpu::Texture,
    pub main_resolve_view: wgpu::TextureView,
    pub ssaa_resolve_view: Option<wgpu::TextureView>,
    pub downsample_pipeline: Option<wgpu::RenderPipeline>,
    pub downsample_bind_group: Option<wgpu::BindGroup>,
    pub slider_msaa: wgpu::TextureView,
    pub slider_resolve_tex: wgpu::Texture,
    pub slider_resolve_view: wgpu::TextureView,
    pub slider_depth_view: wgpu::TextureView,
    pub sampler: wgpu::Sampler,
    pub screen_uniform_buf: wgpu::Buffer,
    pub sprite_bind_group: wgpu::BindGroup,
    pub normal_pipeline: wgpu::RenderPipeline,
    pub additive_pipeline: wgpu::RenderPipeline,
    pub slider_pipeline: wgpu::RenderPipeline,
    pub slider_bgl: wgpu::BindGroupLayout,
    pub blit_pipeline: wgpu::RenderPipeline,
    pub slider_blit_pipeline: wgpu::RenderPipeline,
    pub blit_bgl: wgpu::BindGroupLayout,
    pub video_bg_tex: wgpu::Texture,
    pub video_bg_view: wgpu::TextureView,
    pub staging_ring: [wgpu::Buffer; 3],
    pub atlas: TextureAtlas,
}

impl GpuContext {
    pub fn scene_resolve_view(&self) -> &wgpu::TextureView {
        self.ssaa_resolve_view.as_ref().unwrap_or(&self.main_resolve_view)
    }

    pub(crate) fn begin_main_pass<'a>(
        &self,
        encoder: &'a mut wgpu::CommandEncoder,
        clear: bool,
        resolve: bool,
    ) -> wgpu::RenderPass<'a> {
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("main_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.main_msaa,
                resolve_target: resolve.then(|| self.scene_resolve_view()),
                ops: wgpu::Operations {
                    load: if clear {
                        wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                    } else {
                        wgpu::LoadOp::Load
                    },
                    store: if resolve {
                        wgpu::StoreOp::Discard
                    } else {
                        wgpu::StoreOp::Store
                    },
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        })
    }

    pub fn run_downsample_if_needed(&self, encoder: &mut wgpu::CommandEncoder) {
        let (Some(pipe), Some(bg)) = (&self.downsample_pipeline, &self.downsample_bind_group) else {
            return;
        };
        let mut dpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("ssaa_downsample"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &self.main_resolve_view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        dpass.set_pipeline(pipe);
        dpass.set_bind_group(0, bg, &[]);
        dpass.draw(0..3, 0..1);
    }

    pub fn new(width: u32, height: u32, requested_ssaa: u32) -> Result<Self> {
        static WGPU_INSTANCE: std::sync::OnceLock<wgpu::Instance> = std::sync::OnceLock::new();
        static WGPU_INIT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

        let _init_guard = WGPU_INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let instance = WGPU_INSTANCE.get_or_init(|| {
            wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends: wgpu::Backends::VULKAN | wgpu::Backends::DX12,
                ..Default::default()
            })
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .ok_or_else(|| anyhow!("No hardware GPU adapter found for wgpu"))?;

        let adapter_name = adapter.get_info().name;
        let (device, queue) = pollster::block_on(adapter.request_device(
            &wgpu::DeviceDescriptor {
                label: Some("tfgosu_device"),
                required_features: wgpu::Features::empty(),
                required_limits: wgpu::Limits::default(),
                memory_hints: wgpu::MemoryHints::Performance,
            },
            None,
        ))
        .context("Failed to create wgpu device")?;
        drop(_init_guard);

        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("osu_shaders"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders.wgsl").into()),
        });

        let ssaa_scale = if requested_ssaa >= 2
            && width.saturating_mul(2) <= 8192
            && height.saturating_mul(2) <= 8192
        {
            2
        } else {
            1
        };
        let render_width = width * ssaa_scale;
        let render_height = height * ssaa_scale;

        let make_tex = |label: &str, tw: u32, th: u32, samples: u32, usage: wgpu::TextureUsages| {
            let tex = device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: tw,
                    height: th,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: samples,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage,
                view_formats: &[],
            });
            let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
            (tex, view)
        };

        let (_, main_msaa) = make_tex(
            "main_msaa",
            render_width,
            render_height,
            MSAA_SAMPLES,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let (main_resolve_tex, main_resolve_view) = make_tex(
            "main_resolve",
            width,
            height,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        );
        let ssaa_resolve_view = if ssaa_scale > 1 {
            let (_, view) = make_tex(
                "ssaa_resolve",
                render_width,
                render_height,
                1,
                wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
            );
            Some(view)
        } else {
            None
        };
        let (_, slider_msaa) = make_tex(
            "slider_msaa",
            render_width,
            render_height,
            MSAA_SAMPLES,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let (slider_resolve_tex, slider_resolve_view) = make_tex(
            "slider_resolve",
            render_width,
            render_height,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let slider_depth_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("slider_depth"),
            size: wgpu::Extent3d {
                width: render_width,
                height: render_height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: MSAA_SAMPLES,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Depth32Float,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let slider_depth_view = slider_depth_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let (video_bg_tex, video_bg_view) = make_tex(
            "video_bg",
            width,
            height,
            1,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );

        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            ..Default::default()
        });

        let atlas = TextureAtlas::new(&device, &queue);

        let screen_uniform = ScreenUniform {
            screen_size: [render_width as f32, render_height as f32],
            _pad: [0.0; 2],
        };
        let screen_uniform_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("screen_uniform"),
            contents: bytemuck::bytes_of(&screen_uniform),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });

        let sprite_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sprite_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2Array,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });

        let sprite_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("sprite_bg"),
            layout: &sprite_bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: screen_uniform_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&atlas.view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });

        let sprite_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("sprite_pl"),
            bind_group_layouts: &[&sprite_bgl],
            push_constant_ranges: &[],
        });

        let make_sprite_pipeline = |label: &str, blend: wgpu::BlendState| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&sprite_pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_sprite"),
                    compilation_options: Default::default(),
                    buffers: &[SpriteInstance::desc()],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some("fs_sprite"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: MSAA_SAMPLES,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview: None,
                cache: None,
            })
        };

        let normal_pipeline = make_sprite_pipeline("normal_sprite", wgpu::BlendState::ALPHA_BLENDING);
        let additive_blend = wgpu::BlendState {
            color: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::SrcAlpha,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
            alpha: wgpu::BlendComponent {
                src_factor: wgpu::BlendFactor::Zero,
                dst_factor: wgpu::BlendFactor::One,
                operation: wgpu::BlendOperation::Add,
            },
        };
        let additive_pipeline = make_sprite_pipeline("additive_sprite", additive_blend);

        // Slider pipeline
        let slider_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("slider_bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let slider_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("slider_pl"),
            bind_group_layouts: &[&slider_bgl],
            push_constant_ranges: &[],
        });
        let slider_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("slider_pipe"),
            layout: Some(&slider_pl),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_slider"),
                compilation_options: Default::default(),
                buffers: &[SliderVertex::desc()],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_slider"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState::REPLACE),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(wgpu::DepthStencilState {
                format: wgpu::TextureFormat::Depth32Float,
                depth_write_enabled: true,
                depth_compare: wgpu::CompareFunction::LessEqual,
                stencil: wgpu::StencilState::default(),
                bias: wgpu::DepthBiasState::default(),
            }),
            multisample: wgpu::MultisampleState {
                count: MSAA_SAMPLES,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview: None,
            cache: None,
        });

        // Blit pipeline (shared for slider resolve layers and beatmap background video)
        let blit_bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("blit_bgl"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let blit_pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("blit_pl"),
            bind_group_layouts: &[&blit_bgl],
            push_constant_ranges: &[],
        });
        let make_blit_pipeline = |label: &str, fs_entry: &str, blend: wgpu::BlendState, samples: u32| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&blit_pl),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_blit"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fs_entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: wgpu::TextureFormat::Rgba8Unorm,
                        blend: Some(blend),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState {
                    count: samples,
                    mask: !0,
                    alpha_to_coverage_enabled: false,
                },
                multiview: None,
                cache: None,
            })
        };

        let blit_pipeline = make_blit_pipeline(
            "blit_pipe",
            "fs_blit",
            wgpu::BlendState::ALPHA_BLENDING,
            MSAA_SAMPLES,
        );
        let slider_blit_pipeline = make_blit_pipeline(
            "slider_blit_pipe",
            "fs_blit_premul",
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING,
            MSAA_SAMPLES,
        );

        let (downsample_pipeline, downsample_bind_group) = if let Some(ref ssaa_view) = ssaa_resolve_view {
            let ds_pipe = make_blit_pipeline(
                "ssaa_downsample_pipe",
                "fs_downsample_2x",
                wgpu::BlendState::REPLACE,
                1,
            );
            let step_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("ssaa_step_uniform"),
                contents: bytemuck::bytes_of(&[
                    1.0 / render_width as f32,
                    1.0 / render_height as f32,
                    0.0_f32,
                    0.0_f32,
                ]),
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let ds_bg = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("ssaa_downsample_bg"),
                layout: &blit_bgl,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(ssaa_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: step_buf.as_entire_binding(),
                    },
                ],
            });
            (Some(ds_pipe), Some(ds_bg))
        } else {
            (None, None)
        };

        let padded_bytes_per_row = aligned_bytes_per_row(width);
        let buf_size = (padded_bytes_per_row * height) as u64;
        let make_staging = |i: usize| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(&format!("staging_{i}")),
                size: buf_size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        };
        let staging_ring = [make_staging(0), make_staging(1), make_staging(2)];

        Ok(Self {
            device,
            queue,
            adapter_name,
            width,
            height,
            render_width,
            render_height,
            ssaa_scale,
            main_msaa,
            main_resolve_tex,
            main_resolve_view,
            ssaa_resolve_view,
            downsample_pipeline,
            downsample_bind_group,
            slider_msaa,
            slider_resolve_tex,
            slider_resolve_view,
            slider_depth_view,
            sampler,
            screen_uniform_buf,
            sprite_bind_group,
            normal_pipeline,
            additive_pipeline,
            slider_pipeline,
            slider_bgl,
            blit_pipeline,
            slider_blit_pipeline,
            blit_bgl,
            video_bg_tex,
            video_bg_view,
            staging_ring,
            atlas,
        })
    }

    pub fn upload_video_frame(&self, rgba: &[u8]) {
        let expected = (self.width * self.height * 4) as usize;
        if rgba.len() < expected {
            return;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.video_bg_tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &rgba[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(self.width * 4),
                rows_per_image: Some(self.height),
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
    }

    pub(crate) fn copy_frame_to_buffer(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        buffer: &wgpu::Buffer,
    ) {
        encoder.copy_texture_to_buffer(
            self.main_resolve_tex.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(aligned_bytes_per_row(self.width)),
                    rows_per_image: Some(self.height),
                },
            },
            wgpu::Extent3d {
                width: self.width,
                height: self.height,
                depth_or_array_layers: 1,
            },
        );
    }
}

pub fn aligned_bytes_per_row(width: u32) -> u32 {
    let raw = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    ((raw + align - 1) / align) * align
}

pub fn extract_tight_rgba(mapped: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    copy_tight_rgba(mapped, width, height, &mut out);
    out
}

pub(crate) fn copy_tight_rgba(mapped: &[u8], width: u32, height: u32, out: &mut Vec<u8>) {
    let row_bytes = (width * 4) as usize;
    let padded_bpr = aligned_bytes_per_row(width) as usize;
    out.clear();
    if padded_bpr == row_bytes {
        let need = row_bytes * (height as usize);
        out.extend_from_slice(&mapped[..need.min(mapped.len())]);
        return;
    }
    out.reserve(row_bytes * (height as usize));
    for y in 0..(height as usize) {
        let start = y * padded_bpr;
        let end = start + row_bytes;
        if end <= mapped.len() {
            out.extend_from_slice(&mapped[start..end]);
        }
    }
}

pub fn build_slider_mesh(
    stacked_start: Vec2,
    curve_points: &[Vec2],
    curve_lengths: &[f64],
    total_dist: f64,
    radius: f32,
    snake_start: f64,
    snake_end: f64,
) -> Vec<SliderVertex> {
    if curve_points.is_empty() {
        return Vec::new();
    }

    let d0 = snake_start.clamp(0.0, 1.0) * total_dist;
    let d1 = snake_end.clamp(0.0, 1.0) * total_dist;
    if d1 < d0 {
        return Vec::new();
    }

    let mut sub_pts: Vec<Vec2> = Vec::with_capacity(curve_points.len().min(64) + 2);
    let interp = |d: f64| -> Vec2 {
        if curve_points.len() == 1 || curve_lengths.len() != curve_points.len() {
            return curve_points[0];
        }
        let idx = match curve_lengths.binary_search_by(|l| l.partial_cmp(&d).unwrap_or(std::cmp::Ordering::Equal)) {
            Ok(i) => i,
            Err(i) => i,
        };
        if idx == 0 {
            return curve_points[0];
        }
        if idx >= curve_points.len() {
            return *curve_points.last().unwrap();
        }
        let l0 = curve_lengths[idx - 1];
        let l1 = curve_lengths[idx];
        if (l1 - l0).abs() < 1e-6 {
            return curve_points[idx - 1];
        }
        curve_points[idx - 1].lerp(curve_points[idx], ((d - l0) / (l1 - l0)) as f32)
    };

    let p_start = stacked_start + interp(d0);
    sub_pts.push(p_start);
    let mut last_kept = p_start;
    for (i, &pt) in curve_points.iter().enumerate() {
        let l = curve_lengths.get(i).copied().unwrap_or(0.0);
        if l > d0 && l < d1 {
            let wp = stacked_start + pt;
            if wp.distance(last_kept) >= 0.45 {
                sub_pts.push(wp);
                last_kept = wp;
            }
        }
    }
    let p_end = stacked_start + interp(d1);
    if p_end.distance(last_kept) > 0.05 {
        sub_pts.push(p_end);
    }

    const CAP_SEGMENTS: usize = 72;
    static CAP_DIRECTIONS: std::sync::OnceLock<[Vec2; CAP_SEGMENTS + 1]> = std::sync::OnceLock::new();
    let cap_directions = CAP_DIRECTIONS.get_or_init(|| {
        std::array::from_fn(|i| {
            let angle = (i as f32 / CAP_SEGMENTS as f32) * std::f32::consts::TAU;
            Vec2::new(angle.cos(), angle.sin())
        })
    });
    let cap_offsets = cap_directions.map(|direction| direction * radius);
    let mut verts = Vec::with_capacity(sub_pts.len() * (12 + CAP_SEGMENTS * 3));

    // Segment quads (split along spine for exact radial_dist = 0 at center, 1 at edge)
    for w in sub_pts.windows(2) {
        let a = w[0];
        let b = w[1];
        let dir = b - a;
        let len = dir.length();
        if len < 1e-4 {
            continue;
        }
        let perp = Vec2::new(-dir.y, dir.x) / len * radius;
        let al = a + perp;
        let ar = a - perp;
        let bl = b + perp;
        let br = b - perp;

        // Left half
        verts.push(SliderVertex { pos: [a.x, a.y], radial_dist: 0.0 });
        verts.push(SliderVertex { pos: [b.x, b.y], radial_dist: 0.0 });
        verts.push(SliderVertex { pos: [bl.x, bl.y], radial_dist: 1.0 });
        verts.push(SliderVertex { pos: [a.x, a.y], radial_dist: 0.0 });
        verts.push(SliderVertex { pos: [bl.x, bl.y], radial_dist: 1.0 });
        verts.push(SliderVertex { pos: [al.x, al.y], radial_dist: 1.0 });

        // Right half
        verts.push(SliderVertex { pos: [a.x, a.y], radial_dist: 0.0 });
        verts.push(SliderVertex { pos: [br.x, br.y], radial_dist: 1.0 });
        verts.push(SliderVertex { pos: [b.x, b.y], radial_dist: 0.0 });
        verts.push(SliderVertex { pos: [a.x, a.y], radial_dist: 0.0 });
        verts.push(SliderVertex { pos: [ar.x, ar.y], radial_dist: 1.0 });
        verts.push(SliderVertex { pos: [br.x, br.y], radial_dist: 1.0 });
    }

    // Round caps / joints at every vertex
    for &c in &sub_pts {
        for offsets in cap_offsets.windows(2) {
            let p0 = c + offsets[0];
            let p1 = c + offsets[1];
            verts.push(SliderVertex { pos: [c.x, c.y], radial_dist: 0.0 });
            verts.push(SliderVertex { pos: [p0.x, p0.y], radial_dist: 1.0 });
            verts.push(SliderVertex { pos: [p1.x, p1.y], radial_dist: 1.0 });
        }
    }

    verts
}
