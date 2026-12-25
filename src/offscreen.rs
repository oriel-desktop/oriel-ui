//! Pictures of views, drawn with no window and no compositor: for looking
//! at what a view draws from a test, a script or a machine with no
//! screen, not for showing anything.
//!
//! An `Offscreen` is a Vulkan device of its own (any that draws, since
//! nothing is presented; `ORIEL_UI_GPU=llvmpipe` for the software one) with
//! what `App` keeps beside its own: the glyph atlases, the images, and one
//! image to draw into, which is read back. `draw` makes a view as a window
//! would, on the theme's background, lays it out in the size asked for,
//! lets it come to rest, paints it with the same instances and the same
//! shaders a window's frame goes through, and takes it down again.
//!
//! Time is the picture's own: while the view settles, animations, timers
//! and coasting are stepped a frame at a time without waiting, so that
//! what is drawn is the same however fast the machine is. Only the
//! decoding of images is really waited for.
//!
//! What only a compositor gives is not there: popups and tooltips are
//! surfaces of their own and are not drawn, and there is no title bar.
//! Nothing is hovered or pressed in a picture `draw` makes; one of a
//! `Session` (`session`) shows the view as what was done to it left it.

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use crate::gpu::{self, Gpu, Renderer};
use crate::session::{Session, Stage};
use crate::style::Color;
use crate::ui::Frame;
use crate::view::{El, kind};

/// What a picture is to be of: how big, and when.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shot {
    pub(crate) size: (f32, f32),
    pub(crate) scale: f32,
    pub(crate) after: Option<Duration>,
    pub(crate) background: Option<Color>,
}

impl Shot {
    /// A picture of a window `width` by `height` logical pixels, at a
    /// scale of 1, once what it shows is at rest.
    pub fn new(width: f32, height: f32) -> Self {
        Self {
            size: (width, height),
            scale: 1.0,
            after: None,
            background: None,
        }
    }

    /// How many pixels of the picture a logical pixel is, as a screen's
    /// scale: the picture is that many times bigger.
    pub fn scale(mut self, scale: f32) -> Self {
        self.scale = scale;
        self
    }

    /// The view as it is this long after it was made, whether or not it
    /// has come to rest: for a picture of an animation on its way, or of
    /// what a timer brings.
    pub fn after(mut self, time: Duration) -> Self {
        self.after = Some(time);
        self
    }

    /// What is under the view, in place of the theme's background;
    /// `Color::TRANSPARENT` leaves the picture clear where nothing draws.
    pub fn background(mut self, color: Color) -> Self {
        self.background = Some(color);
        self
    }
}

/// A picture drawn: rows from the top, four bytes a pixel (red, green,
/// blue, alpha), sRGB and not premultiplied, as a PNG holds them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Picture {
    /// The pixel `x` from the left and `y` from the top.
    pub fn pixel(&self, x: u32, y: u32) -> [u8; 4] {
        assert!(x < self.width && y < self.height, "outside the picture");
        let at = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[at..at + 4].try_into().expect("four bytes")
    }

    /// Writes it as a file of the kind its name ends in (`.png`).
    pub fn save(&self, path: impl AsRef<Path>) -> crate::Result<()> {
        let path = path.as_ref();
        ::image::save_buffer(
            path,
            &self.pixels,
            self.width,
            self.height,
            ::image::ExtendedColorType::Rgba8,
        )
        .map_err(|error| crate::Error::Save {
            path: path.to_owned(),
            error,
        })
    }
}

/// What draws views into pictures. It is kept for as many pictures as are
/// wanted (the device is the slow part to make), on the one thread whose
/// signals the views read.
pub struct Offscreen {
    /// Shared with the dmabufs made on it, which keep it while they are.
    gpu: Rc<Gpu>,
    renderer: Renderer,
    /// There until this is dropped.
    target: Option<gpu::Offscreen>,
    /// The glyph atlases and images of what it draws.
    pub(crate) stage: Stage,
}

