//! A window's side of drawing: the buffers it draws into and hands to the
//! compositor, and what each frame in flight needs of its own.
//!
//! The buffers are the library's own images, made with a DRM format
//! modifier the compositor can read and given to it as dmabufs
//! (linux-dmabuf), so that the platform commits each picture itself, with
//! whatever else the surface is told in the same commit. They are made as
//! they are needed, at most `BUFFERS`, and made again only when what the
//! window is drawn at no longer fits them, or fits them loosely (`room`):
//! they are bigger than it by up to a step, and the compositor is told
//! which part of them shows, so that a window whose size glides is not
//! given new buffers at every frame. When a buffer is drawn and when the
//! compositor is done with it are points on a timeline of its own
//! (`syncobj.rs`, linux-drm-syncobj-v1): nothing waits on the CPU for
//! either, and a buffer the compositor still reads is not drawn into; when
//! none is free the window is drawn once one is, which the loop waits for
//! beside the compositor's socket (`Target::waits`).

use std::cell::Cell;
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};

use ash::vk;

use super::canvas::Canvas;
use super::device::HostBuffer;
use super::syncobj::Timeline;
use super::{Gpu, Instance, Renderer};

pub(super) struct Frame {
    pool: vk::CommandPool,
    pub cmd: vk::CommandBuffer,
    pub fence: vk::Fence,
    pub instances: HostBuffer,
    /// The parts of shapes, which few frames have any of.
    pub parts: HostBuffer,
    pub staging: HostBuffer,
    pub set: vk::DescriptorSet,
    set_pool: vk::DescriptorPool,
}

/// What the buffers are, as Vulkan and as DRM name it: ARGB8888 is
/// B8G8R8A8 in memory. The shaders write linear color, which the sRGB
/// format encodes; alpha is premultiplied.
pub const FORMAT: vk::Format = vk::Format::B8G8R8A8_SRGB;
pub const FOURCC: u32 = u32::from_le_bytes(*b"AR24");

/// How much bigger than what is drawn the buffers may be made, in
/// physical pixels each way, so that it can grow that far in them.
const STEP: u32 = 128;

/// One buffer for the picture shown, one the compositor may have taken
/// but not shown yet, and one to draw into.
const BUFFERS: usize = 3;
const FRAMES: usize = 2;

/// What the compositor is told of a picture drawn into a buffer: which
/// buffer (new ones it has not seen are told in full, and a new
/// `generation` means the ones before are gone), and the two points of its
/// timeline: drawn, and let go of.
pub struct Handoff<'a> {
    pub generation: u32,
    pub index: usize,
    /// How big the buffer is.
    pub size: (u32, u32),
    /// How much of it, from its top left corner, was drawn and shows.
    pub drawn: (u32, u32),
    pub fourcc: u32,
    pub modifier: u64,
    pub dmabuf: BorrowedFd<'a>,
    pub offset: u32,
    pub stride: u32,
    pub timeline: BorrowedFd<'a>,
    pub acquire: u64,
    pub release: u64,
}

struct Buffer {
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
    dmabuf: OwnedFd,
    modifier: u64,
    offset: u32,
    stride: u32,
    timeline: Timeline,
    /// The timeline as a file, for the compositor.
    exported: OwnedFd,
    /// The point its next drawing reaches; the compositor's letting go of
    /// it is the one after.
    next: u64,
    /// Written by the kernel when the compositor lets go of it.
    released: OwnedFd,
    /// The compositor may still read it.
    busy: Cell<bool>,
}

pub struct Target {
    /// The modifiers both the compositor and the device can use, best first.
    modifiers: Vec<u64>,
    /// How big the buffers are.
    extent: (u32, u32),
    /// How much of them the frame being drawn takes.
    drawn: (u32, u32),
    buffers: Vec<Buffer>,
    generation: u32,
    frames: Vec<Frame>,
    /// One per frame: signalled when its drawing is done, and taken out as
    /// the sync file that reaches a buffer's point.
    done: Vec<vk::Semaphore>,
    current: usize,
    /// What a frame that is not wholly opaque is drawn into first, made
    /// when one first is.
    canvas: Option<Canvas>,
}

