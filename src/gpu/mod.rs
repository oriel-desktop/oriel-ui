//! Drawing: one pipeline, one instanced draw a frame. Every shape is an
//! `Instance` the fragment shader tells apart by kind; nothing is drawn
//! apart and blended in afterwards, so a frame is one render pass in
//! painter's order. A frame that is not wholly opaque is drawn into a
//! canvas of its own and then handed on by a second pass, which makes its
//! translucent pixels what the compositor reads them as
//! (`shaders/resolve.frag`).

mod canvas;
mod device;
mod lent;
mod offscreen;
mod syncobj;
mod target;

use std::cell::RefCell;
use std::io::Cursor;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::rc::Rc;

use ash::vk;

pub use device::Gpu;
pub use lent::{ARGB8888, DmabufFormat, Held, Lent, XRGB8888, formats, idle_untold, tell_idle};
pub use offscreen::Offscreen;
pub use target::{FOURCC, Handoff, Target};

use canvas::Canvas;
use target::Frame;

use crate::image::{MAX_IMAGES, TextureUpload};
use crate::text::{ATLAS_SIZE, COLOR_PAGES, GlyphUpload, MASK_PAGES};

/// One shape, as the shaders read it (`shaders/common.glsl`). Everything is
/// in physical pixels.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Instance {
    pub rect: [f32; 4],
    pub radii: [f32; 4],
    pub fill: [f32; 4],
    pub border_color: [f32; 4],
    pub border: [f32; 4],
    pub uv: [f32; 4],
    pub params: [f32; 4],
    pub clip: [f32; 4],
    pub round_clip: [f32; 4],
    pub round_clip_radii: [f32; 4],
}

/// What one frame draws: its instances, and the parts of the shapes among
/// them (`src/shape.rs`), three to a part, which a shaped instance names
/// by where they begin and how many they are, with the gradients they fill
/// with (`Painter::gradient`) among them.
#[derive(Clone, Copy)]
pub struct Scene<'a> {
    pub instances: &'a [Instance],
    pub parts: &'a [[f32; 4]],
}

impl Scene<'_> {
    /// Whether every pixel it draws is opaque, so that it needs no second
    /// pass: the first thing drawn is a plain opaque rect over the whole
    /// target (`extent`, physical pixels), its corners square and nothing
    /// cutting it, as a window's background is.
    fn opaque(&self, extent: (u32, u32)) -> bool {
        let Some(i) = self.instances.first() else {
            return false;
        };
        let (w, h) = (extent.0 as f32, extent.1 as f32);
        let covers =
            |r: [f32; 4]| r[0] <= 0.0 && r[1] <= 0.0 && r[0] + r[2] >= w && r[1] + r[3] >= h;
        let [kind, gradients, shape, _] = i.params;
        kind == KIND_RECT
            && gradients == 0.0
            && shape == 0.0
            && i.fill[3] >= 1.0
            && (i.border == [0.0; 4] || i.border_color[3] >= 1.0)
            && i.radii == [0.0; 4]
            && covers(i.rect)
            && covers(i.clip)
            && i.round_clip == [0.0; 4]
    }
}

pub const KIND_RECT: f32 = 0.0;
pub const KIND_GLYPH: f32 = 1.0;
pub const KIND_COLOR_GLYPH: f32 = 2.0;
pub const KIND_SHADOW: f32 = 3.0;
pub const KIND_IMAGE: f32 = 4.0;
pub const KIND_INSET_SHADOW: f32 = 5.0;

/// One page of a glyph atlas.
struct Atlas {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    /// It has not been cleared yet (its contents are undefined).
    fresh: bool,
}

/// An image's texture, with its mipmaps.
struct Texture {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    size: (u32, u32),
    levels: u32,
}

/// Textures nothing drawn from now on uses, kept until what the queue was
/// given before they were let go of is done.
struct Retired {
    /// Signalled then.
    fence: vk::Fence,
    textures: Vec<Bound>,
    /// For a lot with a lent image in it, whose maker waits to write it
    /// again: a semaphore signalled with the fence, and the sync file it
    /// gave, which the loop waits on so as to be woken then. No file is
    /// all of it done already.
    woken: Option<(vk::Semaphore, Option<OwnedFd>)>,
}

/// What a slot shows: a texture of its own, or an image it is lent.
enum Bound {
    Own(Texture),
    Lent(Held),
}

impl Bound {
    fn view(&self) -> vk::ImageView {
        match self {
            Bound::Own(t) => t.view,
            Bound::Lent(h) => h.lent().view,
        }
    }

    /// Done with: a texture of its own is destroyed, a lent image let go of.
    fn destroy(self, gpu: &Gpu) {
        if let Bound::Own(t) = self {
            destroy_texture(gpu, t);
        }
    }
}

/// What every window draws with: the pipeline, the glyph atlases and the
/// images' textures.
pub struct Renderer {
    set_layout: vk::DescriptorSetLayout,
    pipeline_layout: vk::PipelineLayout,
    /// Made for the format of the first target, and again if another comes.
    pipeline: Option<(vk::Format, vk::Pipeline)>,
    /// The pass that hands on a frame drawn into a canvas, the same.
    resolve_set_layout: vk::DescriptorSetLayout,
    resolve_layout: vk::PipelineLayout,
    resolve: Option<(vk::Format, vk::Pipeline)>,
    /// Where each frame's descriptor set comes from: another pool is made
    /// when those there are run out, so there is no limit on windows.
    pools: RefCell<Vec<vk::DescriptorPool>>,
    sampler: vk::Sampler,
    /// The pages of the two glyph atlases, each made when a glyph is
    /// first put in it.
    masks: Vec<Atlas>,
    colors: Vec<Atlas>,
    /// Images' textures, by the slots `Images` gives them.
    textures: Vec<Option<Bound>>,
    /// Textures let go of while frames that may draw from them were still
    /// in flight, each lot with a fence signalled once those are done.
    retired: Vec<Retired>,
    /// Filters between mipmaps, for images drawn smaller than they are.
    image_sampler: vk::Sampler,
}

