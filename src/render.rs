//! Dibujado en GPU: una única lista de rectángulos y glifos en orden de pintado.

use std::collections::HashMap;
use std::sync::Arc;

use alacritty_terminal::vte::ansi::Rgb;
use bytemuck::{Pod, Zeroable};
use crossfont::{
    BitmapBuffer, Error as FontError, FontDesc, FontKey, GlyphKey, Rasterize, Rasterizer,
    Size as FontSize, Slant, Style, Weight,
};
use winit::window::Window;

use crate::layout::Rect;

const ATLAS: u32 = 1024;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Inst {
    pos: [f32; 2],
    size: [f32; 2],
    uv: [f32; 2],
    color: [u8; 4],
    kind: u32,
}

#[derive(Clone, Copy)]
struct Glyph {
    left: f32,
    top: f32,
    size: [f32; 2],
    uv: [f32; 2],
    kind: u32,
}

/// Variante de fuente. `Ui` es más pequeña, para pestañas y paneles.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Face {
    Regular,
    Bold,
    Italic,
    BoldItalic,
    Ui,
}

#[derive(Clone, Copy, Debug)]
pub struct Metrics {
    pub w: f32,
    pub h: f32,
    baseline: f32,
    pub line: f32,
    pub underline: f32,
    pub strikeout: f32,
}

struct Fonts {
    raster: Rasterizer,
    keys: [FontKey; 5],
    size: FontSize,
    ui_size: FontSize,
}

pub struct Renderer {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind: wgpu::BindGroup,
    uniforms: wgpu::Buffer,
    instances: wgpu::Buffer,
    atlas: wgpu::Texture,
    shelf: (u32, u32, u32),
    overflowed: bool,
    glyphs: HashMap<(char, Face), Option<Glyph>>,
    fonts: Fonts,
    list: Vec<Inst>,
    pub cell: Metrics,
    pub ui: Metrics,
}