impl Offscreen {
    /// Fails where there is no Vulkan 1.3 device at all.
    pub fn new() -> crate::Result<Self> {
        let stage = Stage::new(true)?;
        let gpu = Rc::new(Gpu::new()?);
        let mut renderer = Renderer::new(&gpu)?;
        let target = match gpu::Offscreen::new(&gpu, &renderer) {
            Ok(t) => t,
            Err(e) => {
                renderer.destroy(&gpu);
                return Err(e);
            }
        };
        crate::dmabuf::set_device(Some(&gpu));
        Ok(Self {
            gpu,
            renderer,
            target: Some(target),
            stage,
        })
    }

    /// A picture of what `view` makes, as `shot` says. The view is made in
    /// a scope of its own, as a window's is, and disposed of once drawn.
    pub fn draw<K: kind::Kind>(
        &mut self,
        shot: Shot,
        view: impl FnOnce() -> El<K>,
    ) -> crate::Result<Picture> {
        self.session(shot, view).picture()
    }

    /// What `view` makes, kept until the session is dropped: it is acted
    /// on through the session, which draws a picture of it whenever asked.
    /// It begins as `draw` would draw it.
    pub fn session<K: kind::Kind>(
        &mut self,
        shot: Shot,
        view: impl FnOnce() -> El<K>,
    ) -> Session<'_> {
        let freed = self
            .stage
            .images
            .collect(&crate::tree::with(|t| t.shown_images()));
        self.renderer.free_textures(&self.gpu, &freed);
        Session::on(self, shot, view)
    }

    /// Draws a frame a session painted and reads it back.
    pub(crate) fn read(&mut self, frame: &Frame, shot: Shot) -> crate::Result<Picture> {
        let extent = (
            ((shot.size.0 * shot.scale).round() as u32).max(1),
            ((shot.size.1 * shot.scale).round() as u32).max(1),
        );
        let mut pixels = self.renderer.draw_offscreen(
            &self.gpu,
            self.target.as_mut().expect("there until dropped"),
            extent,
            gpu::Scene {
                instances: &frame.instances,
                parts: &frame.parts,
            },
            &mut self.stage.uploads,
            &mut self.stage.images.uploads,
        )?;
        straighten(&mut pixels);
        Ok(Picture {
            width: extent.0,
            height: extent.1,
            pixels,
        })
    }
}

impl Drop for Offscreen {
    fn drop(&mut self) {
        if let Some(t) = self.target.take() {
            t.destroy(&self.gpu, &self.renderer);
        }
        self.renderer.destroy(&self.gpu);
        crate::dmabuf::set_device(None);
    }
}

