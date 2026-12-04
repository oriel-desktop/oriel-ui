//! Pictures handed to the compositor: the buffers a window is drawn into
//! (`gpu/target.rs`) as `wl_buffer`s made from their dmabufs
//! (linux-dmabuf), each with its timeline (linux-drm-syncobj-v1), attached
//! and committed here, so that the commit is the library's own. A buffer
//! may be bigger than what was drawn into it, which is at its top left:
//! the viewport says that part shows (`wp_viewport.set_source`).
//!
//! What the compositor reads is asked once, from linux-dmabuf's default
//! feedback: its device, which the GPU is chosen by, and the modifiers it
//! takes for ARGB8888. oriel gives the format table as a memfd, which is
//! read rather than mapped.

use std::os::fd::OwnedFd;

use protocols::linux_dmabuf::client::{
    self as linux_dmabuf, zwp_linux_buffer_params_v1, zwp_linux_dmabuf_feedback_v1,
};
use protocols::linux_drm_syncobj_v1::client::wp_linux_drm_syncobj_timeline_v1;
use protocols::wayland::client::wl_buffer;

use super::{State, WindowId};
use crate::gpu::{FOURCC as ARGB8888, Handoff};

/// What the compositor said it reads.
#[derive(Default)]
pub struct Feedback {
    /// The format table: a format and a modifier each.
    table: Vec<(u32, u64)>,
    /// The device it draws with, as a `dev_t`.
    pub main_device: Option<u64>,
    /// The modifiers it takes for ARGB8888, best first.
    pub modifiers: Vec<u64>,
    /// Those of the tranches so far, until `done` says they are all.
    pending: Vec<u64>,
}

/// A window's buffers as the compositor knows them.
#[derive(Default)]
pub struct Buffers {
    /// Of which making of the target's buffers they are.
    generation: u32,
    /// The part of them the compositor was last told shows, which holds
    /// until it is told another, whatever buffers it is shown from.
    shown: Option<(u32, u32)>,
    /// By the target's index of the buffer.
    made: Vec<
        Option<(
            wl_buffer::WlBuffer,
            wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1,
        )>,
    >,
}

impl Buffers {
    pub fn destroy(&mut self) {
        for (buffer, timeline) in self.made.drain(..).flatten() {
            buffer.destroy();
            timeline.destroy();
        }
    }
}

impl State {
    /// Attaches the buffer `h` says and commits it, to be read once its
    /// acquire point is reached, and let go of at its release point.
    pub(super) fn present(&mut self, id: WindowId, h: &Handoff) {
        let Some((_, w)) = self.windows.iter_mut().find(|(w, _)| *w == id) else {
            return;
        };
        let buffers = &mut w.buffers;
        if buffers.generation != h.generation {
            buffers.destroy();
            buffers.generation = h.generation;
        }
        if buffers.made.len() <= h.index {
            buffers.made.resize_with(h.index + 1, || None);
        }
        let (buffer, timeline) = buffers.made[h.index].get_or_insert_with(|| {
            let params = self.dmabuf.create_params();
            params.add(
                h.dmabuf,
                0,
                h.offset,
                h.stride,
                (h.modifier >> 32) as u32,
                h.modifier as u32,
            );
            let buffer = params.create_immed(
                h.size.0 as i32,
                h.size.1 as i32,
                h.fourcc,
                zwp_linux_buffer_params_v1::Flags(0),
            );
            params.destroy();
            (buffer, self.syncobjs.import_timeline(h.timeline))
        });
        if let Some(v) = &w.viewport
            && buffers.shown != Some(h.drawn)
        {
            let px = |n: u32| wire::Fixed::from_int(n as i32);
            v.set_source(px(0), px(0), px(h.drawn.0), px(h.drawn.1));
            buffers.shown = Some(h.drawn);
        }
        let point = |p: u64| ((p >> 32) as u32, p as u32);
        let (hi, lo) = point(h.acquire);
        w.syncobj.set_acquire_point(timeline, hi, lo);
        let (hi, lo) = point(h.release);
        w.syncobj.set_release_point(timeline, hi, lo);
        w.surface.attach(Some(buffer), 0, 0);
        w.surface.damage_buffer(0, 0, i32::MAX, i32::MAX);
        // What crates outside put under it goes with this picture.
        super::ext::run_hooks(&w.surface);
        w.surface.commit();
    }
}

impl State {
    pub(super) fn dmabuf(&mut self, event: linux_dmabuf::Event) {
        use zwp_linux_dmabuf_feedback_v1::Event;
        let event = match event {
            linux_dmabuf::Event::ZwpLinuxDmabufFeedbackV1(_, e) => e,
            linux_dmabuf::Event::ZwpLinuxBufferParamsV1(
                _,
                zwp_linux_buffer_params_v1::Event::Failed,
            ) => return log::error!("the compositor could not take a window's buffer"),
            _ => return,
        };
        let f = &mut self.feedback;
        match event {
            Event::FormatTable { fd, size } => f.table = read_table(fd, size as usize),
            Event::MainDevice { device } => {
                f.main_device = device
                    .get(..8)
                    .map(|b| u64::from_ne_bytes(b.try_into().expect("eight bytes")));
            }
            Event::TrancheFormats { indices } => {
                for i in indices.as_chunks::<2>().0 {
                    let i = u16::from_ne_bytes(*i) as usize;
                    if let Some(&(format, modifier)) = f.table.get(i)
                        && format == ARGB8888
                        && !f.pending.contains(&modifier)
                    {
                        f.pending.push(modifier);
                    }
                }
            }
            Event::Done => f.modifiers = std::mem::take(&mut f.pending),
            _ => {}
        }
    }
}

/// The format table's records, sixteen bytes each: the format, four of
/// nothing, and the modifier.
fn read_table(fd: OwnedFd, size: usize) -> Vec<(u32, u64)> {
    let mut bytes = vec![0u8; size];
    let mut at = 0;
    while at < size {
        match rustix::io::pread(&fd, &mut bytes[at..], at as u64) {
            Ok(0) | Err(_) => break,
            Ok(n) => at += n,
        }
    }
    bytes[..at]
        .as_chunks::<16>()
        .0
        .iter()
        .map(|r| {
            let format = u32::from_ne_bytes(r[..4].try_into().expect("four bytes"));
            let modifier = u64::from_ne_bytes(r[8..].try_into().expect("eight bytes"));
            (format, modifier)
        })
        .collect()
}
