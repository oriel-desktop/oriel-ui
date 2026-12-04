//! Images that textures are lent rather than own: dmabufs, either made
//! here and exported for something else to draw into (a compositor's
//! capture of a window), or imported from what something else made. Once
//! made, the two are shown and waited for alike.
//!
//! Each is an image with a DRM format modifier, one plane, sampled as an
//! image's texture is (UNORM, premultiplied sRGB, which the shader decodes)
//! but with no mipmaps. Something else writes it while it is not ours: the
//! renderer takes it over from the "foreign" queue family before it first
//! samples it and gives it back once no slot shows it (`acquired`, `bound`),
//! as the window's buffers are given (`target.rs`).
//!
//! What may still be using one is told by `Held`, a count of the places
//! that show it or may: the texture it was given to, a slot of the
//! renderer, a lot of retired textures waiting on their fence. When the
//! last of those goes it is idle, and something else may write it again:
//! the renderer gives the loop something to wait on for such a lot
//! (`Renderer::waits`), so that is told when the GPU is done and not when
//! the next frame happens to be drawn.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};
use std::rc::{Rc, Weak};

use ash::vk;

use super::Gpu;
use crate::reactive::Signal;

/// What pixels are, as DRM names them: four bytes, blue first in memory,
/// with alpha or with a byte that is not looked at.
pub const ARGB8888: u32 = u32::from_le_bytes(*b"AR24");
pub const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");

/// A format a dmabuf can be of: what its pixels are, with the ways they
/// may be laid out in memory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DmabufFormat {
    /// What the pixels are, as DRM names them (`ARGB8888`…).
    pub fourcc: u32,
    /// DRM's modifiers, best first where the order says anything.
    pub modifiers: Vec<u64>,
}

impl DmabufFormat {
    pub fn new(fourcc: u32, modifiers: impl Into<Vec<u64>>) -> Self {
        Self {
            fourcc,
            modifiers: modifiers.into(),
        }
    }
}

/// What both are as Vulkan reads them; the shader turns sRGB into linear
/// light itself, as it does for every image.
const FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;

/// What an image lent to the renderer is made of.
pub struct Lent {
    /// The device it is on, kept as long as it is.
    gpu: Rc<Gpu>,
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    pub view: vk::ImageView,
    pub size: (u32, u32),
    pub fourcc: u32,
    pub modifier: u64,
    pub offset: u32,
    pub stride: u32,
    /// The dmabuf: the one exported, or the one it was imported from.
    dmabuf: OwnedFd,
    /// Where it is told when nothing holds it any more.
    idle: Signal<bool>,
    /// How many `Held`s there are of it.
    holders: Cell<u32>,
    /// How many of the renderer's slots show it.
    pub bound: Cell<u32>,
    /// The renderer has taken it from the foreign queue family and not
    /// given it back.
    pub acquired: Cell<bool>,
}

impl Lent {
    /// An image `size` big made to be exported, as the first of `formats`
    /// (each with the modifiers whoever draws into it can write) this
    /// device can sample and export with one of them.
    pub fn alloc(
        gpu: &Rc<Gpu>,
        size: (u32, u32),
        formats: &[DmabufFormat],
        idle: Signal<bool>,
    ) -> crate::Result<Self> {
        let export = gpu.export.as_ref().ok_or_else(no_export)?;
        let usable = self::formats(gpu);
        let (fourcc, modifiers) = formats
            .iter()
            .find_map(|asked| {
                let ours = usable.iter().find(|f| f.fourcc == asked.fourcc)?;
                let both: Vec<u64> = asked
                    .modifiers
                    .iter()
                    .copied()
                    .filter(|m| ours.modifiers.contains(m))
                    .collect();
                (!both.is_empty()).then_some((asked.fourcc, both))
            })
            .ok_or_else(|| {
                crate::Error::missing("the GPU can make none of the formats asked for as a dmabuf")
            })?;
        let d = &gpu.device;
        let mut list =
            vk::ImageDrmFormatModifierListCreateInfoEXT::default().drm_format_modifiers(&modifiers);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image = unsafe {
            d.create_image(
                &image_info(size)
                    .push_next(&mut list)
                    .push_next(&mut external),
                None,
            )
        }
        .map_err(crate::Error::vk("vkCreateImage"))?;
        let mut made = Made::new(gpu, image);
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
        made.view = view(gpu, image, fourcc)?;
        log::debug!(
            "a {}x{} dmabuf to draw into, modifier {:#x}",
            size.0,
            size.1,
            props.drm_format_modifier
        );
        Ok(made.lent(Lent {
            gpu: gpu.clone(),
            image,
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            size,
            fourcc,
            modifier: props.drm_format_modifier,
            offset: layout.offset as u32,
            stride: layout.row_pitch as u32,
            dmabuf,
            idle,
            holders: Cell::new(0),
            bound: Cell::new(0),
            acquired: Cell::new(false),
        }))
    }