/// Push constants: the target's size and the atlases'.
#[repr(C)]
#[derive(Clone, Copy)]
struct Push {
    viewport: [f32; 2],
    atlas: [f32; 2],
}

/// How many descriptor sets one pool holds: two a surface (one a frame in flight).
const MAX_SETS: u32 = 32;

impl Renderer {
    pub fn new(gpu: &Gpu) -> crate::Result<Self> {
        let d = &gpu.device;
        unsafe {
            let stages = vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT;
            let bindings = [
                vk::DescriptorSetLayoutBinding::default()
                    .binding(0)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(stages),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(1)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(MASK_PAGES)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(2)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(COLOR_PAGES)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(3)
                    .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                    .descriptor_count(MAX_IMAGES)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
                vk::DescriptorSetLayoutBinding::default()
                    .binding(4)
                    .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                    .descriptor_count(1)
                    .stage_flags(vk::ShaderStageFlags::FRAGMENT),
            ];
            // Pages not made yet and slots no image is in are left empty.
            let flags = [
                vk::DescriptorBindingFlags::empty(),
                vk::DescriptorBindingFlags::PARTIALLY_BOUND,
                vk::DescriptorBindingFlags::PARTIALLY_BOUND,
                vk::DescriptorBindingFlags::PARTIALLY_BOUND,
                vk::DescriptorBindingFlags::empty(),
            ];
            let mut binding_flags =
                vk::DescriptorSetLayoutBindingFlagsCreateInfo::default().binding_flags(&flags);
            let set_layout = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default()
                    .bindings(&bindings)
                    .push_next(&mut binding_flags),
                None,
            )?;
            let ranges = [vk::PushConstantRange::default()
                .stage_flags(stages)
                .size(std::mem::size_of::<Push>() as u32)];
            let pipeline_layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(std::slice::from_ref(&set_layout))
                    .push_constant_ranges(&ranges),
                None,
            )?;
            let resolve_binding = [vk::DescriptorSetLayoutBinding::default()
                .binding(0)
                .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                .descriptor_count(1)
                .stage_flags(vk::ShaderStageFlags::FRAGMENT)];
            let resolve_set_layout = d.create_descriptor_set_layout(
                &vk::DescriptorSetLayoutCreateInfo::default().bindings(&resolve_binding),
                None,
            )?;
            let resolve_layout = d.create_pipeline_layout(
                &vk::PipelineLayoutCreateInfo::default()
                    .set_layouts(std::slice::from_ref(&resolve_set_layout)),
                None,
            )?;
            let pool = descriptor_pool(gpu)?;
            let sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            let image_sampler = d.create_sampler(
                &vk::SamplerCreateInfo::default()
                    .mag_filter(vk::Filter::LINEAR)
                    .min_filter(vk::Filter::LINEAR)
                    .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
                    .max_lod(vk::LOD_CLAMP_NONE)
                    .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
                    .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE),
                None,
            )?;
            Ok(Self {
                textures: (0..MAX_IMAGES).map(|_| None).collect(),
                image_sampler,
                masks: Vec::new(),
                colors: Vec::new(),
                retired: Vec::new(),
                set_layout,
                pipeline_layout,
                pipeline: None,
                resolve_set_layout,
                resolve_layout,
                resolve: None,
                pools: RefCell::new(vec![pool]),
                sampler,
            })
        }
    }

    fn pipeline(&mut self, gpu: &Gpu, format: vk::Format) -> crate::Result<vk::Pipeline> {
        if let Some((f, p)) = self.pipeline
            && f == format
        {
            return Ok(p);
        }
        if let Some((_, old)) = self.pipeline.take() {
            unsafe {
                gpu.device.device_wait_idle()?;
                gpu.device.destroy_pipeline(old, None);
            }
        }
        let p = make_pipeline(gpu, self.pipeline_layout, format, Pass::Draw)?;
        self.pipeline = Some((format, p));
        Ok(p)
    }

    fn resolve(&mut self, gpu: &Gpu, format: vk::Format) -> crate::Result<vk::Pipeline> {
        if let Some((f, p)) = self.resolve
            && f == format
        {
            return Ok(p);
        }
        if let Some((_, old)) = self.resolve.take() {
            unsafe {
                gpu.device.device_wait_idle()?;
                gpu.device.destroy_pipeline(old, None);
            }
        }
        let p = make_pipeline(gpu, self.resolve_layout, format, Pass::Resolve)?;
        self.resolve = Some((format, p));
        Ok(p)
    }

    /// A descriptor set for a frame, and the pool it is from (which freeing
    /// it needs).
    pub(crate) fn allocate_set(
        &self,
        gpu: &Gpu,
    ) -> crate::Result<(vk::DescriptorPool, vk::DescriptorSet)> {
        let mut pools = self.pools.borrow_mut();
        for &pool in pools.iter().rev() {
            let sets = unsafe {
                gpu.device.allocate_descriptor_sets(
                    &vk::DescriptorSetAllocateInfo::default()
                        .descriptor_pool(pool)
                        .set_layouts(std::slice::from_ref(&self.set_layout)),
                )
            };
            match sets {
                Ok(sets) => return Ok((pool, sets[0])),
                Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {}
                Err(e) => return Err(e).map_err(crate::Error::vk("vkAllocateDescriptorSets")),
            }
        }
        let pool = descriptor_pool(gpu)?;
        pools.push(pool);
        let sets = unsafe {
            gpu.device.allocate_descriptor_sets(
                &vk::DescriptorSetAllocateInfo::default()
                    .descriptor_pool(pool)
                    .set_layouts(std::slice::from_ref(&self.set_layout)),
            )
        }
        .map_err(crate::Error::vk("vkAllocateDescriptorSets"))?;
        Ok((pool, sets[0]))
    }

    pub(crate) fn free_set(&self, gpu: &Gpu, (pool, set): (vk::DescriptorPool, vk::DescriptorSet)) {
        unsafe {
            let _ = gpu.device.free_descriptor_sets(pool, &[set]);
        }
    }

    /// Draws `scene` into a free buffer of `target`, sized `extent`
    /// (physical pixels), or into the top left of a bigger one if the
    /// compositor can be told to show only that (`crop`), after copying
    /// `uploads` into the atlases and `images` into their textures; and
    /// gives what the compositor is to be told of it, or `None` if no
    /// buffer was free (`Target::ready` says when one is). Uploads are
    /// taken only once they are recorded.
    #[allow(clippy::too_many_arguments)]
    pub fn draw<'t>(
        &mut self,
        gpu: &Gpu,
        target: &'t mut Target,
        extent: (u32, u32),
        crop: bool,
        scene: Scene,
        uploads: &mut Vec<GlyphUpload>,
        images: &mut Vec<TextureUpload>,
    ) -> crate::Result<Option<Handoff<'t>>> {
        let Some(buffer) = target.acquire(gpu, extent, crop)? else {
            return Ok(None);
        };
        let into = (target.image(buffer), target::FORMAT);
        let room = target.extent();
        let (frame, canvas) = target.parts(gpu, self, scene.opaque(extent))?;
        let extents = (extent, room);
        self.record(gpu, frame, into, canvas, extents, scene, uploads, images)?;
        target.submit(gpu, buffer).map(Some)
    }

    /// Draws `scene` into a picture `extent` big, which is waited for and
    /// given back: four bytes a pixel, red first, as the window would
    /// have been given them.
    pub fn draw_offscreen(
        &mut self,
        gpu: &Gpu,
        target: &mut Offscreen,
        extent: (u32, u32),
        scene: Scene,
        uploads: &mut Vec<GlyphUpload>,
        images: &mut Vec<TextureUpload>,
    ) -> crate::Result<Vec<u8>> {
        let into = (target.image(gpu, extent)?, offscreen::FORMAT);
        let (frame, canvas) = target.parts(gpu, self, extent, scene.opaque(extent))?;
        let extents = (extent, extent);
        self.record(gpu, frame, into, canvas, extents, scene, uploads, images)?;
        target.read(gpu)
    }

    /// Records into `frame`'s commands, which nothing uses any more, what
    /// copies `uploads` and `images` in and draws `scene` into the top left
    /// of the image given (through `canvas`, if given), `extent` of its
    /// `room`, the rest of which is cleared, left as the attachment it was
    /// drawn as; the commands are not ended, so that whoever has them
    /// submitted can say what becomes of it.
    #[allow(clippy::too_many_arguments)]
    fn record(
        &mut self,
        gpu: &Gpu,
        frame: &mut Frame,
        ((swap_image, swap_view), format): ((vk::Image, vk::ImageView), vk::Format),
        canvas: Option<&Canvas>,
        (extent, room): ((u32, u32), (u32, u32)),
        scene: Scene,
        uploads: &mut Vec<GlyphUpload>,
        images: &mut Vec<TextureUpload>,
    ) -> crate::Result<()> {
        let Scene { instances, parts } = scene;
        let pipeline = self.pipeline(gpu, format)?;
        let resolve = match canvas {
            Some(_) => Some(self.resolve(gpu, format)?),
            None => None,
        };
        let d = &gpu.device;
        self.reap(gpu);
        // A slot given again before it was let go of: what was in it may
        // still be drawn from by what is in flight.
        let mut replaced = Vec::new();
        // Lent images taken from whoever wrote them, and given back.
        let mut taken = Vec::new();
        for u in images.iter() {
            let slot = u.slot() as usize;
            let bound = match u {
                TextureUpload::Pixels { width, height, .. } => {
                    if matches!(&self.textures[slot], Some(Bound::Own(t)) if t.size == (*width, *height))
                    {
                        // Written anew at the same size: overwrite in place
                        // once any in-flight frame is done sampling it.
                        continue;
                    }
                    Bound::Own(texture(gpu, *width, *height)?)
                }
                // One of a device since lost is not shown.
                TextureUpload::Lent { held, .. } if !held.lent().on(gpu) => continue,
                TextureUpload::Lent { held, .. } => {
                    let lent = held.lent();
                    if !lent.acquired.replace(true) {
                        taken.push(lent.image);
                    }
                    if matches!(&self.textures[slot], Some(Bound::Lent(h)) if Rc::ptr_eq(h.lent(), lent))
                    {
                        // Shown again: written anew, but already here.
                        continue;
                    }
                    lent.bound.set(lent.bound.get() + 1);
                    Bound::Lent(held.clone())
                }
            };
            replaced.extend(self.textures[slot].replace(bound));
        }
        let given_back = unbind(&replaced);
        self.retire(gpu, replaced);
        let staging: u64 = uploads
            .iter()
            .map(|u| u.data.len() as u64)
            .chain(images.iter().map(|u| u.pixels().len() as u64))
            .map(|n| n.next_multiple_of(4))
            .sum();
        frame.reserve(gpu, instances, parts, staging)?;
        frame.instances.write(0, instances);
        frame.parts.write(0, parts);
        let mut offset = 0u64;
        // What goes into each page, of the masks and of the colors.
        let mut regions: [Vec<Vec<vk::BufferImageCopy>>; 2] = Default::default();
        for u in uploads.iter() {
            let (pages, format) = if u.color {
                (&mut self.colors, vk::Format::R8G8B8A8_UNORM)
            } else {
                (&mut self.masks, vk::Format::R8_UNORM)
            };
            while pages.len() <= u.page as usize {
                pages.push(atlas(gpu, format)?);
            }
            let regions = &mut regions[u.color as usize];
            if regions.len() <= u.page as usize {
                regions.resize(u.page as usize + 1, Vec::new());
            }
            frame.staging.write(offset, &u.data);
            let region = vk::BufferImageCopy::default()
                .buffer_offset(offset)
                .image_subresource(color_layers())
                .image_offset(vk::Offset3D {
                    x: u.x as i32,
                    y: u.y as i32,
                    z: 0,
                })
                .image_extent(vk::Extent3D {
                    width: u.width,
                    height: u.height,
                    depth: 1,
                });
            regions[u.page as usize].push(region);
            offset = (offset + u.data.len() as u64).next_multiple_of(4);
        }
        let mut texture_copies = Vec::new();
        for u in images.iter() {
            if let TextureUpload::Pixels { slot, pixels, .. } = u {
                frame.staging.write(offset, pixels);
                texture_copies.push((*slot as usize, offset));
                offset = (offset + pixels.len() as u64).next_multiple_of(4);
            }
        }

        unsafe {
            let buffer_info = [vk::DescriptorBufferInfo::default()
                .buffer(frame.instances.buffer)
                .range(vk::WHOLE_SIZE)];
            let parts_info = [vk::DescriptorBufferInfo::default()
                .buffer(frame.parts.buffer)
                .range(vk::WHOLE_SIZE)];
            // Every page and texture there is: the binding, the place in
            // its array, and what is sampled there.
            let sampled = |sampler: vk::Sampler, view: vk::ImageView| {
                [vk::DescriptorImageInfo::default()
                    .sampler(sampler)
                    .image_view(view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)]
            };
            let pages = |binding: u32, pages: &[Atlas]| {
                let infos: Vec<_> = pages
                    .iter()
                    .enumerate()
                    .map(|(i, a)| (binding, i as u32, sampled(self.sampler, a.view)))
                    .collect();
                infos
            };
            let texture_infos: Vec<(u32, u32, [vk::DescriptorImageInfo; 1])> =
                pages(1, &self.masks)
                    .into_iter()
                    .chain(pages(2, &self.colors))
                    .chain(self.textures.iter().enumerate().filter_map(|(slot, t)| {
                        Some((
                            3,
                            slot as u32,
                            sampled(self.image_sampler, t.as_ref()?.view()),
                        ))
                    }))
                    .collect();
            let texture_writes: Vec<vk::WriteDescriptorSet> = texture_infos
                .iter()
                .map(|(binding, at, info)| {
                    vk::WriteDescriptorSet::default()
                        .dst_set(frame.set)
                        .dst_binding(*binding)
                        .dst_array_element(*at)
                        .descriptor_type(vk::DescriptorType::COMBINED_IMAGE_SAMPLER)
                        .image_info(info)
                })
                .collect();
            d.update_descriptor_sets(&texture_writes, &[]);
            d.update_descriptor_sets(
                &[
                    vk::WriteDescriptorSet::default()
                        .dst_set(frame.set)
                        .dst_binding(0)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&buffer_info),
                    vk::WriteDescriptorSet::default()
                        .dst_set(frame.set)
                        .dst_binding(4)
                        .descriptor_type(vk::DescriptorType::STORAGE_BUFFER)
                        .buffer_info(&parts_info),
                ],
                &[],
            );

            let cmd = frame.cmd;
            d.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            d.begin_command_buffer(
                cmd,
                &vk::CommandBufferBeginInfo::default()
                    .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
            )?;

            // Glyphs into the pages of the atlases.
            let [regions_masks, regions_colors] = &regions;
            let pages = (self.masks.iter_mut().zip(0..))
                .map(|(a, i)| (a, regions_masks.get(i)))
                .chain((self.colors.iter_mut().zip(0..)).map(|(a, i)| (a, regions_colors.get(i))));
            for (atlas, regions) in pages {
                let regions = regions.map_or(&[][..], |r| &r[..]);
                let fresh = std::mem::take(&mut atlas.fresh);
                if !fresh && regions.is_empty() {
                    continue;
                }
                let from = if fresh {
                    vk::ImageLayout::UNDEFINED
                } else {
                    vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL
                };
                barrier(
                    d,
                    cmd,
                    atlas.image,
                    (from, vk::ImageLayout::TRANSFER_DST_OPTIMAL),
                    (
                        vk::PipelineStageFlags2::FRAGMENT_SHADER,
                        vk::AccessFlags2::NONE,
                    ),
                    (
                        vk::PipelineStageFlags2::ALL_TRANSFER,
                        vk::AccessFlags2::TRANSFER_WRITE,
                    ),
                );
                if fresh {
                    d.cmd_clear_color_image(
                        cmd,
                        atlas.image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        &vk::ClearColorValue::default(),
                        &[color_range()],
                    );
                    barrier(
                        d,
                        cmd,
                        atlas.image,
                        (
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        ),
                        (
                            vk::PipelineStageFlags2::ALL_TRANSFER,
                            vk::AccessFlags2::TRANSFER_WRITE,
                        ),
                        (
                            vk::PipelineStageFlags2::ALL_TRANSFER,
                            vk::AccessFlags2::TRANSFER_WRITE,
                        ),
                    );
                }
                if !regions.is_empty() {
                    d.cmd_copy_buffer_to_image(
                        cmd,
                        frame.staging.buffer,
                        atlas.image,
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        regions,
                    );
                }
                barrier(
                    d,
                    cmd,
                    atlas.image,
                    (
                        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    ),
                    (
                        vk::PipelineStageFlags2::ALL_TRANSFER,
                        vk::AccessFlags2::TRANSFER_WRITE,
                    ),
                    (
                        vk::PipelineStageFlags2::FRAGMENT_SHADER,
                        vk::AccessFlags2::SHADER_SAMPLED_READ,
                    ),
                );
            }

            // Images into their textures.
            for &(slot, offset) in &texture_copies {
                if let Some(Bound::Own(t)) = &self.textures[slot] {
                    upload_texture(d, cmd, frame.staging.buffer, offset, t);
                }
            }
            // Lent images no slot shows any more go back to whoever writes
            // them, and those shown anew are taken from them.
            hand_over(d, cmd, gpu.queue_family, &given_back, false);
            hand_over(d, cmd, gpu.queue_family, &taken, true);

            // Drawn into the canvas, which the last frame's second pass
            // may still be reading, or straight into the image.
            let (image, view) = match canvas {
                Some(c) => (c.image, c.view),
                None => (swap_image, swap_view),
            };
            barrier(
                d,
                cmd,
                image,
                (
                    vk::ImageLayout::UNDEFINED,
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                ),
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT
                        | vk::PipelineStageFlags2::FRAGMENT_SHADER,
                    vk::AccessFlags2::NONE,
                ),
                (
                    vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                    vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
                ),
            );
            let size = vk::Extent2D {
                width: extent.0,
                height: extent.1,
            };
            // All of it is cleared, so that what is not drawn is nothing
            // rather than what was there, should the compositor read a
            // little past what shows as it scales it.
            let whole = vk::Extent2D {
                width: room.0,
                height: room.1,
            };
            let attachments = [vk::RenderingAttachmentInfo::default()
                .image_view(view)
                .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .load_op(vk::AttachmentLoadOp::CLEAR)
                .store_op(vk::AttachmentStoreOp::STORE)
                .clear_value(vk::ClearValue::default())];
            d.cmd_begin_rendering(
                cmd,
                &vk::RenderingInfo::default()
                    .render_area(whole.into())
                    .layer_count(1)
                    .color_attachments(&attachments),
            );
            d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
            d.cmd_set_viewport(
                cmd,
                0,
                &[vk::Viewport {
                    x: 0.0,
                    y: 0.0,
                    width: extent.0 as f32,
                    height: extent.1 as f32,
                    min_depth: 0.0,
                    max_depth: 1.0,
                }],
            );
            d.cmd_set_scissor(cmd, 0, &[size.into()]);
            d.cmd_bind_descriptor_sets(
                cmd,
                vk::PipelineBindPoint::GRAPHICS,
                self.pipeline_layout,
                0,
                &[frame.set],
                &[],
            );
            let push = Push {
                viewport: [extent.0 as f32, extent.1 as f32],
                atlas: [ATLAS_SIZE as f32; 2],
            };
            d.cmd_push_constants(
                cmd,
                self.pipeline_layout,
                vk::ShaderStageFlags::VERTEX | vk::ShaderStageFlags::FRAGMENT,
                0,
                std::slice::from_raw_parts(
                    &push as *const Push as *const u8,
                    std::mem::size_of::<Push>(),
                ),
            );
            if !instances.is_empty() {
                d.cmd_draw(cmd, 6, instances.len() as u32, 0, 0);
            }
            d.cmd_end_rendering(cmd);
            if let (Some(c), Some(resolve)) = (canvas, resolve) {
                hand_on(
                    d,
                    cmd,
                    c,
                    (swap_image, swap_view),
                    (size, whole),
                    resolve,
                    self.resolve_layout,
                );
            }
        }
        uploads.clear();
        images.clear();
        Ok(())
    }

    /// Lets go of the textures in `slots`, which are destroyed once
    /// nothing in flight draws from them; nothing is waited for. A lent
    /// image is not given back here, with no frame to do it in: it stays
    /// taken, and whoever writes it next writes it as it is.
    pub fn free_textures(&mut self, gpu: &Gpu, slots: &[u32]) {
        self.reap(gpu);
        let gone: Vec<Bound> = slots
            .iter()
            .filter_map(|&slot| self.textures[slot as usize].take())
            .collect();
        unbind(&gone);
        self.retire(gpu, gone);
    }

    /// Keeps `textures`, which nothing drawn from now on uses, until what
    /// was submitted before now is done: a fence submitted with no
    /// commands is signalled when all the queue was given before it is.
    /// Where one of them is a lent image, a semaphore is signalled with it
    /// whose sync file wakes the loop (`waits`), since whoever writes that
    /// image waits for it and no frame may come to find the fence done.
    fn retire(&mut self, gpu: &Gpu, textures: Vec<Bound>) {
        if textures.is_empty() {
            return;
        }
        let d = &gpu.device;
        let lent = textures.iter().any(|t| matches!(t, Bound::Lent(_)));
        let semaphore = gpu.export.as_ref().filter(|_| lent).and_then(|_| {
            let mut export = vk::ExportSemaphoreCreateInfo::default()
                .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
            unsafe {
                d.create_semaphore(
                    &vk::SemaphoreCreateInfo::default().push_next(&mut export),
                    None,
                )
            }
            .ok()
        });
        let signals: Vec<_> = semaphore
            .iter()
            .map(|&s| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(s)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            })
            .collect();
        let fence = unsafe {
            d.create_fence(&vk::FenceCreateInfo::default(), None)
                .and_then(|fence| {
                    let batch = [vk::SubmitInfo2::default().signal_semaphore_infos(&signals)];
                    d.queue_submit2(gpu.queue, &batch[..signals.len()], fence)
                        .inspect_err(|_| d.destroy_fence(fence, None))
                        .map(|()| fence)
                })
        };
        match fence {
            Ok(fence) => {
                let woken = semaphore.map(|s| (s, sync_file(gpu, s)));
                self.retired.push(Retired {
                    fence,
                    textures,
                    woken,
                });
            }
            // No fence to be told by: the device is waited for instead.
            Err(_) => {
                unsafe {
                    let _ = d.device_wait_idle();
                    if let Some(s) = semaphore {
                        d.destroy_semaphore(s, None);
                    }
                }
                for t in textures {
                    t.destroy(gpu);
                }
            }
        }
    }

    /// Destroys the retired textures whose time has come, and lets go of
    /// the lent images among them. A frame begins with it, and the loop
    /// each pass, before it tells the lent images that are idle.
    pub fn reap(&mut self, gpu: &Gpu) {
        self.retired.retain_mut(|lot| {
            if !matches!(unsafe { gpu.device.get_fence_status(lot.fence) }, Ok(true)) {
                return true;
            }
            unsafe {
                gpu.device.destroy_fence(lot.fence, None);
                if let Some((s, _)) = lot.woken.take() {
                    gpu.device.destroy_semaphore(s, None);
                }
            }
            for t in lot.textures.drain(..) {
                t.destroy(gpu);
            }
            false
        });
    }

    /// What becomes readable when a retired lot with a lent image in it is
    /// done: the loop waits on these beside the compositor's socket, and
    /// reaps when woken.
    pub fn waits(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.retired
            .iter()
            .filter_map(|lot| Some(lot.woken.as_ref()?.1.as_ref()?.as_fd()))
    }

    /// Whether a lot with a lent image was done when it was retired, with
    /// nothing to wait on: the loop goes round again to reap it.
    pub fn reap_due(&self) -> bool {
        self.retired
            .iter()
            .any(|lot| matches!(lot.woken, Some((_, None))))
    }

    pub fn destroy(&mut self, gpu: &Gpu) {
        let d = &gpu.device;
        unsafe {
            let _ = d.device_wait_idle();
            for (_, p) in self.pipeline.take().into_iter().chain(self.resolve.take()) {
                d.destroy_pipeline(p, None);
            }
            for a in self.masks.drain(..).chain(self.colors.drain(..)) {
                d.destroy_image_view(a.view, None);
                d.destroy_image(a.image, None);
                d.free_memory(a.memory, None);
            }
            for t in self.textures.iter_mut().filter_map(Option::take) {
                t.destroy(gpu);
            }
            for lot in self.retired.drain(..) {
                d.destroy_fence(lot.fence, None);
                if let Some((s, _)) = lot.woken {
                    d.destroy_semaphore(s, None);
                }
                for t in lot.textures {
                    t.destroy(gpu);
                }
            }
            d.destroy_sampler(self.sampler, None);
            d.destroy_sampler(self.image_sampler, None);
            for p in self.pools.borrow_mut().drain(..) {
                d.destroy_descriptor_pool(p, None);
            }
            d.destroy_pipeline_layout(self.pipeline_layout, None);
            d.destroy_descriptor_set_layout(self.set_layout, None);
            d.destroy_pipeline_layout(self.resolve_layout, None);
            d.destroy_descriptor_set_layout(self.resolve_set_layout, None);
        }
    }
}