impl Renderer {
    pub fn new(window: Arc<Window>, font: &str, pt: f32) -> Result<Self, String> {
        let size = window.inner_size();
        let scale = window.scale_factor() as f32;
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::METAL;
        let instance = wgpu::Instance::new(desc);
        let surface = instance.create_surface(window).map_err(|e| e.to_string())?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: Some(&surface),
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            required_limits: wgpu::Limits::downlevel_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| e.to_string())?;

        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("La pantalla no es compatible")?;
        let caps = surface.get_capabilities(&adapter);
        // Mezcla en espacio gamma, como el resto de terminales.
        config.format = wgpu::TextureFormat::Bgra8Unorm;
        config.present_mode = wgpu::PresentMode::Fifo;
        config.desired_maximum_frame_latency = 1;
        if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::PostMultiplied) {
            config.alpha_mode = wgpu::CompositeAlphaMode::PostMultiplied;
        }
        surface.configure(&device, &config);

        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let attributes = wgpu::vertex_attr_array![
            0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Unorm8x4, 4 => Uint32
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<Inst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: config.format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let uniforms = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let atlas = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: ATLAS, height: ATLAS, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniforms.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &atlas.create_view(&Default::default()),
                    ),
                },
            ],
        });
        let instances = instance_buffer(&device, 4096);
        let (fonts, cell, ui) = load_fonts(font, pt, scale)?;

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind,
            uniforms,
            instances,
            atlas,
            shelf: (0, 0, 0),
            overflowed: false,
            glyphs: HashMap::new(),
            fonts,
            list: Vec::new(),
            cell,
            ui,
        })
    }

    pub fn set_font(&mut self, font: &str, pt: f32, scale: f32) -> Result<(), String> {
        let (fonts, cell, ui) = load_fonts(font, pt, scale)?;
        (self.fonts, self.cell, self.ui) = (fonts, cell, ui);
        self.clear_atlas();
        Ok(())
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        if w > 0 && h > 0 && (w, h) != (self.config.width, self.config.height) {
            (self.config.width, self.config.height) = (w, h);
            self.surface.configure(&self.device, &self.config);
        }
    }

    pub fn size(&self) -> (f32, f32) {
        (self.config.width as f32, self.config.height as f32)
    }

    pub fn begin(&mut self) {
        self.list.clear();
    }

    /// Indica (una vez) que el atlas se llenó y hay que repetir el fotograma.
    pub fn take_overflow(&mut self) -> bool {
        std::mem::take(&mut self.overflowed)
    }

    pub fn rect(&mut self, r: Rect, color: Rgb, alpha: f32, radius: f32) {
        self.list.push(Inst {
            pos: [r.x, r.y],
            size: [r.w, r.h],
            uv: [radius, 0.0],
            color: rgba(color, alpha),
            kind: 0,
        });
    }

    /// Dibuja un carácter en la celda cuya esquina superior izquierda es (x, y).
    pub fn glyph(&mut self, ch: char, face: Face, x: f32, y: f32, color: Rgb, alpha: f32) {
        let m = if face == Face::Ui { self.ui } else { self.cell };
        if face != Face::Ui && self.block(ch, x, y, color, alpha) {
            return;
        }
        let Some(g) = self.lookup(ch, face) else { return };
        self.list.push(Inst {
            pos: [x + g.left, y + m.baseline - g.top],
            size: g.size,
            uv: g.uv,
            color: rgba(color, alpha),
            kind: g.kind,
        });
    }

    /// Texto de interfaz; se recorta con «…» y devuelve el ancho usado.
    pub fn label(&mut self, text: &str, x: f32, y: f32, max_w: f32, color: Rgb, alpha: f32) -> f32 {
        use unicode_width::UnicodeWidthChar;
        let max = (max_w / self.ui.w) as usize;
        let total: usize = text.chars().map(|c| c.width().unwrap_or(0)).sum();
        let mut col = 0;
        for c in text.chars() {
            let w = c.width().unwrap_or(0);
            if total > max && col + w + 1 > max {
                if col < max {
                    self.glyph('…', Face::Ui, x + col as f32 * self.ui.w, y, color, alpha);
                    col += 1;
                }
                break;
            }
            self.glyph(c, Face::Ui, x + col as f32 * self.ui.w, y, color, alpha);
            col += w;
        }
        col as f32 * self.ui.w
    }

    /// Bloques U+2580–U+259F dibujados a mano para que encajen sin costuras.
    fn block(&mut self, ch: char, x: f32, y: f32, color: Rgb, alpha: f32) -> bool {
        let Metrics { w, h, .. } = self.cell;
        let mut part = |x0: f32, y0: f32, x1: f32, y1: f32, a: f32| {
            let (x0, x1) = ((x0 * w).round(), (x1 * w).round());
            let (y0, y1) = ((y0 * h).round(), (y1 * h).round());
            let r = Rect { x: x + x0, y: y + y0, w: x1 - x0, h: y1 - y0 };
            self.rect(r, color, alpha * a, 0.0);
        };
        let n = ch as u32;
        match n {
            0x2580 => part(0., 0., 1., 0.5, 1.),
            0x2581..=0x2588 => part(0., 1. - (n - 0x2580) as f32 / 8., 1., 1., 1.),
            0x2589..=0x258f => part(0., 0., (0x2590 - n) as f32 / 8., 1., 1.),
            0x2590 => part(0.5, 0., 1., 1., 1.),
            0x2591..=0x2593 => part(0., 0., 1., 1., (n - 0x2590) as f32 / 4.),
            0x2594 => part(0., 0., 1., 0.125, 1.),
            0x2595 => part(0.875, 0., 1., 1., 1.),
            0x2596..=0x259f => {
                // Bits: superior izq., superior der., inferior izq., inferior der.
                let q = [4u8, 8, 1, 13, 9, 7, 11, 2, 6, 14][(n - 0x2596) as usize];
                for (bit, qx, qy) in [(1, 0., 0.), (2, 0.5, 0.), (4, 0., 0.5), (8, 0.5, 0.5)] {
                    if q & bit != 0 {
                        part(qx, qy, qx + 0.5, qy + 0.5, 1.);
                    }
                }
            },
            _ => return false,
        }
        true
    }

    fn lookup(&mut self, ch: char, face: Face) -> Option<Glyph> {
        if ch == ' ' || ch.is_control() {
            return None;
        }
        if let Some(g) = self.glyphs.get(&(ch, face)) {
            return *g;
        }
        let size = if face == Face::Ui { self.fonts.ui_size } else { self.fonts.size };
        let key = GlyphKey { character: ch, font_key: self.fonts.keys[face as usize], size };
        let raster = match self.fonts.raster.get_glyph(key) {
            Ok(g) | Err(FontError::MissingGlyph(g)) => g,
            Err(_) => return None,
        };
        let (w, h) = (raster.width.max(0) as u32, raster.height.max(0) as u32);
        let glyph = if w == 0 || h == 0 || w >= ATLAS || h >= ATLAS {
            None
        } else {
            let (kind, pixels) = match raster.buffer {
                BitmapBuffer::Rgb(b) => (1, b.as_chunks::<3>().0.iter().flat_map(|p| [255, 255, 255, p[1]]).collect()),
                BitmapBuffer::Rgba(b) => (2, b),
            };
            let (u, v) = self.upload(w, h, &pixels);
            Some(Glyph {
                left: raster.left as f32,
                top: raster.top as f32,
                size: [w as f32, h as f32],
                uv: [u as f32, v as f32],
                kind,
            })
        };
        self.glyphs.insert((ch, face), glyph);
        glyph
    }

    fn upload(&mut self, w: u32, h: u32, pixels: &[u8]) -> (u32, u32) {
        let (mut x, mut y, mut row) = self.shelf;
        if x + w > ATLAS {
            (x, y, row) = (0, y + row + 1, 0);
        }
        if y + h > ATLAS {
            self.clear_atlas();
            self.overflowed = true;
            (x, y, row) = (0, 0, 0);
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.atlas,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(w * 4),
                rows_per_image: None,
            },
            wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
        );
        self.shelf = (x + w + 1, y, row.max(h));
        (x, y)
    }

    fn clear_atlas(&mut self) {
        self.glyphs.clear();
        self.shelf = (0, 0, 0);
    }

    pub fn present(&mut self, background: Rgb, opacity: f32) {
        use wgpu::CurrentSurfaceTexture as Current;
        let frame = match self.surface.get_current_texture() {
            Current::Success(f) | Current::Suboptimal(f) => f,
            Current::Outdated | Current::Lost => {
                self.surface.configure(&self.device, &self.config);
                match self.surface.get_current_texture() {
                    Current::Success(f) | Current::Suboptimal(f) => f,
                    _ => return,
                }
            },
            _ => return,
        };
        let needed = (self.list.len() * size_of::<Inst>()) as u64;
        if needed > self.instances.size() {
            self.instances = instance_buffer(&self.device, self.list.len().next_power_of_two());
        }
        let (w, h) = self.size();
        self.queue.write_buffer(&self.uniforms, 0, bytemuck::cast_slice(&[w, h, 0.0, 0.0]));
        self.queue.write_buffer(&self.instances, 0, bytemuck::cast_slice(&self.list));

        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let c = |v: u8| v as f64 / 255.0 * opacity as f64;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: c(background.r),
                            g: c(background.g),
                            b: c(background.b),
                            a: opacity as f64,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            if !self.list.is_empty() {
                pass.set_pipeline(&self.pipeline);
                pass.set_bind_group(0, &self.bind, &[]);
                pass.set_vertex_buffer(0, self.instances.slice(..needed));
                pass.draw(0..4, 0..self.list.len() as u32);
            }
        }
        self.queue.submit([encoder.finish()]);
        self.queue.present(frame);
    }
}