    /// The dmabuf `fd` (one plane, `offset` and `stride` into it) of
    /// `fourcc` with `modifier`, `size` big, imported; `fd` is kept.
    #[allow(clippy::too_many_arguments)]
    pub fn import(
        gpu: &Rc<Gpu>,
        size: (u32, u32),
        fourcc: u32,
        modifier: u64,
        fd: OwnedFd,
        offset: u32,
        stride: u32,
        idle: Signal<bool>,
    ) -> crate::Result<Self> {
        let export = gpu.export.as_ref().ok_or_else(no_export)?;
        if fourcc != ARGB8888 && fourcc != XRGB8888 {
            return Err(crate::Error::missing(
                "a dmabuf taken as a texture is ARGB8888 or XRGB8888",
            ));
        }
        let d = &gpu.device;
        let planes = [vk::SubresourceLayout {
            offset: offset as u64,
            row_pitch: stride as u64,
            ..Default::default()
        }];
        let mut explicit = vk::ImageDrmFormatModifierExplicitCreateInfoEXT::default()
            .drm_format_modifier(modifier)
            .plane_layouts(&planes);
        let mut external = vk::ExternalMemoryImageCreateInfo::default()
            .handle_types(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let image = unsafe {
            d.create_image(
                &image_info(size)
                    .push_next(&mut explicit)
                    .push_next(&mut external),
                None,
            )
        }
        .map_err(crate::Error::vk("vkCreateImage"))?;
        let mut made = Made::new(gpu, image);
        let mut fd_props = vk::MemoryFdPropertiesKHR::default();
        unsafe {
            export.memory_fd.get_memory_fd_properties(
                vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT,
                fd.as_raw_fd(),
                &mut fd_props,
            )
        }
        .map_err(crate::Error::vk("vkGetMemoryFdPropertiesKHR"))?;
        let req = unsafe { d.get_image_memory_requirements(image) };
        let bits = req.memory_type_bits & fd_props.memory_type_bits;
        let memory_type = gpu.memory_type(bits, vk::MemoryPropertyFlags::empty())?;
        // Vulkan takes this one on success; on failure it is ours to close.
        let own = fd
            .try_clone()
            .map_err(crate::Error::io("taking a dmabuf"))?
            .into_raw_fd();
        let mut dedicated = vk::MemoryDedicatedAllocateInfo::default().image(image);
        let mut import = vk::ImportMemoryFdInfoKHR::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT)
            .fd(own);
        made.memory = unsafe {
            d.allocate_memory(
                &vk::MemoryAllocateInfo::default()
                    .allocation_size(req.size)
                    .memory_type_index(memory_type)
                    .push_next(&mut dedicated)
                    .push_next(&mut import),
                None,
            )
        }
        .map_err(|e| {
            // SAFETY: not taken, so still ours.
            drop(unsafe { OwnedFd::from_raw_fd(own) });
            crate::Error::vk("vkAllocateMemory")(e)
        })?;
        unsafe { d.bind_image_memory(image, made.memory, 0) }?;
        made.view = view(gpu, image, fourcc)?;
        Ok(made.lent(Lent {
            gpu: gpu.clone(),
            image,
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
            size,
            fourcc,
            modifier,
            offset,
            stride,
            dmabuf: fd,
            idle,
            holders: Cell::new(0),
            bound: Cell::new(0),
            acquired: Cell::new(false),
        }))
    }

    /// Whether it is on `gpu`: one of a device since lost is not shown.
    pub fn on(&self, gpu: &Gpu) -> bool {
        std::ptr::eq(Rc::as_ptr(&self.gpu), gpu)
    }

    /// Its dmabuf.
    pub fn dmabuf(&self) -> BorrowedFd<'_> {
        use std::os::fd::AsFd;
        self.dmabuf.as_fd()
    }
}

impl Drop for Lent {
    fn drop(&mut self) {
        let d = &self.gpu.device;
        unsafe {
            d.destroy_image_view(self.view, None);
            d.destroy_image(self.image, None);
            d.free_memory(self.memory, None);
        }
    }
}

/// One of the places that show a lent image or may still: while there is
/// one, it is not idle.
pub struct Held(Rc<Lent>);

thread_local! {
    /// Lent images whose last `Held` went, to be told they are idle by
    /// `tell_idle`: a `Held` goes where a signal cannot be set (as a
    /// signal's old value is dropped, or a scope is disposed of).
    static GONE: RefCell<Vec<Weak<Lent>>> = const { RefCell::new(Vec::new()) };
}

impl Held {
    /// Holds `lent`; one that was idle is told at once that it is not.
    /// Called only where a signal can be set.
    pub fn new(lent: Rc<Lent>) -> Self {
        let n = lent.holders.get();
        lent.holders.set(n + 1);
        if n == 0 {
            lent.idle.set_if_changed(false);
        }
        Held(lent)
    }

    pub fn lent(&self) -> &Rc<Lent> {
        &self.0
    }
}