/// Makes premultiplied pixels straight, in place: a window's are
/// premultiplied, as the compositor wants them, and a PNG's are not.
fn straighten(pixels: &mut [u8]) {
    for p in pixels.chunks_exact_mut(4) {
        let a = p[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((*c as u32 * 255 + a / 2) / a).min(255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::signal;
    use crate::view::{col, row, text};

    /// What draws, or none where the machine has no Vulkan device: these
    /// tests then pass without having looked at anything.
    fn offscreen() -> Option<Offscreen> {
        Offscreen::new()
            .inspect_err(|e| eprintln!("not drawn: {e:#}"))
            .ok()
    }

    fn near(a: [u8; 4], b: [u8; 4]) -> bool {
        a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 2)
    }

    #[test]
    fn a_box_is_where_it_was_laid_out() {
        let Some(mut off) = offscreen() else { return };
        let shot = Shot::new(40.0, 30.0).background(Color::hex(0x102030));
        let pic = off
            .draw(shot, || {
                col()
                    .padding(10.0)
                    .child(row().w(10.0).h(10.0).background(Color::hex(0xff0000)))
            })
            .unwrap();
        assert_eq!((pic.width, pic.height), (40, 30));
        assert!(near(pic.pixel(15, 15), [255, 0, 0, 255]), "the box");
        assert!(near(pic.pixel(5, 5), [0x10, 0x20, 0x30, 255]), "beside it");
        assert!(near(pic.pixel(25, 15), [0x10, 0x20, 0x30, 255]));
    }

    #[test]
    fn an_external_texture_shows_what_it_was_last_given() {
        let Some(mut off) = offscreen() else { return };
        let tex = crate::image::ExternalTexture::new();
        tex.set_rgba(2, 2, [255u8, 0, 0, 255].repeat(4));
        let shot = Shot::new(20.0, 20.0).background(Color::TRANSPARENT);
        let mut session = off.session(shot, || {
            col().child(crate::view::image(tex).size(20.0, 20.0))
        });
        let pic = session.picture().unwrap();
        assert!(
            near(pic.pixel(10, 10), [255, 0, 0, 255]),
            "{:?}",
            pic.pixel(10, 10)
        );
        // Half see-through, it comes out as it was given.
        tex.set_rgba(2, 2, [0u8, 0, 255, 128].repeat(4));
        session.advance(std::time::Duration::from_millis(16));
        let pic = session.picture().unwrap();
        assert!(
            near(pic.pixel(10, 10), [0, 0, 255, 128]),
            "{:?}",
            pic.pixel(10, 10)
        );
    }

    /// A dmabuf of the CPU's memory filled with one pixel (bytes as they
    /// are in memory: blue first, for ARGB8888), made from a memfd by
    /// udmabuf, for a test to import; `None` where that cannot be opened.
    /// 64 pixels wide, so that its stride is what GPUs want of one linear.
    fn udmabuf(h: u32, px: [u8; 4]) -> Option<crate::Dmabuf> {
        use rustix::fs::{MemfdFlags, Mode, OFlags, SealFlags};
        use rustix::ioctl::{Ioctl, IoctlOutput, Opcode, opcode};
        use std::ffi::c_void;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        let dev = rustix::fs::open(
            "/dev/udmabuf",
            OFlags::RDWR | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .inspect_err(|e| eprintln!("not drawn: no udmabuf: {e}"))
        .ok()?;
        let (w, stride) = (64, 256);
        let len = (stride * h).next_multiple_of(4096) as u64;
        let memfd = rustix::fs::memfd_create(
            "oriel-ui-test",
            MemfdFlags::ALLOW_SEALING | MemfdFlags::CLOEXEC,
        )
        .unwrap();
        rustix::fs::ftruncate(&memfd, len).unwrap();
        let pixels = px.repeat((w * h) as usize);
        rustix::io::pwrite(&memfd, &pixels, 0).unwrap();
        rustix::fs::fcntl_add_seals(&memfd, SealFlags::SHRINK).unwrap();
        #[repr(C)]
        struct Create {
            memfd: u32,
            flags: u32,
            offset: u64,
            size: u64,
        }
        /// UDMABUF_CREATE, whose answer is the dmabuf.
        struct Call(Create);
        unsafe impl Ioctl for Call {
            type Output = OwnedFd;
            const IS_MUTATING: bool = false;
            fn opcode(&self) -> Opcode {
                opcode::write::<Create>(b'u', 0x42)
            }
            fn as_ptr(&mut self) -> *mut c_void {
                (&mut self.0 as *mut Create).cast()
            }
            unsafe fn output_from_ptr(
                out: IoctlOutput,
                _: *mut c_void,
            ) -> rustix::io::Result<OwnedFd> {
                // SAFETY: the kernel made it for us.
                Ok(unsafe { OwnedFd::from_raw_fd(out) })
            }
        }
        let create = Create {
            memfd: memfd.as_raw_fd() as u32,
            flags: 1, // UDMABUF_FLAGS_CLOEXEC
            offset: 0,
            size: len,
        };
        // SAFETY: the struct is the kernel's.
        let fd = unsafe { rustix::ioctl::ioctl(&dev, Call(create)) }.unwrap();
        // The pixels are written a row at a time, the stride apart.
        let row = (w * 4) as usize;
        for y in 0..h {
            let at = (y * stride) as u64;
            rustix::io::pwrite(&memfd, &pixels[..row], at).unwrap();
        }
        Some(crate::Dmabuf {
            size: (w, h),
            fourcc: crate::ARGB8888,
            modifier: 0,
            planes: vec![crate::Plane {
                fd,
                offset: 0,
                stride,
            }],
        })
    }

    #[test]
    fn a_dmabuf_imported_is_shown_and_idle_when_let_go_of() {
        let Some(mut off) = offscreen() else { return };
        let Some(buf) = udmabuf(4, [0, 0, 255, 255]) else {
            return;
        };
        if crate::gpu().is_none() {
            return eprintln!("not drawn: the device takes no dmabufs");
        }
        let one = crate::import_dmabuf(buf).unwrap();
        assert_eq!(one.size(), (64, 4));
        // What it was taken from is given again, for whoever writes it.
        assert_eq!(one.dmabuf().unwrap().planes.len(), 1);
        let idle = one.idle();
        assert!(idle.get(), "taken, and not shown yet");
        let tex = crate::image::ExternalTexture::new();
        tex.show(&one);
        assert_eq!(tex.size(), Some((64, 4)));
        assert!(!idle.get());
        let shot = Shot::new(20.0, 20.0).background(Color::TRANSPARENT);
        let mut session = off.session(shot, || {
            col().child(crate::view::image(tex).size(20.0, 20.0))
        });
        let pic = session.picture().unwrap();
        assert!(
            near(pic.pixel(10, 10), [255, 0, 0, 255]),
            "{:?}",
            pic.pixel(10, 10)
        );

        // Its fourth byte is not alpha as XRGB8888, so it shows opaque.
        let mut buf = udmabuf(4, [255, 0, 0, 0]).unwrap();
        buf.fourcc = crate::XRGB8888;
        let two = crate::import_dmabuf(buf).unwrap();
        tex.show(&two);
        session.advance(std::time::Duration::from_millis(16));
        let pic = session.picture().unwrap();
        assert!(
            near(pic.pixel(10, 10), [0, 0, 255, 255]),
            "{:?}",
            pic.pixel(10, 10)
        );
        // Shown again as often as it is written, without being taken again.
        tex.show(&one);
        session.advance(std::time::Duration::from_millis(16));
        let pic = session.picture().unwrap();
        assert!(near(pic.pixel(10, 10), [255, 0, 0, 255]));
        assert!(!idle.get());
    }

    #[test]
    fn a_dmabuf_let_go_of_is_idle_with_no_frame_after() {
        use rustix::event::{PollFd, PollFlags, poll};
        let Some(mut off) = offscreen() else { return };
        let Some(info) = crate::gpu() else {
            return eprintln!("not drawn: the device gives no dmabufs");
        };
        let one = crate::alloc_dmabuf((8, 8), &info.formats).unwrap();
        let two = crate::alloc_dmabuf((8, 8), &info.formats).unwrap();
        let idle = one.idle();
        let tex = crate::image::ExternalTexture::new();
        tex.show(&one);
        let shot = Shot::new(20.0, 20.0).background(Color::TRANSPARENT);
        let mut session = off.session(shot, || {
            col().child(crate::view::image(tex).size(20.0, 20.0))
        });
        session.picture().unwrap();
        tex.show(&two);
        session.advance(std::time::Duration::from_millis(16));
        // The last frame there is: it shows the second, and the first is
        // retired with what tells the loop the GPU is done with it.
        session.picture().unwrap();
        drop(session);
        assert!(!idle.get());
        {
            let mut fds: Vec<_> = off
                .renderer
                .waits()
                .map(|fd| PollFd::from_borrowed_fd(fd, PollFlags::IN))
                .collect();
            assert!(
                !fds.is_empty() || off.renderer.reap_due(),
                "something for the loop to go by"
            );
            if !fds.is_empty() {
                let wait = rustix::time::Timespec {
                    tv_sec: 5,
                    tv_nsec: 0,
                };
                assert_eq!(poll(&mut fds, Some(&wait)), Ok(1), "woken");
            }
        }
        // What the loop does at its next pass.
        off.renderer.reap(&off.gpu);
        crate::gpu::tell_idle();
        assert!(idle.get(), "two are enough: the first may be written");
        assert_eq!(off.renderer.waits().count(), 0);
    }

    #[test]
    fn a_dmabuf_made_here_is_not_idle_while_shown() {
        let Some(mut off) = offscreen() else { return };
        let Some(info) = crate::gpu() else {
            return eprintln!("not drawn: the device gives no dmabufs");
        };
        let one = crate::alloc_dmabuf((8, 8), &info.formats).unwrap();
        let two = crate::alloc_dmabuf((8, 8), &info.formats).unwrap();
        let exported = one.dmabuf().unwrap();
        assert_eq!((exported.size, exported.planes.len()), ((8, 8), 1));
        assert!(
            info.formats
                .iter()
                .any(|f| f.fourcc == exported.fourcc && f.modifiers.contains(&exported.modifier))
        );
        let idle = one.idle();
        assert!(idle.get(), "nothing shows it yet");
        let tex = crate::image::ExternalTexture::new();
        tex.show(&one);
        assert!(!idle.get(), "not to be written once shown");
        let shot = Shot::new(20.0, 20.0).background(Color::TRANSPARENT);
        let mut session = off.session(shot, || {
            col().child(crate::view::image(tex).size(20.0, 20.0))
        });
        session.picture().unwrap();
        tex.show(&two);
        session.advance(std::time::Duration::from_millis(16));
        session.picture().unwrap();
        assert!(!idle.get(), "the frame that drew it may be in flight");
        session.picture().unwrap();
        session.advance(std::time::Duration::from_millis(16));
        assert!(idle.get(), "given back");
        // Shown again, it is taken again.
        tex.show(&one);
        assert!(!idle.get());
        session.advance(std::time::Duration::from_millis(16));
        session.picture().unwrap();
    }

    #[test]
    fn scale_makes_the_picture_bigger() {
        let Some(mut off) = offscreen() else { return };
        let shot = Shot::new(20.0, 10.0)
            .scale(2.0)
            .background(Color::TRANSPARENT);
        let pic = off
            .draw(shot, || {
                row().child(row().w(10.0).h_full().background(Color::WHITE))
            })
            .unwrap();
        assert_eq!((pic.width, pic.height), (40, 20));
        assert!(near(pic.pixel(19, 10), [255, 255, 255, 255]));
        assert_eq!(pic.pixel(21, 10)[3], 0, "nothing is under the view");
    }

    #[test]
    fn translucent_colors_come_out_as_they_were_given() {
        let Some(mut off) = offscreen() else { return };
        let shot = Shot::new(20.0, 10.0).background(Color::TRANSPARENT);
        let gray = Color::hex(0x808080);
        let pic = off
            .draw(shot, || {
                row()
                    .child(row().w(10.0).h_full().background(gray.alpha(0.5)))
                    .child(row().w(10.0).h_full().background(Color::WHITE.alpha(0.1)))
            })
            .unwrap();
        // Drawn in linear light, but handed on as straight sRGB at that
        // alpha, not as sRGB of the color times its alpha: that would be
        // a gray of 0xb8 and a white well past opaque.
        assert!(
            near(pic.pixel(5, 5), [0x80, 0x80, 0x80, 128]),
            "{:?}",
            pic.pixel(5, 5)
        );
        assert!(
            near(pic.pixel(15, 5), [255, 255, 255, 26]),
            "{:?}",
            pic.pixel(15, 5)
        );
    }

    #[test]
    fn text_is_drawn_and_one_device_draws_again() {
        let Some(mut off) = offscreen() else { return };
        let shot = Shot::new(120.0, 40.0).background(Color::WHITE);
        let inked = |pic: &Picture| pic.pixels.chunks_exact(4).filter(|p| p[0] < 128).count();
        let empty = off.draw(shot, || col()).unwrap();
        assert_eq!(inked(&empty), 0);
        for _ in 0..2 {
            let pic = off
                .draw(shot, || col().child(text("oriel").color(Color::BLACK)))
                .unwrap();
            assert!(inked(&pic) > 20, "glyphs, the second time from the atlas");
        }
    }

    #[test]
    fn a_blurred_text_shadow_spreads_out_around_the_glyphs() {
        let Some(mut off) = offscreen() else { return };
        let shot = Shot::new(120.0, 60.0).background(Color::WHITE);
        // Pixels redder than they are anything else: the shadow, where the
        // glyphs are not over it.
        let reddish = |pic: &Picture| {
            let (px, _) = pic.pixels.as_chunks::<4>();
            px.iter().filter(|p| p[0] > p[1].saturating_add(4)).count()
        };
        let mut shadowed = |blur: f32| {
            let shadow = crate::TextShadow::new(0.0, 0.0, Color::hex(0xff0000)).blur(blur);
            let pic = off.draw(shot, || {
                col()
                    .padding(20.0)
                    .child(text("oriel").color(Color::BLACK).text_shadow(shadow))
            });
            pic.unwrap()
        };
        // Unblurred, it shows only at the edges of the glyphs over it.
        let (hard, soft) = (reddish(&shadowed(0.0)), shadowed(6.0));
        let spread = reddish(&soft);
        assert!(spread > 3 * hard, "{spread} against {hard}");
        // Not as far as the corner.
        assert!(near(soft.pixel(1, 1), [255, 255, 255, 255]));
    }

    #[test]
    fn an_animation_is_drawn_at_rest_or_on_its_way() {
        let Some(mut off) = offscreen() else { return };
        let view = || {
            let on = signal(false);
            let x = crate::animate(
                move || if on.get() { 80.0 } else { 0.0 },
                crate::Curve::Linear(Duration::from_millis(320)),
            );
            on.set(true);
            row()
                .child(row().w(x))
                .child(row().w(20.0).h_full().background(Color::BLACK))
        };
        let shot = Shot::new(100.0, 10.0).background(Color::WHITE);
        let black = |pic: &Picture, x| pic.pixel(x, 5)[0] < 128;
        let rest = off.draw(shot, view).unwrap();
        assert!(black(&rest, 90) && !black(&rest, 70), "where it ends");
        let half = off
            .draw(shot.after(Duration::from_millis(160)), view)
            .unwrap();
        assert!(black(&half, 50) && !black(&half, 30) && !black(&half, 70));
    }

    #[test]
    fn a_session_is_drawn_as_what_was_done_to_it_left_it() {
        let Some(mut off) = offscreen() else { return };
        let (red, green, blue) = (
            Color::hex(0xff0000),
            Color::hex(0x00ff00),
            Color::hex(0x0000ff),
        );
        let on = signal(false);
        let mut s = off.session(Shot::new(40.0, 20.0), move || {
            row()
                .w(20.0)
                .h_full()
                .background(move || if on.get() { green } else { red })
                .hover(move |l| l.background(blue))
                .on_click(move |_| on.set(true))
        });
        let at = |s: &mut Session| s.picture().unwrap().pixel(10, 10);
        assert!(near(at(&mut s), [255, 0, 0, 255]), "as `draw` draws it");
        s.pointer_move(10.0, 10.0);
        assert!(near(at(&mut s), [0, 0, 255, 255]), "hovered");
        s.click(10.0, 10.0);
        s.pointer_leave();
        assert!(near(at(&mut s), [0, 255, 0, 255]), "clicked and left");
        drop(s);
        // The device goes on to other pictures.
        let pic = off.draw(Shot::new(4.0, 4.0), || col().background(red));
        assert!(near(pic.unwrap().pixel(2, 2), [255, 0, 0, 255]));
    }

    #[test]
    fn a_tinted_image_keeps_only_its_alpha() {
        let Some(mut off) = offscreen() else { return };
        // A black left half, a green right half at half alpha.
        let svg = crate::image::Image::bytes(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10">
                <rect width="10" height="10" fill="black"/>
                <rect x="10" width="10" height="10" fill="#00ff00" fill-opacity="0.5"/>
            </svg>"##
                .to_vec(),
        );
        let tint = signal(Color::hex(0xff0000));
        let shot = Shot::new(20.0, 10.0).background(Color::WHITE);
        let mut s = off.session(shot, move || {
            row().child(crate::view::image(svg.clone()).tint(tint))
        });
        let pic = s.picture().unwrap();
        assert!(near(pic.pixel(5, 5), [255, 0, 0, 255]), "black made red");
        // Half red over white.
        assert!(near(pic.pixel(15, 5), [255, 188, 188, 255]), "half red");
        tint.set(Color::hex(0x0000ff));
        s.advance(Duration::from_millis(16));
        let pic = s.picture().unwrap();
        assert!(near(pic.pixel(5, 5), [0, 0, 255, 255]), "the new color");
    }

    #[test]
    fn a_symbolic_image_takes_the_color_of_text_there() {
        let Some(mut off) = offscreen() else { return };
        let svg = crate::image::Image::bytes(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"><rect width="10" height="10"/></svg>"#.to_vec(),
        );
        let shot = Shot::new(20.0, 10.0).background(Color::WHITE);
        let mut s = off.session(shot, move || {
            row()
                .color(Color::hex(0xff0000))
                .hover(|l| l.color(Color::hex(0x0000ff)))
                .child(crate::view::image(svg.clone()).symbolic())
        });
        let at = |s: &mut Session| s.picture().unwrap().pixel(5, 5);
        assert!(near(at(&mut s), [255, 0, 0, 255]), "the row's color");
        s.pointer_move(5.0, 5.0);
        assert!(
            near(at(&mut s), [0, 0, 255, 255]),
            "the row's hovered color"
        );
    }

    #[test]
    fn an_image_is_scaled_turned_and_clipped_without_moving_its_box() {
        let Some(mut off) = offscreen() else { return };
        // Red top half, blue bottom half, 20 by 20.
        let svg = crate::image::Image::bytes(
            br##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">
                <rect width="20" height="10" fill="#ff0000"/>
                <rect y="10" width="20" height="10" fill="#0000ff"/>
            </svg>"##
                .to_vec(),
        );
        let shot = Shot::new(40.0, 40.0).background(Color::WHITE);
        // Turned 90 degrees clockwise (through `animate`), the top red half
        // is on the right and the bottom blue half on the left.
        let pic = off
            .draw(shot, || {
                let on = signal(false);
                let turn = crate::animate(
                    move || {
                        if on.get() {
                            crate::Angle::deg(90.0)
                        } else {
                            crate::Angle::default()
                        }
                    },
                    crate::Curve::Linear(Duration::from_millis(100)),
                );
                on.set(true);
                col()
                    .padding(10.0)
                    .child(crate::view::image(svg.clone()).rotate(turn))
            })
            .unwrap();
        assert!(
            near(pic.pixel(25, 20), [255, 0, 0, 255]),
            "red on the right"
        );
        assert!(
            near(pic.pixel(15, 20), [0, 0, 255, 255]),
            "blue on the left"
        );
        assert!(
            near(pic.pixel(5, 20), [255, 255, 255, 255]),
            "outside the box"
        );

        // Scaled past 1 without `clip`, it draws into the padding around its box.
        let big = off
            .draw(shot, || {
                col()
                    .padding(10.0)
                    .child(crate::view::image(svg.clone()).scale(1.8))
            })
            .unwrap();
        assert!(
            near(big.pixel(20, 5), [255, 0, 0, 255]),
            "past the top edge"
        );
        assert!(
            near(big.pixel(20, 35), [0, 0, 255, 255]),
            "past the bottom edge"
        );

        // With `clip`, its own box cuts the scaled picture off.
        let clipped = off
            .draw(shot, || {
                col()
                    .padding(10.0)
                    .child(crate::view::image(svg.clone()).clip().scale(1.8))
            })
            .unwrap();
        assert!(
            near(clipped.pixel(20, 5), [255, 255, 255, 255]),
            "clipped outside"
        );
        assert!(
            near(clipped.pixel(20, 12), [255, 0, 0, 255]),
            "shown inside"
        );
        assert!(
            near(clipped.pixel(20, 28), [0, 0, 255, 255]),
            "shown inside"
        );
    }
}
