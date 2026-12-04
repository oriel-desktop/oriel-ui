//! DRM sync objects, which say when a window's buffer is drawn and when
//! the compositor is done with it (linux-drm-syncobj-v1). They live on a
//! DRM device, the render node of the device that draws, and are made,
//! moved between and waited on with the kernel's ioctls, which nothing
//! among the dependencies wraps: this is the one place they are called.
//!
//! Each buffer has a timeline of its own. A use of it takes two points:
//! one the GPU reaches once the frame is drawn (the sync file Vulkan
//! gives for its submission, moved onto the point), and the next, which
//! the compositor reaches once it no longer reads it. Since the buffer is
//! drawn into again only after that, the points of one timeline are
//! always added in order, which a timeline of the whole surface, with
//! the compositor's points for one buffer coming after ours for the
//! next, would not be.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::rc::Rc;

use rustix::ioctl::{Updater, ioctl, opcode};

/// The render node the timelines are on.
pub struct Card(OwnedFd);

impl Card {
    /// The render node whose device number is `major`:`minor`.
    pub fn open(major: u32, minor: u32) -> crate::Result<Rc<Self>> {
        let wanted = rustix::fs::makedev(major, minor);
        let dir = std::fs::read_dir("/dev/dri").map_err(crate::Error::io("reading /dev/dri"))?;
        for entry in dir.flatten() {
            let path = entry.path();
            let Ok(stat) = rustix::fs::stat(&path) else {
                continue;
            };
            if stat.st_rdev != wanted {
                continue;
            }
            use rustix::fs::{Mode, OFlags};
            let fd = rustix::fs::open(&path, OFlags::RDWR | OFlags::CLOEXEC, Mode::empty())
                .map_err(|e| crate::Error::io("opening the GPU's render node")(e.into()))?;
            return Ok(Rc::new(Self(fd)));
        }
        Err(crate::Error::missing(format!(
            "the GPU's render node ({major}:{minor}) is not in /dev/dri"
        )))
    }

    fn create(&self) -> io::Result<u32> {
        let mut create = Create::default();
        call::<{ opcode::read_write::<Create>(b'd', 0xBF) }, _>(self, &mut create)?;
        Ok(create.handle)
    }

    fn destroy(&self, handle: u32) {
        let mut destroy = [handle, 0];
        let _ = call::<{ opcode::read_write::<[u32; 2]>(b'd', 0xC0) }, _>(self, &mut destroy);
    }
}

/// `struct drm_syncobj_create`.
#[repr(C)]
#[derive(Default)]
struct Create {
    handle: u32,
    flags: u32,
}

/// `struct drm_syncobj_handle` as it was before it had a point, which the
/// kernel reads as none.
#[repr(C)]
#[derive(Default)]
struct Handle {
    handle: u32,
    flags: u32,
    fd: i32,
    pad: u32,
}

/// `struct drm_syncobj_transfer`.
#[repr(C)]
#[derive(Default)]
struct Transfer {
    src_handle: u32,
    dst_handle: u32,
    src_point: u64,
    dst_point: u64,
    flags: u32,
    pad: u32,
}

/// `struct drm_syncobj_timeline_array`.
#[repr(C)]
#[derive(Default)]
struct TimelineArray {
    handles: u64,
    points: u64,
    count_handles: u32,
    flags: u32,
}

/// `struct drm_syncobj_eventfd`.
#[repr(C)]
#[derive(Default)]
struct Eventfd {
    handle: u32,
    flags: u32,
    point: u64,
    fd: i32,
    pad: u32,
}

const FD_TO_HANDLE: rustix::ioctl::Opcode = opcode::read_write::<Handle>(b'd', 0xC2);
const IMPORT_SYNC_FILE: u32 = 1;

/// One DRM ioctl, `OP`, with `value` the struct it reads and writes.
fn call<const OP: rustix::ioctl::Opcode, T>(card: &Card, value: &mut T) -> io::Result<()> {
    // SAFETY: every caller gives the opcode of the struct it passes, whose
    // layout is the kernel's.
    unsafe { ioctl(&card.0, Updater::<OP, T>::new(value)) }.map_err(io::Error::from)
}

/// A timeline syncobj, destroyed with it.
pub struct Timeline {
    card: Rc<Card>,
    handle: u32,
}

impl Timeline {
    pub fn new(card: &Rc<Card>) -> io::Result<Self> {
        Ok(Self {
            handle: card.create()?,
            card: card.clone(),
        })
    }

    /// A file that is the timeline, for the compositor to import.
    pub fn export(&self) -> io::Result<OwnedFd> {
        let mut request = Handle {
            handle: self.handle,
            fd: -1,
            ..Default::default()
        };
        call::<{ opcode::read_write::<Handle>(b'd', 0xC1) }, _>(&self.card, &mut request)?;
        // SAFETY: the kernel made it for us.
        Ok(unsafe { OwnedFd::from_raw_fd(request.fd) })
    }

    /// Has `point` reached once `fence`, a sync file, signals. The file
    /// goes into a syncobj of its own first, which the kernel only does
    /// into one that is there already, and is moved from there to the point.
    pub fn reach_after(&self, point: u64, fence: BorrowedFd<'_>) -> io::Result<()> {
        let carrier = self.card.create()?;
        let mut import = Handle {
            handle: carrier,
            flags: IMPORT_SYNC_FILE,
            fd: fence.as_raw_fd(),
            pad: 0,
        };
        let moved = call::<FD_TO_HANDLE, _>(&self.card, &mut import).and_then(|()| {
            let mut transfer = Transfer {
                src_handle: carrier,
                dst_handle: self.handle,
                dst_point: point,
                ..Default::default()
            };
            call::<{ opcode::read_write::<Transfer>(b'd', 0xCC) }, _>(&self.card, &mut transfer)
        });
        self.card.destroy(carrier);
        moved
    }

    /// Reaches `point` now, for a frame whose drawing was over before its
    /// sync file could be had.
    pub fn reach(&self, point: u64) -> io::Result<()> {
        let mut request = TimelineArray {
            handles: &self.handle as *const u32 as u64,
            points: &point as *const u64 as u64,
            count_handles: 1,
            flags: 0,
        };
        call::<{ opcode::read_write::<TimelineArray>(b'd', 0xCD) }, _>(&self.card, &mut request)
    }

    /// Has the kernel write to `eventfd` once `point` is reached, even if
    /// nothing has said yet what reaches it.
    pub fn notify(&self, point: u64, eventfd: BorrowedFd<'_>) -> io::Result<()> {
        let mut request = Eventfd {
            handle: self.handle,
            point,
            fd: eventfd.as_fd().as_raw_fd(),
            ..Default::default()
        };
        call::<{ opcode::read_write::<Eventfd>(b'd', 0xCF) }, _>(&self.card, &mut request)
    }
}

impl Drop for Timeline {
    fn drop(&mut self) {
        self.card.destroy(self.handle);
    }
}