impl Target {
    /// For a surface of the compositor's, which reads ARGB8888 with
    /// `offered`, the modifiers it said it can.
    pub fn new(gpu: &Gpu, renderer: &Renderer, offered: &[u64]) -> crate::Result<Self> {
        let modifiers = usable_modifiers(gpu, offered)?;
        let mut frames = Vec::new();
        let mut done = Vec::new();
        for _ in 0..FRAMES {
            frames.push(Frame::new(gpu, renderer)?);
            let mut export = vk::ExportSemaphoreCreateInfo::default()
                .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
            done.push(unsafe {
                gpu.device.create_semaphore(
                    &vk::SemaphoreCreateInfo::default().push_next(&mut export),
                    None,
                )
            }?);
        }
        Ok(Self {
            modifiers,
            extent: (0, 0),
            drawn: (0, 0),
            buffers: Vec::new(),
            generation: 0,
            frames,
            done,
            current: 0,
            canvas: None,
        })
    }

    /// Notes which buffers the compositor has let go of.
    fn reclaim(&self) {
        for b in self.buffers.iter().filter(|b| b.busy.get()) {
            let mut count = [0u8; 8];
            if rustix::io::read(&b.released, &mut count).is_ok() {
                b.busy.set(false);
            }
        }
    }

    /// Whether a frame `extent` big could be drawn now: a buffer is free,
    /// or another can be made.
    pub fn ready(&self) -> bool {
        self.reclaim();
        self.buffers.len() < BUFFERS || self.buffers.iter().any(|b| !b.busy.get())
    }

    /// What says a buffer was let go of, while none is free to draw into.
    pub fn waits(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        self.buffers.iter().map(|b| b.released.as_fd())
    }

    /// A buffer to draw `extent` into, after the current frame's last use
    /// has ended: one that big, or bigger, if the compositor can be told
    /// to show only part of it (`crop`). `None` if the compositor has them all.
    pub(super) fn acquire(
        &mut self,
        gpu: &Gpu,
        extent: (u32, u32),
        crop: bool,
    ) -> crate::Result<Option<usize>> {
        self.drawn = extent;
        let extent = room(self.extent, extent, crop);
        if self.extent != extent {
            // What the GPU still draws into them is let go of first; the
            // compositor keeps what it imported for as long as it needs.
            let fences: Vec<_> = self.frames.iter().map(|f| f.fence).collect();
            unsafe { gpu.device.wait_for_fences(&fences, true, u64::MAX)? };
            for b in self.buffers.drain(..) {
                b.destroy(gpu);
            }
            self.extent = extent;
            self.generation += 1;
        }
        self.reclaim();
        let index = match self.buffers.iter().position(|b| !b.busy.get()) {
            Some(i) => i,
            None if self.buffers.len() < BUFFERS => {
                self.buffers
                    .push(Buffer::new(gpu, extent, &self.modifiers)?);
                self.buffers.len() - 1
            }
            None => return Ok(None),
        };
        let fence = self.frames[self.current].fence;
        unsafe {
            gpu.device.wait_for_fences(&[fence], true, u64::MAX)?;
            gpu.device.reset_fences(&[fence])?;
        }
        Ok(Some(index))
    }

    /// How big the buffers are, which what is drawn may be less than.
    pub(super) fn extent(&self) -> (u32, u32) {
        self.extent
    }

    /// The current frame, and unless what it draws is `opaque` the canvas
    /// it is drawn into first, as big as the buffers.
    pub(super) fn parts(
        &mut self,
        gpu: &Gpu,
        renderer: &Renderer,
        opaque: bool,
    ) -> crate::Result<(&mut Frame, Option<&Canvas>)> {
        if !opaque {
            Canvas::sized(&mut self.canvas, gpu, renderer, self.extent, FORMAT)?;
        }
        let canvas = self.canvas.as_ref().filter(|_| !opaque);
        Ok((&mut self.frames[self.current], canvas))
    }