/// Records the second pass: `canvas`, drawn into, is read and written
/// into the image as the compositor reads it (`shaders/resolve.frag`),
/// `size` of it at its top left and the rest of the `whole` of it
/// cleared, which is left as the attachment it was drawn as.
unsafe fn hand_on(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    canvas: &Canvas,
    (image, view): (vk::Image, vk::ImageView),
    (size, whole): (vk::Extent2D, vk::Extent2D),
    pipeline: vk::Pipeline,
    layout: vk::PipelineLayout,
) {
    unsafe {
        barrier(
            d,
            cmd,
            canvas.image,
            (
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            ),
            (
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            ),
            (
                vk::PipelineStageFlags2::FRAGMENT_SHADER,
                vk::AccessFlags2::SHADER_SAMPLED_READ,
            ),
        );
        barrier(
            d,
            cmd,
            image,
            (
                vk::ImageLayout::UNDEFINED,
                vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            ),
            (
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::NONE,
            ),
            (
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
            ),
        );
        let attachments = [vk::RenderingAttachmentInfo::default()
            .image_view(view)
            .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
            .load_op(if whole == size {
                vk::AttachmentLoadOp::DONT_CARE
            } else {
                vk::AttachmentLoadOp::CLEAR
            })
            .store_op(vk::AttachmentStoreOp::STORE)
            .clear_value(vk::ClearValue::default())];
        d.cmd_begin_rendering(
            cmd,
            &vk::RenderingInfo::default()
                .render_area(whole.into())
                .layer_count(1)
                .color_attachments(&attachments),
        );
        d.cmd_bind_pipeline(cmd, vk::PipelineBindPoint::GRAPHICS, pipeline);
        d.cmd_set_viewport(
            cmd,
            0,
            &[vk::Viewport {
                x: 0.0,
                y: 0.0,
                width: size.width as f32,
                height: size.height as f32,
                min_depth: 0.0,
                max_depth: 1.0,
            }],
        );
        d.cmd_set_scissor(cmd, 0, &[size.into()]);
        d.cmd_bind_descriptor_sets(
            cmd,
            vk::PipelineBindPoint::GRAPHICS,
            layout,
            0,
            &[canvas.set],
            &[],
        );
        d.cmd_draw(cmd, 3, 1, 0, 0);
        d.cmd_end_rendering(cmd);
    }
}

