// SPDX-License-Identifier: Apache-2.0
//! The Rust core owns composition. Metal only keeps the current BGRA desktop.
use crate::macos_input::{upload, Placement};
use objc2::{rc::Retained, runtime::ProtocolObject};
use objc2_foundation::NSString;
use objc2_metal::*;
use objc2_metal_kit::MTKView;
use rdcore::Session;
use std::ptr::NonNull;

type Metal<T> = Retained<ProtocolObject<T>>;

pub struct Renderer {
    pub device: Metal<dyn MTLDevice>,
    queue: Metal<dyn MTLCommandQueue>,
    pipeline: Metal<dyn MTLRenderPipelineState>,
    texture: Option<Metal<dyn MTLTexture>>,
    bytes: Vec<u8>,
}

impl Renderer {
    pub fn new() -> Result<Self, String> {
        let device = MTLCreateSystemDefaultDevice().ok_or("Metal is unavailable on this Mac.")?;
        let queue = device
            .newCommandQueueWithMaxCommandBufferCount(3)
            .ok_or("Cannot create Metal queue")?;
        let source = NSString::from_str(include_str!("desktop.metal"));
        let library = device
            .newLibraryWithSource_options_error(&source, None)
            .map_err(|e| e.to_string())?;
        let function = |name| {
            library
                .newFunctionWithName(&NSString::from_str(name))
                .ok_or("Missing Metal shader")
        };
        let descriptor = MTLRenderPipelineDescriptor::new();
        descriptor.setVertexFunction(Some(&*function("desktop_vertex")?));
        descriptor.setFragmentFunction(Some(&*function("desktop_pixel")?));
        // The sole color attachment matches MTKView's drawable.
        unsafe { descriptor.colorAttachments().objectAtIndexedSubscript(0) }
            .setPixelFormat(MTLPixelFormat::BGRA8Unorm);
        let pipeline = device
            .newRenderPipelineStateWithDescriptor_error(&descriptor)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            device,
            queue,
            pipeline,
            texture: None,
            bytes: Vec::new(),
        })
    }

    pub fn draw(
        &mut self,
        view: &MTKView,
        session: &Session,
        fit: bool,
    ) -> Result<Option<Placement>, String> {
        // Never consume pending damage without a drawable.
        let Some(pass) = view.currentRenderPassDescriptor() else {
            return Ok(None);
        };
        let Some(drawable) = view.currentDrawable() else {
            return Ok(None);
        };
        let command = self
            .queue
            .commandBuffer()
            .ok_or("Cannot create Metal command buffer")?;
        let old = self
            .texture
            .as_ref()
            .map_or((0, 0), |t| (t.width() as u32, t.height() as u32));
        let frame = session.frame(|frame| {
            (
                (frame.width, frame.height),
                upload(frame, old, &mut self.bytes),
            )
        });
        let mut placement = None;
        if let Some((size, change)) = frame {
            if size != old {
                // Desktop dimensions are bounded by the validated protocol.
                let desc = unsafe {
                    MTLTextureDescriptor::texture2DDescriptorWithPixelFormat_width_height_mipmapped(
                        MTLPixelFormat::BGRA8Unorm,
                        size.0 as usize,
                        size.1 as usize,
                        false,
                    )
                };
                desc.setStorageMode(MTLStorageMode::Private);
                desc.setUsage(MTLTextureUsage::ShaderRead);
                self.texture = Some(
                    self.device
                        .newTextureWithDescriptor(&desc)
                        .ok_or("Cannot allocate desktop texture")?,
                );
            }
            if let (Some(texture), Some((r, pitch))) = (&self.texture, change) {
                // Metal copies these rows into a fresh buffer retained by this
                // command. The CPU scratch space is immediately reusable.
                let buffer = unsafe {
                    self.device.newBufferWithBytes_length_options(
                        NonNull::from(self.bytes.as_mut_slice()).cast(),
                        self.bytes.len(),
                        MTLResourceOptions::StorageModeShared,
                    )
                }
                .ok_or("Cannot allocate Metal upload buffer")?;
                let blit = command
                    .blitCommandEncoder()
                    .ok_or("Cannot encode Metal upload")?;
                // upload() packed the validated dirty rectangle into aligned rows.
                unsafe {
                    blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                        &buffer, 0, pitch, self.bytes.len(),
                        MTLSize { width: r.width as usize, height: r.height as usize, depth: 1 },
                        texture, 0, 0, MTLOrigin { x: r.x as usize, y: r.y as usize, z: 0 },
                    );
                }
                blit.endEncoding();
            }
            let drawable = view.drawableSize();
            placement = Placement::new(size, (drawable.width, drawable.height), fit);
        }
        let render = command
            .renderCommandEncoderWithDescriptor(&pass)
            .ok_or("Cannot render desktop")?;
        if let (Some(texture), Some(p)) = (&self.texture, placement) {
            render.setRenderPipelineState(&self.pipeline);
            render.setViewport(MTLViewport {
                originX: p.left,
                originY: p.top,
                width: p.width,
                height: p.height,
                znear: 0.0,
                zfar: 1.0,
            });
            // The shader generates a four-vertex strip and reads texture zero.
            unsafe {
                render.setFragmentTexture_atIndex(Some(texture), 0);
                render.drawPrimitives_vertexStart_vertexCount(
                    MTLPrimitiveType::TriangleStrip,
                    0,
                    4,
                );
            }
        }
        render.endEncoding();
        command.presentDrawable(ProtocolObject::from_ref(&*drawable));
        command.commit();
        Ok(placement)
    }
}