    pub(super) fn image(&self, index: usize) -> (vk::Image, vk::ImageView) {
        (self.buffers[index].image, self.buffers[index].view)
    }

    /// Ends the current frame's commands, which drew into buffer `index`,
    /// submits them, and gives what the compositor is to be told of it.
    pub(super) fn submit(&mut self, gpu: &Gpu, index: usize) -> crate::Result<Handoff<'_>> {
        let export = gpu.export.as_ref().expect("a device for windows");
        let frame = &self.frames[self.current];
        let done = self.done[self.current];
        let buffer = &mut self.buffers[index];
        unsafe {
            // Given to the compositor, which reads it as any GPU would: in
            // the general layout, owned by no queue of ours.
            let b = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
                .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
                .dst_stage_mask(vk::PipelineStageFlags2::NONE)
                .dst_access_mask(vk::AccessFlags2::NONE)
                .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(gpu.queue_family)
                .dst_queue_family_index(vk::QUEUE_FAMILY_FOREIGN_EXT)
                .image(buffer.image)
                .subresource_range(super::color_range())];
            gpu.device.cmd_pipeline_barrier2(
                frame.cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&b),
            );
            gpu.device.end_command_buffer(frame.cmd)?;
        }
        let signals = [vk::SemaphoreSubmitInfo::default()
            .semaphore(done)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(frame.cmd)];
        unsafe {
            gpu.device.queue_submit2(
                gpu.queue,
                &[vk::SubmitInfo2::default()
                    .command_buffer_infos(&cmds)
                    .signal_semaphore_infos(&signals)],
                frame.fence,
            )?;
        }
        let fence = unsafe {
            export.semaphore_fd.get_semaphore_fd(
                &vk::SemaphoreGetFdInfoKHR::default()
                    .semaphore(done)
                    .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD),
            )
        }
        .map_err(crate::Error::vk("vkGetSemaphoreFdKHR"))?;
        let acquire = buffer.next;
        let release = acquire + 1;
        buffer.next += 2;
        // -1 is a drawing already done.
        let reached = match fence {
            -1 => buffer.timeline.reach(acquire),
            fd => {
                // SAFETY: the driver made it for us.
                let fd = unsafe { OwnedFd::from_raw_fd(fd) };
                buffer.timeline.reach_after(acquire, fd.as_fd())
            }
        };
        reached
            .and_then(|()| buffer.timeline.notify(release, buffer.released.as_fd()))
            .map_err(crate::Error::io("telling the GPU's timeline of a frame"))?;
        buffer.busy.set(true);
        self.current = (self.current + 1) % FRAMES;
        Ok(Handoff {
            generation: self.generation,
            index,
            size: self.extent,
            drawn: self.drawn,
            fourcc: FOURCC,
            modifier: buffer.modifier,
            dmabuf: buffer.dmabuf.as_fd(),
            offset: buffer.offset,
            stride: buffer.stride,
            timeline: buffer.exported.as_fd(),
            acquire,
            release,
        })
    }

    /// The compositor is told to forget the buffers by the platform, which
    /// destroys them with the surface.
    pub fn destroy(mut self, gpu: &Gpu, renderer: &Renderer) {
        let fences: Vec<_> = self.frames.iter().map(|f| f.fence).collect();
        unsafe {
            let _ = gpu.device.wait_for_fences(&fences, true, u64::MAX);
        }
        for b in self.buffers.drain(..) {
            b.destroy(gpu);
        }
        if let Some(c) = self.canvas.take() {
            c.destroy(gpu);
        }
        for f in self.frames.drain(..) {
            f.destroy(gpu, renderer);
        }
        for s in self.done.drain(..) {
            unsafe { gpu.device.destroy_semaphore(s, None) };
        }
    }
}