impl Clone for Held {
    fn clone(&self) -> Self {
        self.0.holders.set(self.0.holders.get() + 1);
        Held(self.0.clone())
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let n = self.0.holders.get() - 1;
        self.0.holders.set(n);
        // As the thread ends, nobody is left to tell.
        if n == 0 {
            let _ = GONE.try_with(|g| g.borrow_mut().push(Rc::downgrade(&self.0)));
        }
    }
}

/// Tells the lent images nothing holds any more that they are idle. The
/// loop calls it each pass, before it flushes, after the renderer has let
/// go of what the GPU is done with (`Renderer::reap`).
pub fn tell_idle() {
    let gone = GONE.with(|g| std::mem::take(&mut *g.borrow_mut()));
    for lent in gone.iter().filter_map(Weak::upgrade) {
        if lent.holders.get() == 0 {
            lent.idle.set_if_changed(true);
        }
    }
}

/// Whether a lent image waits to be told it is idle: the loop then goes
/// round again rather than wait for something to happen.
pub fn idle_untold() -> bool {
    GONE.with(|g| !g.borrow().is_empty())
}

/// The formats this device can make, sample and export a dmabuf of, each
/// with its modifiers, one plane each; none where it cannot export.
pub fn formats(gpu: &Gpu) -> Vec<DmabufFormat> {
    if gpu.export.is_none() {
        return Vec::new();
    }
    let mut list = vk::DrmFormatModifierPropertiesListEXT::default();
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    unsafe {
        gpu.instance
            .get_physical_device_format_properties2(gpu.pdev, FORMAT, &mut props)
    };
    let mut all = vec![
        vk::DrmFormatModifierPropertiesEXT::default();
        list.drm_format_modifier_count as usize
    ];
    let mut list =
        vk::DrmFormatModifierPropertiesListEXT::default().drm_format_modifier_properties(&mut all);
    let mut props = vk::FormatProperties2::default().push_next(&mut list);
    unsafe {
        gpu.instance
            .get_physical_device_format_properties2(gpu.pdev, FORMAT, &mut props)
    };
    let sampled =
        vk::FormatFeatureFlags::SAMPLED_IMAGE | vk::FormatFeatureFlags::SAMPLED_IMAGE_FILTER_LINEAR;
    let modifiers: Vec<u64> = all
        .iter()
        .filter(|m| {
            m.drm_format_modifier_plane_count == 1
                && m.drm_format_modifier_tiling_features.contains(sampled)
                && exportable(gpu, m.drm_format_modifier)
        })
        .map(|m| m.drm_format_modifier)
        .collect();
    if modifiers.is_empty() {
        return Vec::new();
    }
    vec![
        DmabufFormat::new(ARGB8888, modifiers.clone()),
        DmabufFormat::new(XRGB8888, modifiers),
    ]
}

/// Whether a sampled image with `modifier` can be made and exported.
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
        .usage(vk::ImageUsageFlags::SAMPLED)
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

fn no_export() -> crate::Error {
    crate::Error::missing("the GPU cannot take or give dmabufs")
}

fn image_info<'a>((width, height): (u32, u32)) -> vk::ImageCreateInfo<'a> {
    vk::ImageCreateInfo::default()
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
        .usage(vk::ImageUsageFlags::SAMPLED)
        .sharing_mode(vk::SharingMode::EXCLUSIVE)
}

/// The view the shader samples: XRGB8888's fourth byte is not alpha, so
/// it reads as opaque.
fn view(gpu: &Gpu, image: vk::Image, fourcc: u32) -> crate::Result<vk::ImageView> {
    let a = match fourcc {
        XRGB8888 => vk::ComponentSwizzle::ONE,
        _ => vk::ComponentSwizzle::IDENTITY,
    };
    unsafe {
        gpu.device.create_image_view(
            &vk::ImageViewCreateInfo::default()
                .image(image)
                .view_type(vk::ImageViewType::TYPE_2D)
                .format(FORMAT)
                .components(vk::ComponentMapping {
                    a,
                    ..Default::default()
                })
                .subresource_range(super::color_range()),
            None,
        )
    }
    .map_err(crate::Error::vk("vkCreateImageView"))
}

/// An image's Vulkan objects while it is being made, destroyed if it is
/// not finished.
struct Made<'a> {
    gpu: &'a Gpu,
    image: vk::Image,
    memory: vk::DeviceMemory,
    view: vk::ImageView,
}

impl<'a> Made<'a> {
    fn new(gpu: &'a Gpu, image: vk::Image) -> Self {
        Self {
            gpu,
            image,
            memory: vk::DeviceMemory::null(),
            view: vk::ImageView::null(),
        }
    }

    /// Finished: `lent` takes its memory and view.
    fn lent(self, mut lent: Lent) -> Lent {
        lent.memory = self.memory;
        lent.view = self.view;
        std::mem::forget(self);
        lent
    }
}

impl Drop for Made<'_> {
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
