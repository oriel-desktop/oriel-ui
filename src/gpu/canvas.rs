//! What a frame that is not wholly opaque is drawn into before it is
//! handed on: an image of the window's own (or a picture's), the size and
//! format of what it is handed on to, and the descriptor set the pass that
//! hands it on (`shaders/resolve.frag`) reads it through.

use ash::vk;

use super::{Gpu, Renderer};

pub(super) struct Canvas {
    pub extent: (u32, u32),
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    pool: vk::DescriptorPool,
    pub set: vk::DescriptorSet,
}

impl Canvas {
    pub fn new(
        gpu: &Gpu,
        renderer: &Renderer,
        extent: (u32, u32),
        format: vk::Format,
    ) -> crate::Result<Self> {
        let d = &gpu.device;
        unsafe {
            let image = d.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(format)
                    .extent(vk::Extent3D {
                        width: extent.0,
                        height: extent.1,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::OPTIMAL)
                    .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED),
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
                    .format(format)
                    .subresource_range(super::color_range()),
                None,
            )?;
            let sizes = [vk::DescriptorPoolSize {
                ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
                descriptor_count: 1,
            }];
            let pool = d.create_descriptor_pool(
                &vk::DescriptorPoolCreateInfo::default()
                    .max_sets(1)
                    .pool_sizes(&sizes),
                None,
            )?;
            let set = d.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(std::slice::from_ref(&renderer.resolve_set_layout)),
            )?[0];
            let info = [vk::DescriptorImageInfo::default()
                .sampler(renderer.sampler)
                .image_view(view)
                .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
            d.update_descriptor_sets(
                &[vk::WriteDescriptorSet::default()
                    .dst_set(set)
                    .dst_binding(0)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .image_info(&info)],
                &[],
            );
            Ok(Self {
                extent,
                image,
                memory,
                view,
                pool,
                set,
            })
        }
    }

    /// Nothing may use it any more.
    pub fn destroy(self, gpu: &Gpu) {
        let d = &gpu.device;
        unsafe {
            d.destroy_descriptor_pool(self.pool, None);
            d.destroy_image_view(self.view, None);
            d.destroy_image(self.image, None);
            d.free_memory(self.memory, None);
        }
    }

    /// `canvas` made again unless it is already `extent` big; the device
    /// is waited for first, since frames in flight may read the old one.
    pub fn sized(
        canvas: &mut Option<Canvas>,
        gpu: &Gpu,
        renderer: &Renderer,
        extent: (u32, u32),
        format: vk::Format,
    ) -> crate::Result<()> {
        if canvas.as_ref().is_some_and(|c| c.extent == extent) {
            return Ok(());
        }
        if let Some(old) = canvas.take() {
            unsafe { gpu.device.device_wait_idle()? };
            old.destroy(gpu);
        }
        *canvas = Some(Canvas::new(gpu, renderer, extent, format)?);
        Ok(())
    }
}