/// How big buffers are to be for `want` to be drawn in them, when they are
/// `have` now: as they are while it fits them and they are no more than
/// twice as big as it would be given, else `want` rounded up to a `STEP`;
/// `want` itself when the compositor cannot be told to show only part of
/// them (`crop`).
fn room(have: (u32, u32), want: (u32, u32), crop: bool) -> (u32, u32) {
    if !crop {
        return want;
    }
    let snug = (want.0.next_multiple_of(STEP), want.1.next_multiple_of(STEP));
    let area = |(w, h): (u32, u32)| u64::from(w) * u64::from(h);
    let fits = want.0 <= have.0 && want.1 <= have.1;
    if fits && area(have) <= 2 * area(snug) {
        have
    } else {
        snug
    }
}

#[cfg(test)]
#[test]
fn buffers_have_room_to_grow_and_shrink_in() {
    // A step at a time, and only as far as it goes past them.
    assert_eq!(room((0, 0), (300, 100), true), (384, 128));
    assert_eq!(room((384, 128), (380, 128), true), (384, 128));
    assert_eq!(room((384, 128), (385, 128), true), (512, 128));
    // Kept while not twice the room it would be given, then made anew.
    assert_eq!(room((512, 512), (300, 300), true), (512, 512));
    assert_eq!(room((512, 512), (200, 200), true), (256, 256));
    // Exactly what is drawn when the compositor would show all of them.
    assert_eq!(room((512, 512), (300, 100), false), (300, 100));
}

/// Of the modifiers the compositor `offered` for ARGB8888, those the
/// device can draw into and export with one plane, in the compositor's
/// order. None is an error: there is no other way to show a window.
fn usable_modifiers(gpu: &Gpu, offered: &[u64]) -> crate::Result<Vec<u64>> {
    let instance = &gpu.instance;
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    unsafe { instance.get_physical_device_format_properties2(gpu.pdev, FORMAT, &mut props) };
    let mut all = vec![
        vk::DrmFormatModifierPropertiesEXT::default();
        list.drm_format_modifier_count as usize
    ];
    let mut list =
        vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut all);
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    unsafe { instance.get_physical_device_format_properties2(gpu.pdev, FORMAT, &mut props) };
    let drawable = |m: &vk::DrmFormatModifierPropertiesEXT| {
        m.drm_format_modifier_plane_count == 1
            && m.drm_format_modifier_tiling_features
                .contains(vk::FormatFeatureFlags::COLOR_ATTACHMENT)
            && exportable(gpu, m.drm_format_modifier)
    };
    let usable: Vec<u64> = offered
        .iter()
        .copied()
        .filter(|&m| {
            all.iter()
                .any(|p| p.drm_format_modifier == m && drawable(p))
        })
        .collect();
    if usable.is_empty() {
        return Err(crate::Error::missing(
            "the GPU cannot draw ARGB8888 with any modifier the compositor reads",
        ));
    }
    Ok(usable)
}

/// Whether an image the windows' buffers are, with `modifier`, can be
/// made and exported as a dmabuf.
fn exportable(gpu: &Gpu, modifier: u64) -> bool {
    let mut drm = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
        .drm_format_modifier(modifier)
        .sharing_mode(vk::SharingMode::EXCLUSIVE);
    let mut external = vk::PhysicalDeviceExternalImageFormatInfo::default()
        .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
    let info = vk::PhysicalDeviceImageFormatInfo2::default()
        .format(FORMAT)
        .ty(vk::ImageType::TYPE_2D)
        .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
        .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
        .push_next(&mut drm)
        .push_next(&mut external);
    let mut external_props = vk::ExternalImageFormatProperties::default();
    let mut props = vk::ImageFormatProperties2::default().push_next(&mut external_props);
    let ok = unsafe {
        gpu.instance
            .get_physical_device_image_format_properties2(gpu.pdev, &info, &mut props)
    }
    .is_ok();
    ok && external_props
        .external_memory_properties
        .external_memory_features
        .contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE)
}

