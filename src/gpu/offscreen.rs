//! Somewhere to draw that no window shows: one image of the device's own,
//! drawn into as a window's buffer is and then copied to memory the CPU reads.
//! One frame at a time, each waited for, since a picture is wanted back and
//! not a pace kept.

use ash::vk;

use super::canvas::Canvas;
use super::device::HostBuffer;
use super::target::Frame;
use super::{Gpu, Renderer};

/// What a window's buffers are, but with red first, as pictures are kept.
/// The shaders write linear color, which it encodes.
pub(super) const FORMAT: vk::Format = vk::Format::R8G8B8A8_SRGB;

pub struct Offscreen {
    frame: Frame,
    picture: Option<Picture>,
    /// What a picture that is not wholly opaque is drawn into first.
    canvas: Option<Canvas>,
}

/// The image drawn into, and the buffer it is copied to.
struct Picture {
    extent: (u32, u32),
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    read: HostBuffer,
}

impl Offscreen {
    pub fn new(gpu: &Gpu, renderer: &Renderer) -> crate::Result<Self> {
        Ok(Self {
            frame: Frame::new(gpu, renderer)?,
            picture: None,
            canvas: None,
        })
    }

    /// The image to draw into, `extent` big: the one there was if it was
    /// that big, else another.
    pub(super) fn image(
        &mut self,
        gpu: &Gpu,
        extent: (u32, u32),
    ) -> crate::Result<(vk::Image, vk::ImageView)> {
        if self.picture.as_ref().is_none_or(|p| p.extent != extent) {
            if let Some(old) = self.picture.take() {
                old.destroy(gpu);
            }
            self.picture = Some(Picture::new(gpu, extent)?);
        }
        let p = self.picture.as_ref().expect("made above");
        Ok((p.image, p.view))
    }

    /// The frame, and unless what it draws is `opaque` the canvas it is
    /// drawn into first, `extent` big.
    pub(super) fn parts(
        &mut self,
        gpu: &Gpu,
        renderer: &Renderer,
        extent: (u32, u32),
        opaque: bool,
    ) -> crate::Result<(&mut Frame, Option<&Canvas>)> {
        if !opaque {
            Canvas::sized(&mut self.canvas, gpu, renderer, extent, FORMAT)?;
        }
        Ok((&mut self.frame, self.canvas.as_ref().filter(|_| !opaque)))
    }

    /// Ends the frame's commands, which drew into the image, with its
    /// copying out, waits for them and gives the pixels.
    pub(super) fn read(&mut self, gpu: &Gpu) -> crate::Result<Vec<u8>> {
        let d = &gpu.device;
        let p = self
            .picture
            .as_ref()
            .ok_or_else(|| crate::Error::missing("nothing was drawn"))?;
        let (cmd, fence) = (self.frame.cmd, self.frame.fence);
        unsafe {
            super::barrier(
                d,
                cmd,
                p.image,
                (
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                    vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                ),
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                ),
                (
                    vk::PipelineStageFlags2::ALL_TRANSFER,
                    vk::AccessFlags2::TRANSFER_READ,
                ),
            );
            d.cmd_copy_image_to_buffer(
                cmd,
                p.image,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                p.read.buffer,
                &[vk::BufferImageCopy::default()
                    .image_subresource(super::color_layers())
                    .image_extent(vk::Extent3D {
                        width: p.extent.0,
                        height: p.extent.1,
                        depth: 1,
                    })],
            );
            d.end_command_buffer(cmd)?;
            d.reset_fences(&[fence])?;
            let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
            d.queue_submit2(
                gpu.queue,
                &[vk::SubmitInfo2::default().command_buffer_infos(&cmds)],
                fence,
            )?;
            d.wait_for_fences(&[fence], true, u64::MAX)?;
            Ok(std::slice::from_raw_parts(p.read.ptr, p.read.size as usize).to_vec())
        }
    }

    pub fn destroy(mut self, gpu: &Gpu, renderer: &Renderer) {
        unsafe {
            let _ = gpu.device.device_wait_idle();
        }
        if let Some(p) = self.picture.take() {
            p.destroy(gpu);
        }
        if let Some(c) = self.canvas.take() {
            c.destroy(gpu);
        }
        self.frame.destroy(gpu, renderer);
    }
}

impl Picture {
    fn new(gpu: &Gpu, extent: (u32, u32)) -> crate::Result<Self> {
        let d = &gpu.device;
        unsafe {
            let image = d.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(FORMAT)
                    .extent(vk::Extent3D {
                        width: extent.0,
                        height: extent.1,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(
                        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
                    ),
                None,
            )?;
            let req = d.get_image_memory_requirements(image);
            let memory = d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(gpu.memory_type(
                        req.memory_type_bits,
                        vk::MemoryPropertyFlags::DEVICE_LOCAL,
                    )?),
                None,
            )?;
            d.bind_image_memory(image, memory, 0)?;
            let view = d.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FORMAT)
                    .subresource_range(super::color_range()),
                None,
            )?;
            Ok(Self {
                extent,
                image,
                memory,
                view,
                read: gpu.host_buffer(
                    extent.0 as u64 * extent.1 as u64 * 4,
                    vk::BufferUsageFlags::TRANSFER_DST,
                )?,
            })
        }
    }

    fn destroy(self, gpu: &Gpu) {
        unsafe {
            gpu.device.destroy_image_view(self.view, None);
            gpu.device.destroy_image(self.image, None);
            gpu.device.free_memory(self.memory, None);
        }
        self.read.destroy(gpu);
    }
}