/// Which of the two pipelines: the one everything is drawn with, or the
/// one a frame drawn into a canvas is handed on with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pass {
    Draw,
    Resolve,
}

/// Whether an error from drawing says the device is gone: the driver was
/// reset, the GPU was taken away, or the machine slept and it did not come
/// back as it was. Nothing made on it can be used again, but it can all be
/// made anew.
pub fn lost(e: &crate::Error) -> bool {
    matches!(
        e,
        crate::Error::Vulkan {
            code: vk::Result::ERROR_DEVICE_LOST,
            ..
        }
    )
}

/// A pool of `MAX_SETS` descriptor sets.
fn descriptor_pool(gpu: &Gpu) -> crate::Result<vk::DescriptorPool> {
    let sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::STORAGE_BUFFER,
            descriptor_count: 2 * MAX_SETS,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::COMBINED_IMAGE_SAMPLER,
            descriptor_count: (MASK_PAGES + COLOR_PAGES + MAX_IMAGES) * MAX_SETS,
        },
    ];
    let pool = unsafe {
        gpu.device.create_descriptor_pool(
            &vk::DescriptorPoolCreateInfo::default()
                .flags(vk::DescriptorPoolCreateFlags::FREE_DESCRIPTOR_SET)
                .max_sets(MAX_SETS)
                .pool_sizes(&sizes),
            None,
        )
    }?;
    Ok(pool)
}

