//! Metal directo: una textura de letras, una lista de instancias y un dibujado.

use std::ptr::NonNull;
use std::sync::Arc;

use bytemuck::{Pod, Zeroable};
use objc2::msg_send;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_core_foundation::CGSize;
use objc2_core_graphics::{CGColorSpace, kCGColorSpaceSRGB};
use objc2_foundation::{NSString, ns_string};
use objc2_metal::{
    MTLBlendFactor, MTLBuffer, MTLClearColor, MTLCommandBuffer, MTLCommandBufferStatus,
    MTLCommandEncoder, MTLCommandQueue, MTLCreateSystemDefaultDevice, MTLDevice, MTLLibrary,
    MTLLoadAction, MTLOrigin, MTLPixelFormat, MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder,
    MTLRenderPassDescriptor, MTLRenderPipelineDescriptor, MTLRenderPipelineState,
    MTLResourceOptions, MTLSize, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::Window;

/// Lado de cada atlas.
pub const ATLAS: u32 = 1024;

pub const SHAPE: u32 = 0;
/// Letra de un solo color, en el atlas de máscaras.
pub const MASK: u32 = 1;
/// Emoji, en el atlas de color.
pub const IMAGE: u32 = 2;
pub const CORNER: u32 = 3;
pub const SHADOW: u32 = 4;

/// Lo que recibe el sombreador por cada rectángulo (ver `shader.metal`).
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Inst {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv: [f32; 2],
    pub color: [u8; 4],
    pub kind: u32,
}

type Buffer = Retained<ProtocolObject<dyn MTLBuffer>>;
type Texture = Retained<ProtocolObject<dyn MTLTexture>>;
type Commands = Retained<ProtocolObject<dyn MTLCommandBuffer>>;

/// Instancias de un fotograma y el trabajo de GPU que las está leyendo.
struct Slot {
    buffer: Buffer,
    work: Option<Commands>,
}

pub struct Gpu {
    window: Arc<Window>,
    layer: Retained<CAMetalLayer>,
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    pipeline: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    slots: [Slot; 2],
    next: usize,
    mask: Texture,
    /// Ocupa 4 MB, así que no se crea hasta que aparece un emoji.
    images: Option<Texture>,
    been_visible: bool,
}

impl Gpu {
    pub fn new(window: Arc<Window>, opaque: bool) -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("Este Mac no es compatible con Metal")?;
        let queue = device.newCommandQueue().ok_or("Metal no respondió")?;

        let handle = window.window_handle().map_err(|e| e.to_string())?;
        let RawWindowHandle::AppKit(view) = handle.as_raw() else {
            return Err("La ventana no es de macOS".into());
        };
        // SAFETY: la vista pertenece a una ventana viva; `into_raw` entrega una
        // referencia propia a un CAMetalLayer, que pasa a manos de `Retained`.
        let layer = unsafe {
            let raw = raw_window_metal::Layer::from_ns_view(view.ns_view).into_raw();
            Retained::from_raw(raw.as_ptr().cast::<CAMetalLayer>())
        }
        .ok_or("La ventana no admite Metal")?;
        layer.setDevice(Some(&device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        layer.setFramebufferOnly(true);
        // Si no hay transparencia, macOS se ahorra mezclar la ventana con el fondo.
        layer.setOpaque(opaque);
        layer.setMaximumDrawableCount(2);
        layer.setAllowsNextDrawableTimeout(false);
        // SAFETY: constante de CoreGraphics, válida durante toda la ejecución.
        let srgb = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }));
        layer.setColorspace(srgb.as_deref());

        let pipeline = pipeline(&device)?;
        let mask = texture(&device, MTLPixelFormat::R8Unorm)?;
        let slots = [Slot::new(&device, 4096)?, Slot::new(&device, 4096)?];
        let size = window.inner_size();
        let gpu = Self {
            window: window.clone(),
            layer,
            device,
            queue,
            pipeline,
            slots,
            next: 0,
            mask,
            images: None,
            been_visible: false,
        };
        gpu.resize(size.width.max(1), size.height.max(1));
        Ok(gpu)
    }

    pub fn resize(&self, w: u32, h: u32) {
        self.layer.setDrawableSize(CGSize::new(w.into(), h.into()));
    }

    /// Copia una letra al atlas de su tipo. Una máscara usa un byte por punto.
    pub fn upload(&mut self, kind: u32, [x, y]: [u32; 2], [w, h]: [u32; 2], pixels: &[u8]) {
        let depth = if kind == IMAGE { 4 } else { 1 };
        assert!(pixels.len() as u32 >= w * h * depth && x + w <= ATLAS && y + h <= ATLAS);
        if kind == IMAGE && self.images.is_none() {
            self.images = texture(&self.device, MTLPixelFormat::RGBA8Unorm).ok();
        }
        let target = if kind == IMAGE { self.images.as_ref() } else { Some(&self.mask) };
        let Some(target) = target else { return };
        let region = MTLRegion {
            origin: MTLOrigin { x: x as usize, y: y as usize, z: 0 },
            size: MTLSize { width: w as usize, height: h as usize, depth: 1 },
        };
        // SAFETY: arriba se comprueba que la zona cabe en la textura y que hay
        // datos para todas sus filas.
        unsafe {
            target.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
                region,
                0,
                NonNull::from(pixels).cast(),
                (w * depth) as usize,
            );
        }
    }

    /// Espera a que la GPU deje de leer los atlas, antes de reutilizarlos.
    pub fn finish(&self) {
        for work in self.slots.iter().filter_map(|s| s.work.as_ref()) {
            work.waitUntilCompleted();
        }
    }

    /// Dibuja la lista sobre un fondo liso. `false` si no hay dónde dibujar.
    pub fn draw(&mut self, list: &[Inst], size: [f32; 2], clear: [f64; 4]) -> bool {
        // Con la ventana tapada, pedir una superficie se bloquea un segundo.
        let visible = self.visible();
        self.been_visible |= visible;
        if self.been_visible && !visible {
            return false;
        }
        let Some(drawable) = self.layer.nextDrawable() else { return false };
        let pass = MTLRenderPassDescriptor::new();
        // SAFETY: el descriptor siempre tiene un primer adjunto de color.
        let target = unsafe { pass.colorAttachments().objectAtIndexedSubscript(0) };
        target.setTexture(Some(&drawable.texture()));
        target.setLoadAction(MTLLoadAction::Clear);
        target.setStoreAction(MTLStoreAction::Store);
        let [red, green, blue, alpha] = clear;
        target.setClearColor(MTLClearColor { red, green, blue, alpha });

        let Some(commands) = self.queue.commandBuffer() else { return false };
        let Some(encoder) = commands.renderCommandEncoderWithDescriptor(&pass) else {
            return false;
        };
        if !list.is_empty() && self.fill(list) {
            let images = self.images.as_ref().unwrap_or(&self.mask);
            encoder.setRenderPipelineState(&self.pipeline);
            // SAFETY: los índices y tipos son los que declara el sombreador, y
            // `fill` acaba de copiar `list.len()` instancias en ese búfer.
            unsafe {
                encoder.setVertexBuffer_offset_atIndex(Some(&self.slots[self.next].buffer), 0, 0);
                encoder.setVertexBytes_length_atIndex(NonNull::from(&size).cast(), 8, 1);
                encoder.setFragmentTexture_atIndex(Some(&self.mask), 0);
                encoder.setFragmentTexture_atIndex(Some(images), 1);
                encoder.drawPrimitives_vertexStart_vertexCount_instanceCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                    list.len(),
                );
            }
        }
        encoder.endEncoding();
        commands.presentDrawable(ProtocolObject::from_ref(&*drawable));
        commands.commit();
        self.slots[self.next].work = Some(commands);
        self.next = (self.next + 1) % self.slots.len();
        true
    }

    /// Copia las instancias al siguiente búfer, cuando la GPU ya no lo usa.
    fn fill(&mut self, list: &[Inst]) -> bool {
        let slot = &mut self.slots[self.next];
        if let Some(work) = slot.work.take()
            && work.status() != MTLCommandBufferStatus::Completed
        {
            work.waitUntilCompleted();
        }
        let bytes: &[u8] = bytemuck::cast_slice(list);
        if bytes.len() > slot.buffer.length() {
            match Slot::new(&self.device, list.len().next_power_of_two()) {
                Ok(bigger) => *slot = bigger,
                Err(_) => return false,
            }
        }
        // SAFETY: el búfer es memoria compartida de al menos `bytes.len()` bytes
        // y la GPU ya terminó con él.
        unsafe {
            let to = slot.buffer.contents().cast::<u8>().as_ptr();
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len());
        }
        true
    }

    fn visible(&self) -> bool {
        const VISIBLE: usize = 1 << 1;
        let Ok(handle) = self.window.window_handle() else { return false };
        let RawWindowHandle::AppKit(h) = handle.as_raw() else { return false };
        // SAFETY: la vista está viva mientras exista `self.window`, y solo se
        // dibuja desde el hilo principal.
        unsafe {
            let view: *mut AnyObject = h.ns_view.as_ptr().cast();
            let window: *mut AnyObject = msg_send![view, window];
            if window.is_null() {
                return false;
            }
            let state: usize = msg_send![window, occlusionState];
            state & VISIBLE != 0
        }
    }
}