fn instance_buffer(device: &wgpu::Device, count: usize) -> wgpu::Buffer {
    device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (count * size_of::<Inst>()) as u64,
        usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}

fn rgba(c: Rgb, alpha: f32) -> [u8; 4] {
    [c.r, c.g, c.b, (alpha.clamp(0.0, 1.0) * 255.0).round() as u8]
}

fn load_fonts(name: &str, pt: f32, scale: f32) -> Result<(Fonts, Metrics, Metrics), String> {
    let mut raster = Rasterizer::new().map_err(|e| e.to_string())?;
    let size = FontSize::new(pt * scale);
    let ui_size = FontSize::new(12.0 * scale);
    let desc = |slant, weight| FontDesc::new(name, Style::Description { slant, weight });
    let regular = raster
        .load_font(&desc(Slant::Normal, Weight::Normal), size)
        .map_err(|_| format!("No encuentro la fuente «{name}»"))?;
    let mut variant = |slant, weight| raster.load_font(&desc(slant, weight), size).unwrap_or(regular);
    let bold = variant(Slant::Normal, Weight::Bold);
    let italic = variant(Slant::Italic, Weight::Normal);
    let bold_italic = variant(Slant::Italic, Weight::Bold);
    let ui = raster
        .load_font(&desc(Slant::Normal, Weight::Normal), ui_size)
        .map_err(|e| e.to_string())?;

    let metrics = |key, size| -> Result<Metrics, String> {
        let m = raster.metrics(key, size).map_err(|e| e.to_string())?;
        let h = (m.line_height as f32).ceil().max(1.0);
        let baseline = (h + m.descent).round();
        let line = m.underline_thickness.round().max(1.0);
        Ok(Metrics {
            w: (m.average_advance as f32).floor().max(1.0),
            h,
            baseline,
            line,
            underline: (baseline - m.underline_position).round().min(h - line),
            strikeout: (baseline - m.strikeout_position).round(),
        })
    };
    let cell = metrics(regular, size)?;
    let ui_metrics = metrics(ui, ui_size)?;
    let keys = [regular, bold, italic, bold_italic, ui];
    Ok((Fonts { raster, keys, size, ui_size }, cell, ui_metrics))
}