fn color_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

fn color_layers() -> vk::ImageSubresourceLayers {
    vk::ImageSubresourceLayers {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    }
}

/// An image layout transition and the dependency around it.
unsafe fn barrier(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    layouts: (vk::ImageLayout, vk::ImageLayout),
    src: (vk::PipelineStageFlags2, vk::AccessFlags2),
    dst: (vk::PipelineStageFlags2, vk::AccessFlags2),
) {
    unsafe { barrier_levels(d, cmd, image, 0..1, layouts, src, dst) }
}

/// The same, for mip levels `levels` of the image.
unsafe fn barrier_levels(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    image: vk::Image,
    levels: std::ops::Range<u32>,
    (old, new): (vk::ImageLayout, vk::ImageLayout),
    (src_stage, src_access): (vk::PipelineStageFlags2, vk::AccessFlags2),
    (dst_stage, dst_access): (vk::PipelineStageFlags2, vk::AccessFlags2),
) {
    let b = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(src_stage)
        .src_access_mask(src_access)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(vk::ImageSubresourceRange {
            base_mip_level: levels.start,
            level_count: levels.end - levels.start,
            ..color_range()
        })];
    unsafe {
        d.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&b),
        );
    }
}

/// A texture for an image of `w` × `h`, with room for all its mipmaps.
fn texture(gpu: &Gpu, w: u32, h: u32) -> crate::Result<Texture> {
    let d = &gpu.device;
    let levels = 32 - w.max(h).max(1).leading_zeros();
    let format = vk::Format::R8G8B8A8_UNORM;
    unsafe {
        let image = d.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: w,
                    height: h,
                    depth: 1,
                })
                .mip_levels(levels)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(
                    vk::ImageUsageFlags::SAMPLED
                        | vk::ImageUsageFlags::TRANSFER_DST
                        | vk::ImageUsageFlags::TRANSFER_SRC,
                ),
            None,
        )?;
        let req = d.get_image_memory_requirements(image);
        let memory = d.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(
                    gpu.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?,
                ),
            None,
        )?;
        d.bind_image_memory(image, memory, 0)?;
        let view = d.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(vk::ImageSubresourceRange {
                    level_count: levels,
                    ..color_range()
                }),
            None,
        )?;
        Ok(Texture {
            image,
            memory,
            view,
            size: (w, h),
            levels,
        })
    }
}