impl Slot {
    fn new(device: &ProtocolObject<dyn MTLDevice>, count: usize) -> Result<Self, String> {
        let options = MTLResourceOptions::StorageModeShared
            | MTLResourceOptions::CPUCacheModeWriteCombined;
        let buffer = device
            .newBufferWithLength_options(count * size_of::<Inst>(), options)
            .ok_or("No hay memoria gráfica")?;
        Ok(Self { buffer, work: None })
    }
}

fn texture(device: &ProtocolObject<dyn MTLDevice>, format: MTLPixelFormat) -> Result<Texture, String> {
    let side = ATLAS as usize;
    // SAFETY: medidas válidas para cualquier GPU con Metal.
    let desc = unsafe {
        MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
            format, side, side, false,
        )
    };
    desc.setUsage(MTLTextureUsage::ShaderRead);
    let shared = device.hasUnifiedMemory();
    desc.setStorageMode(if shared { MTLStorageMode::Shared } else { MTLStorageMode::Managed });
    device.newTextureWithDescriptor(&desc).ok_or("No hay memoria gráfica".into())
}

fn pipeline(
    device: &ProtocolObject<dyn MTLDevice>,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
    let source = NSString::from_str(include_str!("shader.metal"));
    let library = device
        .newLibraryWithSource_options_error(&source, None)
        .map_err(|e| e.localizedDescription().to_string())?;
    let desc = MTLRenderPipelineDescriptor::new();
    desc.setVertexFunction(library.newFunctionWithName(ns_string!("vs")).as_deref());
    desc.setFragmentFunction(library.newFunctionWithName(ns_string!("fs")).as_deref());
    // SAFETY: el descriptor siempre tiene un primer adjunto de color.
    let target = unsafe { desc.colorAttachments().objectAtIndexedSubscript(0) };
    target.setPixelFormat(MTLPixelFormat::BGRA8Unorm);
    target.setBlendingEnabled(true);
    target.setSourceRGBBlendFactor(MTLBlendFactor::One);
    target.setSourceAlphaBlendFactor(MTLBlendFactor::One);
    target.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    target.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
    device
        .newRenderPipelineStateWithDescriptor_error(&desc)
        .map_err(|e| e.localizedDescription().to_string())
}