impl Buffer {
    fn new(gpu: &Gpu, (width, height): (u32, u32), modifiers: &[u64]) -> crate::Result<Self> {
        let export = gpu.export.as_ref().expect("a device for windows");
        let d = &gpu.device;
        let mut list =
            vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(modifiers);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image = unsafe {
            d.create_image(
                &vk::ImageCreateInfo::default()
                    .image_type(vk::ImageType::TYPE_2D)
                    .format(FORMAT)
                    .extent(vk::Extent3D {
                        width,
                        height,
                        depth: 1,
                    })
                    .mip_levels(1)
                    .array_layers(1)
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                    .usage(vk::ImageUsageFlags::COLOR_ATTACHMENT)
                    .sharing_mode(vk::SharingMode::EXCLUSIVE)
                    .push_next(&mut list)
                    .push_next(&mut external),
                None,
            )
        }
        .map_err(crate::Error::vk("vkCreateImage"))?;
        // What is made from here on is let go of with the image if a later
        // step fails.
        let mut made = Partial {
            gpu,
            image,
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
        };
        let req = unsafe { d.get_image_memory_requirements(image) };
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut exported = vk::ExportMemoryAllocateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        made.memory =
            unsafe {
                d.allocate_memory(
                    &vk::MemoryAllocateInfo::default()
                        .allocation_size(req.size)
                        .memory_type_index(gpu.memory_type(
                            req.memory_type_bits,
                            vk::MemoryPropertyFlags::DEVICE_LOCAL,
                        )?)
                        .push_next(&mut dedicated)
                        .push_next(&mut exported),
                    None,
                )
            }
            .map_err(crate::Error::vk("vkAllocateMemory"))?;
        unsafe { d.bind_image_memory(image, made.memory, 0) }?;
        let fd = unsafe {
            export.memory_fd.get_memory_fd(
                &vk::MemoryGetFdInfoKHR::default()
                    .memory(made.memory)
                    .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT),
            )
        }
        .map_err(crate::Error::vk("vkGetMemoryFdKHR"))?;
        // SAFETY: the driver made it for us.
        let dmabuf = unsafe { OwnedFd::from_raw_fd(fd) };
        let mut props = vk::ImageDrmFormatModifierPropertiesEXT::default();
        unsafe {
            export
                .modifiers
                .get_image_drm_format_modifier_properties(image, &mut props)
        }
        .map_err(crate::Error::vk("vkGetImageDrmFormatModifierPropertiesEXT"))?;
        let layout = unsafe {
            d.get_image_subresource_layout(
                image,
                vk::ImageSubresource::default()
                    .aspect_mask(vk::ImageAspectFlags::MEMORY_PLANE_0_EXT),
            )
        };
        made.view = unsafe {
            d.create_image_view(
                &vk::ImageViewCreateInfo::default()
                    .image(image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(FORMAT)
                    .subresource_range(super::color_range()),
                None,
            )
        }?;
        let timeline = Timeline::new(&export.card)
            .map_err(crate::Error::io("making a timeline on the GPU"))?;
        let exported = timeline
            .export()
            .map_err(crate::Error::io("exporting a timeline"))?;
        use rustix::event::{EventfdFlags, eventfd};
        let released = eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)
            .map_err(|e| crate::Error::io("making an eventfd")(e.into()))?;
        let (image, memory, view) = made.keep();
        log::debug!(
            "a {width}x{height} buffer, modifier {:#x}",
            props.drm_format_modifier
        );
        Ok(Self {
            image,
            memory,
            view,
            dmabuf,
            modifier: props.drm_format_modifier,
            offset: layout.offset as u32,
            stride: layout.row_pitch as u32,
            timeline,
            exported,
            next: 1,
            released,
            busy: Cell::new(false),
        })
    }

    fn destroy(self, gpu: &Gpu) {
        unsafe {
            gpu.device.destroy_image_view(self.view, None);
            gpu.device.destroy_image(self.image, None);
            gpu.device.free_memory(self.memory, None);
        }
    }
}