/// The sync file of `semaphore`, which a submission just made signals:
/// readable once that is done. `None` where it is done already, or the
/// driver gives none (the lot is then reaped when the loop next looks).
fn sync_file(gpu: &Gpu, semaphore: vk::Semaphore) -> Option<OwnedFd> {
    let export = gpu.export.as_ref()?;
    let fd = unsafe {
        export.semaphore_fd.get_semaphore_fd(
            &vk::SemaphoreGetFdInfoKHR::default()
                .semaphore(semaphore)
                .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD),
        )
    }
    .ok()?;
    // -1 is one signalled already. SAFETY: any other the driver made for us.
    (fd >= 0).then(|| unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Notes that the lent images among `gone` are shown by one slot fewer;
/// gives the ones no slot shows any more that were taken, to be given
/// back.
fn unbind(gone: &[Bound]) -> Vec<vk::Image> {
    let mut back = Vec::new();
    for b in gone {
        if let Bound::Lent(h) = b {
            let lent = h.lent();
            lent.bound.set(lent.bound.get() - 1);
            if lent.bound.get() == 0 && lent.acquired.replace(false) {
                back.push(lent.image);
            }
        }
    }
    back
}

/// Takes `images` from the foreign queue family (`take`), whoever wrote
/// them, to be sampled; or gives them back, for whoever writes them next.
/// They are in the general layout while not ours, as a window's buffers
/// are given to the compositor (`target.rs`).
unsafe fn hand_over(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    family: u32,
    images: &[vk::Image],
    take: bool,
) {
    use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
    if images.is_empty() {
        return;
    }
    let ours = (family, L::SHADER_READ_ONLY_OPTIMAL);
    let theirs = (vk::QUEUE_FAMILY_FOREIGN_EXT, L::GENERAL);
    let ((src_family, old), (dst_family, new)) = if take { (theirs, ours) } else { (ours, theirs) };
    let (src, dst) = if take {
        (
            (P::NONE, A::NONE),
            (P::FRAGMENT_SHADER, A::SHADER_SAMPLED_READ),
        )
    } else {
        ((P::FRAGMENT_SHADER, A::NONE), (P::NONE, A::NONE))
    };
    let barriers: Vec<_> = images
        .iter()
        .map(|&image| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(src.0)
                .src_access_mask(src.1)
                .dst_stage_mask(dst.0)
                .dst_access_mask(dst.1)
                .old_layout(old)
                .new_layout(new)
                .src_queue_family_index(src_family)
                .dst_queue_family_index(dst_family)
                .image(image)
                .subresource_range(color_range())
        })
        .collect();
    unsafe {
        d.cmd_pipeline_barrier2(
            cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&barriers),
        );
    }
}

