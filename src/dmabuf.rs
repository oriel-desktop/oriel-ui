//! Pictures on the GPU that are handed between the library and something
//! else as dmabufs: what an `ExternalTexture` can be given besides pixels
//! from the CPU.
//!
//! What the device can make and take is `gpu()`, followed: it changes
//! when the device is made again after it was lost, and everything made
//! on the one before must be made again. `alloc_dmabuf` makes an image to
//! export (a compositor's capture of a window draws into it, so nothing is
//! copied on this side) and `import_dmabuf` takes one another made, once
//! however often it is shown; either is a `DmabufImage`, which
//! `ExternalTexture::show` shows and whose `idle` says when it may be
//! written again.
//!
//! Only plain data crosses here (fourccs, modifiers, file descriptors), so
//! a program is not bound to the Vulkan the library uses.

use std::cell::{OnceCell, RefCell};
use std::os::fd::OwnedFd;
use std::rc::{Rc, Weak};

use crate::gpu::{self, Gpu, Lent};
use crate::reactive::{Memo, Scope, Signal, memo, signal};

/// DRM's names of the two formats taken: four bytes a pixel, blue first in
/// memory, the last alpha (premultiplied), or not looked at.
pub use crate::gpu::{ARGB8888, DmabufFormat, XRGB8888};

/// A picture in GPU memory, as a file descriptor for each plane.
#[derive(Debug)]
pub struct Dmabuf {
    /// In pixels.
    pub size: (u32, u32),
    /// What its pixels are, as DRM names them (`ARGB8888`…).
    pub fourcc: u32,
    /// How they are laid out in memory, as DRM names it.
    pub modifier: u64,
    pub planes: Vec<Plane>,
}

/// One plane of a dmabuf: where in which buffer it is.
#[derive(Debug)]
pub struct Plane {
    pub fd: OwnedFd,
    /// Bytes from the start of the buffer.
    pub offset: u32,
    /// Bytes from one row to the next.
    pub stride: u32,
}

/// What the device draws with can make and take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GpuInfo {
    /// Its render node, as a `dev_t`: what another (a compositor saying
    /// which device its dmabufs are on) is compared with, since a dmabuf
    /// is not taken from another device.
    pub device: u64,
    /// The formats `alloc_dmabuf` can make, each with its modifiers.
    pub formats: Vec<DmabufFormat>,
    /// Which device this is, counted up each time one is made: what was
    /// made on another is made again.
    pub generation: u64,
}

thread_local! {
    /// The device the thread's windows (or pictures) are drawn with now.
    static DEVICE: RefCell<Weak<Gpu>> = const { RefCell::new(Weak::new()) };
    /// What `gpu()` says, made in the thread's own scope when first asked.
    static INFO: OnceCell<Signal<Option<GpuInfo>>> = const { OnceCell::new() };
}

fn info() -> Signal<Option<GpuInfo>> {
    INFO.with(|i| *i.get_or_init(|| Scope::root().run(|| signal(None))))
}

/// What the device the thread draws with can make and take, followed;
/// `None` while there is none, or it cannot give or take dmabufs (a
/// device with no render node, or none of what that needs, as llvmpipe).
pub fn gpu() -> Option<GpuInfo> {
    info().get()
}

/// The device dmabufs are made on and taken by, now: the one the thread
/// draws with, told by whoever made it (`App`, `Offscreen`).
pub(crate) fn device() -> crate::Result<Rc<Gpu>> {
    DEVICE
        .with(|d| d.borrow().upgrade())
        .ok_or_else(|| crate::Error::missing("there is no GPU drawing on this thread"))
}

/// The thread draws with `gpu` from now on, or with none.
pub(crate) fn set_device(gpu: Option<&Rc<Gpu>>) {
    DEVICE.with(|d| *d.borrow_mut() = gpu.map(Rc::downgrade).unwrap_or_default());
    let now = gpu.and_then(|g| {
        let device = g.render_node?;
        let formats = gpu::formats(g);
        (!formats.is_empty()).then_some((device, formats))
    });
    let info = info();
    let generation = info.with_untracked(|i| i.as_ref().map_or(0, |i| i.generation)) + 1;
    info.set(now.map(|(device, formats)| GpuInfo {
        device,
        formats,
        generation,
    }));
}

/// An image on the library's device that something else draws into and an
/// `ExternalTexture` shows (`show`): one made here (`alloc_dmabuf`) or one
/// another made, taken (`import_dmabuf`). It stays as long as this does
/// and as long as a texture shows it or a frame in flight may. Not
/// `Clone`: one owner says when it is written.
pub struct DmabufImage {
    pub(crate) lent: Rc<Lent>,
    idle: Signal<bool>,
}

impl std::fmt::Debug for DmabufImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "DmabufImage({}x{}, modifier {:#x})",
            self.lent.size.0, self.lent.size.1, self.lent.modifier
        )
    }
}

/// An image `size` big, of the first of `formats` (each with the
/// modifiers whoever draws into it can write, best first) the device can
/// make, sample and export with one of those modifiers. Made in the scope
/// it is called in, for `idle`. An error where there is no device that
/// gives dmabufs, or none of `formats` can be made.
pub fn alloc_dmabuf(size: (u32, u32), formats: &[DmabufFormat]) -> crate::Result<DmabufImage> {
    let gpu = device()?;
    let idle = signal(true);
    let lent = Lent::alloc(&gpu, size, formats, idle)?;
    Ok(DmabufImage {
        lent: Rc::new(lent),
        idle,
    })
}

/// The dmabuf another made (`buf`: one plane, ARGB8888 or XRGB8888,
/// premultiplied sRGB), taken to be shown: imported once, here, and shown
/// as often as its maker has drawn into it again. Made in the scope it is
/// called in, for `idle`. An error where there is no device that takes
/// dmabufs, or it does not take this one.
pub fn import_dmabuf(buf: Dmabuf) -> crate::Result<DmabufImage> {
    let gpu = device()?;
    let Dmabuf {
        size,
        fourcc,
        modifier,
        mut planes,
    } = buf;
    if planes.len() != 1 {
        return Err(crate::Error::missing(
            "a dmabuf taken as a texture has one plane",
        ));
    }
    let Plane { fd, offset, stride } = planes.remove(0);
    let idle = signal(true);
    let lent = Lent::import(&gpu, size, fourcc, modifier, fd, offset, stride, idle)?;
    Ok(DmabufImage {
        lent: Rc::new(lent),
        idle,
    })
}

impl DmabufImage {
    /// The image as a dmabuf, for whatever draws into it (as a
    /// `wl_buffer`): its one plane's descriptor is a duplicate of the one
    /// kept, so each call gives one of its own.
    pub fn dmabuf(&self) -> std::io::Result<Dmabuf> {
        let lent = &self.lent;
        let fd = self.lent.dmabuf();
        Ok(Dmabuf {
            size: lent.size,
            fourcc: lent.fourcc,
            modifier: lent.modifier,
            planes: vec![Plane {
                fd: fd.try_clone_to_owned()?,
                offset: lent.offset,
                stride: lent.stride,
            }],
        })
    }

    /// In pixels.
    pub fn size(&self) -> (u32, u32) {
        self.lent.size
    }

    /// Whether nothing shows it or may still sample it, followed: only
    /// then may something write it again. It is false from `show` until
    /// the texture is given something else and the frames that drew it
    /// are done, which wakes the loop to tell it: two, shown in turn, are
    /// enough, each written while the other shows.
    pub fn idle(&self) -> Memo<bool> {
        let idle = self.idle;
        memo(move || idle.try_with(|i| *i).unwrap_or(true))
    }
}