/// A buffer's Vulkan objects while it is being made, destroyed if it is
/// not finished.
struct Partial<'a> {
    gpu: &'a Gpu,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl Partial<'_> {
    fn keep(self) -> (vk::Image, vk::DeviceMemory, vk::ImageView) {
        let kept = (self.image, self.memory, self.view);
        std::mem::forget(self);
        kept
    }
}

impl Drop for Partial<'_> {
    fn drop(&mut self) {
        let d = &self.gpu.device;
        unsafe {
            if self.view != vk::ImageView::null() {
                d.destroy_image_view(self.view, None);
            }
            d.destroy_image(self.image, None);
            if self.memory != vk::DeviceMemory::null() {
                d.free_memory(self.memory, None);
            }
        }
    }
}

const INITIAL_INSTANCES: u64 = 1024;
/// Bytes: a hundred or so parts, three vec4 each.
const INITIAL_PARTS: u64 = 4096;
const INITIAL_STAGING: u64 = 256 * 1024;

impl Frame {
    pub(super) fn new(gpu: &Gpu, renderer: &Renderer) -> crate::Result<Self> {
        let d = &gpu.device;
        unsafe {
            let pool = d.create_command_pool(
                &vk::CommandPoolCreateInfo::default()
                    .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
                    .queue_family_index(gpu.queue_family),
                None,
            )?;
            let (set_pool, set) = renderer.allocate_set(gpu)?;
            let cmd = d.allocate_command_buffers(
                &vk::CommandBufferAllocateInfo::default()
                    .command_pool(pool)
                    .level(vk::CommandBufferLevel::PRIMARY)
                    .command_buffer_count(1),
            )?[0];
            Ok(Self {
                pool,
                cmd,
                fence: d.create_fence(
                    &vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED),
                    None,
                )?,
                instances: gpu.host_buffer(
                    INITIAL_INSTANCES * std::mem::size_of::<Instance>() as u64,
                    vk::BufferUsageFlags::STORAGE_BUFFER,
                )?,
                parts: gpu.host_buffer(INITIAL_PARTS, vk::BufferUsageFlags::STORAGE_BUFFER)?,
                staging: gpu.host_buffer(INITIAL_STAGING, vk::BufferUsageFlags::TRANSFER_SRC)?,
                set,
                set_pool,
            })
        }
    }

    /// Grows the buffers to hold this frame's instances, the parts of its shapes and `staging`
    /// bytes of uploads. The frame's fence has been waited on, so nothing
    /// uses them.
    pub fn reserve(
        &mut self,
        gpu: &Gpu,
        instances: &[Instance],
        parts: &[[f32; 4]],
        staging: u64,
    ) -> crate::Result<()> {
        let need = std::mem::size_of_val(parts) as u64;
        if need > self.parts.size {
            let size = need.next_power_of_two();
            let new = gpu.host_buffer(size, vk::BufferUsageFlags::STORAGE_BUFFER)?;
            std::mem::replace(&mut self.parts, new).destroy(gpu);
        }
        let need = std::mem::size_of_val(instances) as u64;
        if need > self.instances.size {
            let size = need.next_power_of_two();
            let new = gpu.host_buffer(size, vk::BufferUsageFlags::STORAGE_BUFFER)?;
            std::mem::replace(&mut self.instances, new).destroy(gpu);
        }
        if staging > self.staging.size {
            let size = staging.next_power_of_two();
            let new = gpu.host_buffer(size, vk::BufferUsageFlags::TRANSFER_SRC)?;
            std::mem::replace(&mut self.staging, new).destroy(gpu);
        }
        Ok(())
    }

    pub(super) fn destroy(self, gpu: &Gpu, renderer: &Renderer) {
        let d = &gpu.device;
        unsafe {
            d.destroy_command_pool(self.pool, None);
            d.destroy_fence(self.fence, None);
        }
        self.instances.destroy(gpu);
        self.parts.destroy(gpu);
        self.staging.destroy(gpu);
        renderer.free_set(gpu, (self.set_pool, self.set));
    }
}