fn destroy_texture(gpu: &Gpu, t: Texture) {
    unsafe {
        gpu.device.destroy_image_view(t.view, None);
        gpu.device.destroy_image(t.image, None);
        gpu.device.free_memory(t.memory, None);
    }
}

/// Copies an image's pixels from `buffer` at `offset` into its texture,
/// then makes each mipmap from the one above it.
unsafe fn upload_texture(
    d: &ash::Device,
    cmd: vk::CommandBuffer,
    buffer: vk::Buffer,
    offset: u64,
    t: &Texture,
) {
    use vk::{AccessFlags2 as A, ImageLayout as L, PipelineStageFlags2 as P};
    let transfer = P::ALL_TRANSFER;
    let read = (P::FRAGMENT_SHADER, A::SHADER_SAMPLED_READ);
    let at = |level: u32, (w, h): (u32, u32)| vk::Offset3D {
        x: (w >> level).max(1) as i32,
        y: (h >> level).max(1) as i32,
        z: 1,
    };
    unsafe {
        barrier_levels(
            d,
            cmd,
            t.image,
            0..t.levels,
            (L::UNDEFINED, L::TRANSFER_DST_OPTIMAL),
            (P::FRAGMENT_SHADER | transfer, A::TRANSFER_WRITE),
            (transfer, A::TRANSFER_WRITE),
        );
        d.cmd_copy_buffer_to_image(
            cmd,
            buffer,
            t.image,
            L::TRANSFER_DST_OPTIMAL,
            &[vk::BufferImageCopy::default()
                .buffer_offset(offset)
                .image_subresource(color_layers())
                .image_extent(vk::Extent3D {
                    width: t.size.0,
                    height: t.size.1,
                    depth: 1,
                })],
        );
        for level in 1..t.levels {
            let above = level - 1;
            barrier_levels(
                d,
                cmd,
                t.image,
                above..level,
                (L::TRANSFER_DST_OPTIMAL, L::TRANSFER_SRC_OPTIMAL),
                (transfer, A::TRANSFER_WRITE),
                (transfer, A::TRANSFER_READ),
            );
            d.cmd_blit_image(
                cmd,
                t.image,
                L::TRANSFER_SRC_OPTIMAL,
                t.image,
                L::TRANSFER_DST_OPTIMAL,
                &[vk::ImageBlit::default()
                    .src_subresource(vk::ImageSubresourceLayers {
                        mip_level: above,
                        ..color_layers()
                    })
                    .src_offsets([vk::Offset3D::default(), at(above, t.size)])
                    .dst_subresource(vk::ImageSubresourceLayers {
                        mip_level: level,
                        ..color_layers()
                    })
                    .dst_offsets([vk::Offset3D::default(), at(level, t.size)])],
                vk::Filter::LINEAR,
            );
            barrier_levels(
                d,
                cmd,
                t.image,
                above..level,
                (L::TRANSFER_SRC_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL),
                (transfer, A::TRANSFER_READ),
                read,
            );
        }
        barrier_levels(
            d,
            cmd,
            t.image,
            t.levels - 1..t.levels,
            (L::TRANSFER_DST_OPTIMAL, L::SHADER_READ_ONLY_OPTIMAL),
            (transfer, A::TRANSFER_WRITE),
            read,
        );
    }
}

/// A page of a glyph atlas.
fn atlas(gpu: &Gpu, format: vk::Format) -> crate::Result<Atlas> {
    let d = &gpu.device;
    unsafe {
        let image = d.create_image(
            &vk::ImageCreateInfo::default()
                .image_type(vk::ImageType::TYPE_2D)
                .format(format)
                .extent(vk::Extent3D {
                    width: ATLAS_SIZE,
                    height: ATLAS_SIZE,
                    depth: 1,
                })
                .mip_levels(1)
                .array_layers(1)
                .samples(vk::SampleCountFlags::TYPE_1)
                .tiling(vk::ImageTiling::OPTIMAL)
                .usage(vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST),
            None,
        )?;
        let req = d.get_image_memory_requirements(image);
        let memory = d.allocate_memory(
            &vk::MemoryAllocateInfo::default()
                .allocation_size(req.size)
                .memory_type_index(
                    gpu.memory_type(req.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?,
                ),
            None,
        )?;
        d.bind_image_memory(image, memory, 0)?;
        let view = d.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(format)
                .subresource_range(color_range()),
            None,
        )?;
        Ok(Atlas {
            image,
            memory,
            view,
            fresh: true,
        })
    }
}

fn make_pipeline(
    gpu: &Gpu,
    layout: vk::PipelineLayout,
    format: vk::Format,
    pass: Pass,
) -> crate::Result<vk::Pipeline> {
    let d = &gpu.device;
    let module = |bytes: &[u8]| -> crate::Result<vk::ShaderModule> {
        let code = ash::util::read_spv(&mut Cursor::new(bytes))
            .map_err(crate::Error::io("reading a shader"))?;
        Ok(unsafe {
            d.create_shader_module(&vk::ShaderModuleCreateInfo::default().code(&code), None)?
        })
    };
    let (vert, frag) = match pass {
        Pass::Draw => (
            module(include_bytes!(concat!(env!("OUT_DIR"), "/ui.vert.spv")))?,
            module(include_bytes!(concat!(env!("OUT_DIR"), "/ui.frag.spv")))?,
        ),
        Pass::Resolve => (
            module(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/resolve.vert.spv"
            )))?,
            module(include_bytes!(concat!(
                env!("OUT_DIR"),
                "/resolve.frag.spv"
            )))?,
        ),
    };
    let stages = [
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(vert)
            .name(c"main"),
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::FRAGMENT)
            .module(frag)
            .name(c"main"),
    ];
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default();
    let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
        .topology(vk::PrimitiveTopology::TRIANGLE_LIST);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let raster = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(vk::CullModeFlags::NONE)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    // Premultiplied alpha, over; the second pass writes what it works out.
    let blend_attachments = [vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(pass == Pass::Draw)
        .src_color_blend_factor(vk::BlendFactor::ONE)
        .dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .color_blend_op(vk::BlendOp::ADD)
        .src_alpha_blend_factor(vk::BlendFactor::ONE)
        .dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)
        .alpha_blend_op(vk::BlendOp::ADD)
        .color_write_mask(vk::ColorComponentFlags::RGBA)];
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&blend_attachments);
    let dynamic_states = [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let formats = [format];
    let mut rendering =
        vk::PipelineRenderingCreateInfo::default().color_attachment_formats(&formats);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&assembly)
        .viewport_state(&viewport)
        .rasterization_state(&raster)
        .multisample_state(&multisample)
        .color_blend_state(&blend)
        .dynamic_state(&dynamic)
        .layout(layout)
        .push_next(&mut rendering);
    let result = unsafe { d.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) };
    unsafe {
        d.destroy_shader_module(vert, None);
        d.destroy_shader_module(frag, None);
    }
    let pipelines = result.map_err(|(_, e)| e)?;
    Ok(pipelines[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_frame_under_an_opaque_square_background_skips_the_second_pass() {
        let window = [0.0, 0.0, 100.0, 50.0];
        let background = Instance {
            rect: window,
            fill: [0.1, 0.2, 0.3, 1.0],
            clip: window,
            ..Instance::default()
        };
        let opaque = |first: Instance| {
            let scene = Scene {
                instances: &[first, Instance::default()],
                parts: &[],
            };
            scene.opaque((100, 50))
        };
        assert!(opaque(background));
        let translucent = Instance {
            fill: [0.1, 0.2, 0.3, 0.9],
            ..background
        };
        let rounded = Instance {
            radii: [12.0; 4],
            ..background
        };
        let smaller = Instance {
            rect: [16.0, 16.0, 68.0, 18.0],
            ..background
        };
        let shaped = Instance {
            params: [KIND_RECT, 0.0, 1.0, 1.0],
            ..background
        };
        for not in [translucent, rounded, smaller, shaped] {
            assert!(!opaque(not));
        }
        let empty = Scene {
            instances: &[],
            parts: &[],
        };
        assert!(!empty.opaque((100, 50)));
    }
}
