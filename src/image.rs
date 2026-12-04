//! Images: what an app shows them from (`Image`), and the table of those
//! shown (`Images`), with their sizes and the GPU textures they are in.
//!
//! Bitmaps (PNG, JPEG, WebP, GIF's first frame, BMP) are decoded on worker
//! threads, which wake the app's loop when one is done; their size is read
//! from their header at once, so that layout does not jump when they come.
//! SVGs are parsed at once and drawn (by resvg) at the size they show at,
//! so that they are sharp at any scale. What is read at once (`Head`) needs
//! no table: an image says its own size (`Image::size`).
//!
//! Every texture holds premultiplied sRGB, the bitmap's own colors with
//! their alpha multiplied in, so that filtering does not darken its edges.
//! One not drawn for a while is let go of.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{BufRead, Cursor, Read, Seek};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rustc_hash::FxHasher;

use crate::dispatch::Waker;
use crate::dmabuf::DmabufImage;
use crate::geom::Vec2;
use crate::gpu::Held;
use crate::reactive::{Signal, signal};
use crate::view::{IntoValue, Value};

/// How many images can be in textures at once.
pub const MAX_IMAGES: u32 = 512;
/// The longest side a texture may have; bigger images are scaled down.
const MAX_SIDE: u32 = 8192;

/// The physical size an SVG is drawn at for a base quad of `size` physical
/// pixels scaled by `scale`: quantized to powers of two above 1 so a spring
/// or pinch zoom reuses a couple of slots while mipmaps filter between them.
pub(crate) fn raster_size((w, h): (f32, f32), scale: f32) -> (u32, u32) {
    let (w, h) = (w.max(1.0), h.max(1.0));
    let k = if scale > 1.0 {
        scale
            .log2()
            .ceil()
            .exp2()
            .min(MAX_SIDE as f32 / w.max(h))
            .max(1.0)
    } else {
        1.0
    };
    (
        (w * k).round().clamp(1.0, MAX_SIDE as f32) as u32,
        (h * k).round().clamp(1.0, MAX_SIDE as f32) as u32,
    )
}
/// A texture not drawn for this long is let go of, unless an element still
/// shows it.
const KEEP: Duration = Duration::from_secs(30);

#[derive(Clone)]
enum Source {
    File(Arc<Path>),
    Bytes(Arc<[u8]>),
    /// sRGB, straight alpha, 4 bytes a pixel.
    Rgba {
        width: u32,
        height: u32,
        pixels: Arc<[u8]>,
    },
}

/// Where an image's pixels come from: loaded, on the workers, from a
/// `Source`, or given while it shows, to an `ExternalTexture`.
#[derive(Clone)]
enum Origin {
    Load(Source),
    External(Signal<Given>),
}

/// What an `ExternalTexture` was last given, and how many times it has
/// been given anything, by which the table tells what it has not shown.
#[derive(Default)]
pub(crate) struct Given {
    version: u64,
    content: Option<Content>,
}

/// What an `ExternalTexture` shows.
#[derive(Clone)]
enum Content {
    /// Its size and its pixels: sRGB, straight alpha, 4 bytes a pixel.
    Rgba(u32, u32, Arc<[u8]>),
    /// An image on the GPU, which it is lent rather than copies.
    Lent(Held),
}

impl Content {
    fn size(&self) -> (u32, u32) {
        match self {
            Content::Rgba(w, h, _) => (*w, *h),
            Content::Lent(held) => held.lent().size,
        }
    }
}

/// A picture whose pixels come from somewhere else and change while it
/// shows: a window's, a program's own drawing. It is one `Image`, the same
/// however often it is given pixels, and `image(tex)` shows it, follows
/// what it is given, and is laid out again only when its size changes.
/// `Copy`, like a signal, and made in a scope: once that is gone, its
/// texture is let go of.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ExternalTexture {
    key: u64,
    given: Signal<Given>,
}

impl std::fmt::Debug for ExternalTexture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ExternalTexture(#{})", self.key)
    }
}

impl ExternalTexture {
    /// One with nothing in it yet, which shows nothing and takes no room.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        Self {
            key: NEXT.fetch_add(1, Ordering::Relaxed),
            given: signal(Given::default()),
        }
    }

    /// The image it is, for where an `Image` is wanted. Shown as it is,
    /// it does not follow what the texture is given: `image(tex)` does.
    pub fn image(&self) -> Image {
        Image {
            key: self.key,
            origin: Origin::External(self.given),
            head: Rc::default(),
        }
    }

    /// Gives it pixels from the CPU: `width * height` of them, 4 bytes
    /// each (sRGB, straight alpha), as `Image::rgba` takes them. They are
    /// copied to the GPU, with mipmaps, before the next frame that shows
    /// it; what it had before shows until then. Pixels that do not fill
    /// the size, or a side longer than a texture can be, are refused and
    /// logged, and what it had stays.
    pub fn set_rgba(&self, width: u32, height: u32, pixels: impl Into<Arc<[u8]>>) {
        let pixels = pixels.into();
        if pixels.len() as u64 != width as u64 * height as u64 * 4 {
            log::warn!(
                "{width}x{height} pixels need {} bytes",
                width as u64 * height as u64 * 4
            );
            return;
        }
        if width > MAX_SIDE || height > MAX_SIDE {
            log::warn!("{width}x{height} pixels: a texture is at most {MAX_SIDE} on a side");
            return;
        }
        self.give(Content::Rgba(width, height, pixels));
    }

    /// Shows `img` (made by `alloc_dmabuf` or `import_dmabuf`), which
    /// something has drawn into, from the next frame: it is sampled where
    /// it is, with no copy and no mipmaps. From now until the texture is
    /// given something else and the frames that showed it are done,
    /// `img.idle()` is false and nothing may write it.
    pub fn show(&self, img: &DmabufImage) {
        self.give(Content::Lent(Held::new(img.lent.clone())));
    }

    fn give(&self, content: Content) {
        let mut old = None;
        self.given.update(|g| {
            g.version += 1;
            old = g.content.replace(content);
        });
        // What it had is let go of once the signal is.
        drop(old);
    }

    /// Its size in pixels, once it has been given anything; followed.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.given
            .try_with(|g| g.content.as_ref().map(Content::size))
            .flatten()
    }
}

/// `image(tex)`: the texture, shown again whenever it is given pixels.
impl IntoValue<Image> for ExternalTexture {
    fn into_value(self) -> Value<Image> {
        Value::Dynamic(Box::new(move || {
            self.given.with(|_| ());
            self.image()
        }))
    }
}

/// An image to show. One from a file is known by its path, so `image("a.png")`
/// in a view loads it once however often the view runs. One from bytes or
/// pixels is known by when it was made: make it once and keep it (in the
/// state), or it is loaded again every frame.
#[derive(Clone)]
pub struct Image {
    key: u64,
    origin: Origin,
    /// Read when first asked for, and the same for what is cloned of it.
    head: Rc<OnceCell<Head>>,
}

/// Two are one image when they are known as one: by path, or as the same
/// one made.
impl PartialEq for Image {
    fn eq(&self, other: &Self) -> bool {
        self.key == other.key
    }
}

impl Eq for Image {}

impl std::fmt::Debug for Image {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.origin {
            Origin::Load(Source::File(path)) => write!(f, "Image({path:?})"),
            _ => write!(f, "Image(#{})", self.key),
        }
    }
}

static NEXT: AtomicU64 = AtomicU64::new(1);

impl Image {
    /// An image file: a bitmap or an SVG.
    pub fn file(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        let mut h = FxHasher::default();
        path.hash(&mut h);
        Self {
            key: h.finish() | 1 << 63,
            origin: Origin::Load(Source::File(path.into())),
            head: Rc::default(),
        }
    }

    /// An image file's bytes: a bitmap or an SVG.
    pub fn bytes(bytes: impl Into<Arc<[u8]>>) -> Self {
        Self {
            key: NEXT.fetch_add(1, Ordering::Relaxed),
            origin: Origin::Load(Source::Bytes(bytes.into())),
            head: Rc::default(),
        }
    }

    /// Pixels: `width * height` of them, 4 bytes each (sRGB, straight alpha).
    pub fn rgba(width: u32, height: u32, pixels: impl Into<Arc<[u8]>>) -> Self {
        Self {
            key: NEXT.fetch_add(1, Ordering::Relaxed),
            origin: Origin::Load(Source::Rgba {
                width,
                height,
                pixels: pixels.into(),
            }),
            head: Rc::default(),
        }
    }

    /// Its size in logical pixels, as it is shown when nothing else says
    /// how big: a bitmap's is in its pixels, an SVG's is what it says.
    /// `None` for what cannot be shown, and for an external texture given
    /// nothing yet, whose size is followed.
    ///
    /// Nothing is waited for: it is read from the beginning of the file (all
    /// of an SVG's) when it is first asked for, and kept with the image and
    /// what is cloned of it, so keep one that is asked often. A file that
    /// changes is read again by another `Image::file`.
    pub fn size(&self) -> Option<Vec2> {
        match &self.origin {
            Origin::External(given) => given
                .try_with(|g| g.content.as_ref().map(Content::size))
                .flatten()
                .map(|(w, h)| Vec2::new(w as f32, h as f32)),
            Origin::Load(source) => self.head.get_or_init(|| Head::read(source)).size(),
        }
    }

    /// What it is known by: one key for every `Image` that is this one.
    pub(crate) fn key(&self) -> u64 {
        self.key
    }

    /// The size of what an external texture was last given; `None` for
    /// any other image, or one given nothing yet.
    pub(crate) fn given_size(&self) -> Option<(f32, f32)> {
        let Origin::External(given) = &self.origin else {
            return None;
        };
        let size = given.try_with_untracked(|g| g.content.as_ref().map(Content::size));
        size.flatten().map(|(w, h)| (w as f32, h as f32))
    }
}

impl From<&str> for Image {
    fn from(p: &str) -> Self {
        Image::file(p)
    }
}

impl From<&Path> for Image {
    fn from(p: &Path) -> Self {
        Image::file(p)
    }
}

impl From<PathBuf> for Image {
    fn from(p: PathBuf) -> Self {
        Image::file(p)
    }
}

/// What a slot shows from the next frame drawn.
pub enum TextureUpload {
    /// Pixels, to be copied into a texture of its own, with mipmaps.
    Pixels {
        slot: u32,
        width: u32,
        height: u32,
        /// Premultiplied sRGB, 4 bytes a pixel.
        pixels: Vec<u8>,
    },
    /// An image on the GPU, lent to it.
    Lent { slot: u32, held: Held },
}

impl TextureUpload {
    pub fn slot(&self) -> u32 {
        match self {
            TextureUpload::Pixels { slot, .. } | TextureUpload::Lent { slot, .. } => *slot,
        }
    }

    /// The pixels to copy; none for an image lent.
    pub fn pixels(&self) -> &[u8] {
        match self {
            TextureUpload::Pixels { pixels, .. } => pixels,
            TextureUpload::Lent { .. } => &[],
        }
    }
}

enum Raster {
    Loading,
    Ready(u32),
    Failed,
}

enum Entry {
    Bitmap {
        size: (u32, u32),
        raster: Raster,
        used: Instant,
    },
    Svg {
        tree: Rc<resvg::usvg::Tree>,
        /// Drawn at these sizes (physical pixels), in these slots.
        drawn: HashMap<(u32, u32), (u32, Instant)>,
    },
    /// An `ExternalTexture`'s: the slot it is in and which of what it was
    /// given was copied there. Kept with the signal, to let go of the slot
    /// as soon as the texture's scope is gone.
    External {
        given: Signal<Given>,
        slot: u32,
        version: u64,
        used: Instant,
    },
    Failed,
}

/// What can be read of an image at once: a bitmap's size, all of an SVG.
#[derive(Clone)]
enum Head {
    Bitmap((u32, u32)),
    Svg(Rc<resvg::usvg::Tree>),
    Unreadable,
}

impl Head {
    fn size(&self) -> Option<Vec2> {
        match self {
            Head::Bitmap((w, h)) => Some(Vec2::new(*w as f32, *h as f32)),
            Head::Svg(tree) => Some(Vec2::new(tree.size().width(), tree.size().height())),
            Head::Unreadable => None,
        }
    }

    /// Why it cannot be read is logged.
    fn read(source: &Source) -> Head {
        match source {
            Source::File(path) => Self::of_file(path).unwrap_or_else(|e| {
                log::warn!("cannot read {}: {e}", path.display());
                Head::Unreadable
            }),
            Source::Bytes(bytes) if looks_like_svg(bytes) => Self::of_svg(bytes),
            Source::Bytes(bytes) => Self::of_bitmap(image::ImageReader::new(Cursor::new(
                &bytes[..],
            )))
            .unwrap_or_else(|| {
                log::warn!("not an image this can show");
                Head::Unreadable
            }),
            // No pixels is nothing to draw (a picture not there yet), and a
            // texture of no size is one Vulkan cannot make.
            Source::Rgba { width, height, .. } if *width == 0 || *height == 0 => Head::Unreadable,
            Source::Rgba {
                width,
                height,
                pixels,
            } => {
                let need = *width as u64 * *height as u64 * 4;
                if pixels.len() as u64 != need {
                    log::warn!("{width}x{height} pixels need {need} bytes");
                    return Head::Unreadable;
                }
                Head::Bitmap((*width, *height))
            }
        }
    }

    /// Only an SVG's file is read whole; a bitmap's only for its header.
    fn of_file(path: &Path) -> std::io::Result<Head> {
        let mut head = Vec::new();
        std::fs::File::open(path)?
            .take(512)
            .read_to_end(&mut head)?;
        if looks_like_svg(&head) {
            return Ok(Self::of_svg(&std::fs::read(path)?));
        }
        // What its name says it is goes where what is in it says nothing.
        let bitmap = Self::of_bitmap(image::ImageReader::open(path)?);
        Ok(bitmap.unwrap_or_else(|| {
            log::warn!("{} is not an image this can show", path.display());
            Head::Unreadable
        }))
    }

    fn of_bitmap(from: image::ImageReader<impl BufRead + Seek>) -> Option<Head> {
        let from = from.with_guessed_format().ok()?;
        from.into_dimensions().ok().map(Head::Bitmap)
    }

    fn of_svg(bytes: &[u8]) -> Head {
        match resvg::usvg::Tree::from_data(bytes, &resvg::usvg::Options::default()) {
            Ok(tree) => Head::Svg(Rc::new(tree)),
            Err(e) => {
                log::warn!("cannot read an SVG: {e}");
                Head::Unreadable
            }
        }
    }
}

struct Job {
    key: u64,
    source: Source,
}

struct Done {
    key: u64,
    result: Result<(u32, u32, Vec<u8>), String>,
}

pub(crate) struct Images {
    entries: HashMap<u64, Entry>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    free: Vec<u32>,
    next_slot: u32,
    pub uploads: Vec<TextureUpload>,
}

impl Images {
    /// Workers wake the app's loop through `waker` when an image is decoded.
    pub fn new(waker: Waker) -> Self {
        let (jobs, rx) = channel::<Job>();
        let (tx, done) = channel();
        let rx = Arc::new(Mutex::new(rx));
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().clamp(1, 4));
        for n in 0..workers {
            let (rx, tx, waker) = (rx.clone(), tx.clone(), waker.clone());
            std::thread::Builder::new()
                .name(format!("image-{n}"))
                .spawn(move || {
                    loop {
                        let Ok(job) = rx.lock().unwrap().recv() else {
                            return;
                        };
                        let result = decode(&job.source);
                        if tx
                            .send(Done {
                                key: job.key,
                                result,
                            })
                            .is_err()
                        {
                            return;
                        }
                        waker.wake();
                    }
                })
                .expect("starting an image worker");
        }
        Self {
            entries: HashMap::new(),
            jobs,
            done,
            free: Vec::new(),
            next_slot: 0,
            uploads: Vec::new(),
        }
    }

    fn slot(&mut self) -> Option<u32> {
        if let Some(s) = self.free.pop() {
            return Some(s);
        }
        if self.next_slot < MAX_IMAGES {
            self.next_slot += 1;
            return Some(self.next_slot - 1);
        }
        log::warn!("more than {MAX_IMAGES} images at once; this one is not shown");
        None
    }

    /// The image's size in pixels (its logical size), once known; asks for
    /// it to be loaded the first time.
    pub fn natural(&mut self, img: &Image) -> Option<(f32, f32)> {
        if let Origin::External(_) = &img.origin {
            return img.given_size();
        }
        if !self.entries.contains_key(&img.key) {
            let entry = self.start(img);
            self.entries.insert(img.key, entry);
        }
        match &self.entries[&img.key] {
            Entry::Bitmap { size, .. } => Some((size.0 as f32, size.1 as f32)),
            Entry::Svg { tree, .. } => Some((tree.size().width(), tree.size().height())),
            Entry::External { .. } | Entry::Failed => None,
        }
    }

    /// Reads what can be read at once and hands decoding to the workers.
    fn start(&mut self, img: &Image) -> Entry {
        let Origin::Load(source) = &img.origin else {
            unreachable!("an external texture is not loaded");
        };
        let head = match source {
            // It may have changed since: it is loaded as it is now.
            Source::File(_) => Head::read(source),
            _ => img.head.get_or_init(|| Head::read(source)).clone(),
        };
        match head {
            Head::Bitmap(size) => {
                let _ = self.jobs.send(Job {
                    key: img.key,
                    source: source.clone(),
                });
                Entry::Bitmap {
                    size,
                    raster: Raster::Loading,
                    used: Instant::now(),
                }
            }
            Head::Svg(tree) => Entry::Svg {
                tree,
                drawn: HashMap::new(),
            },
            Head::Unreadable => Entry::Failed,
        }
    }

    /// Takes what the workers decoded. Returns whether anything came, in
    /// which case what shows it should be drawn again.
    pub fn poll(&mut self) -> bool {
        let mut any = false;
        while let Ok(Done { key, result }) = self.done.try_recv() {
            any = true;
            let slot = match &result {
                Ok(_) => self.slot(),
                Err(_) => None,
            };
            let Some(Entry::Bitmap { raster, .. }) = self.entries.get_mut(&key) else {
                // Let go of while it was decoded.
                if let Some(s) = slot {
                    self.free.push(s);
                }
                continue;
            };
            match (result, slot) {
                (Ok((width, height, pixels)), Some(slot)) => {
                    *raster = Raster::Ready(slot);
                    self.uploads.push(TextureUpload::Pixels {
                        slot,
                        width,
                        height,
                        pixels,
                    });
                }
                (Err(e), _) => {
                    log::warn!("cannot decode an image: {e}");
                    *raster = Raster::Failed;
                }
                (Ok(_), None) => *raster = Raster::Failed,
            }
        }
        any
    }

    /// Whether the workers still have a bitmap to decode.
    pub fn loading(&self) -> bool {
        self.entries.values().any(|e| {
            matches!(
                e,
                Entry::Bitmap {
                    raster: Raster::Loading,
                    ..
                }
            )
        })
    }

    /// The texture to draw the image from, to show `size` physical pixels
    /// big; `None` until it is ready.
    pub fn texture(&mut self, img: &Image, size: (u32, u32)) -> Option<u32> {
        let now = Instant::now();
        if let Origin::External(given) = &img.origin {
            return self.external(img.key, *given, now);
        }
        if !self.entries.contains_key(&img.key) {
            // Let go of while it was not drawn, though it still shows: it is
            // loaded again (a bitmap shows once it is decoded).
            let entry = self.start(img);
            self.entries.insert(img.key, entry);
        }
        let slot = match self.entries.get_mut(&img.key)? {
            Entry::Bitmap {
                raster: Raster::Ready(slot),
                used,
                ..
            } => {
                *used = now;
                return Some(*slot);
            }
            Entry::Svg { drawn, .. } => {
                let size = (size.0.clamp(1, MAX_SIDE), size.1.clamp(1, MAX_SIDE));
                if let Some((slot, used)) = drawn.get_mut(&size) {
                    *used = now;
                    return Some(*slot);
                }
                self.slot()?
            }
            _ => return None,
        };
        let Some(Entry::Svg { tree, drawn }) = self.entries.get_mut(&img.key) else {
            unreachable!("an SVG above");
        };
        let size = (size.0.clamp(1, MAX_SIDE), size.1.clamp(1, MAX_SIDE));
        let mut pixmap = resvg::tiny_skia::Pixmap::new(size.0, size.1)?;
        let s = tree.size();
        let t = resvg::tiny_skia::Transform::from_scale(
            size.0 as f32 / s.width(),
            size.1 as f32 / s.height(),
        );
        resvg::render(tree, t, &mut pixmap.as_mut());
        drawn.insert(size, (slot, now));
        self.uploads.push(TextureUpload::Pixels {
            slot,
            width: size.0,
            height: size.1,
            pixels: pixmap.take(),
        });
        Some(slot)
    }

    /// The slot an external texture is in, with what it was last given
    /// put there before the frame is drawn if it was not yet; `None` while
    /// it has been given nothing (or its scope is gone).
    fn external(&mut self, key: u64, given: Signal<Given>, now: Instant) -> Option<u32> {
        let (version, content) = given
            .try_with_untracked(|g| Some((g.version, g.content.clone()?)))
            .flatten()?;
        let had = match self.entries.get_mut(&key) {
            Some(Entry::External {
                slot,
                version: v,
                used,
                ..
            }) => {
                *used = now;
                if *v == version {
                    return Some(*slot);
                }
                *v = version;
                *slot
            }
            _ => {
                let slot = self.slot()?;
                self.entries.insert(
                    key,
                    Entry::External {
                        given,
                        slot,
                        version,
                        used: now,
                    },
                );
                slot
            }
        };
        // Given again before what it had was put there: only the last is.
        self.uploads.retain(|u| u.slot() != had);
        self.uploads.push(match content {
            Content::Rgba(width, height, pixels) => {
                let mut pixels = pixels.to_vec();
                premultiply(&mut pixels);
                TextureUpload::Pixels {
                    slot: had,
                    width,
                    height,
                    pixels,
                }
            }
            Content::Lent(held) => TextureUpload::Lent { slot: had, held },
        });
        Some(had)
    }

    /// The device the textures were on is gone, and they with it: every
    /// slot is free again, and what was in one is loaded or drawn again
    /// when next shown, as if let go of. What is being decoded goes on.
    pub fn lose_textures(&mut self) {
        self.entries.retain(|_, e| match e {
            Entry::Bitmap {
                raster: Raster::Ready(_),
                ..
            } => false,
            Entry::Svg { drawn, .. } => {
                drawn.clear();
                true
            }
            // Copied again from what it was last given, when next shown.
            Entry::External { .. } => false,
            _ => true,
        });
        self.uploads.clear();
        self.free.clear();
        self.next_slot = 0;
    }

    /// Lets go of textures not drawn for a while; returns their slots, for
    /// the renderer to free. An image an element still shows (`shown`, its
    /// key) keeps its texture however long since it was drawn: a surface
    /// that is seldom drawn again, as a wallpaper is, would otherwise show
    /// nothing in its place, the next time it is, until it was decoded
    /// again. An SVG of one keeps the size it was last drawn at; of one that
    /// is in no texture and shows nowhere, nothing is kept.
    pub fn collect(&mut self, shown: &HashSet<u64>) -> Vec<u32> {
        let now = Instant::now();
        let old = |t: &Instant| now.duration_since(*t) > KEEP;
        let mut freed = Vec::new();
        self.entries.retain(|key, e| match e {
            Entry::Bitmap {
                raster: Raster::Ready(slot),
                used,
                ..
            } if old(used) && !shown.contains(key) => {
                freed.push(*slot);
                false
            }
            Entry::External {
                given, slot, used, ..
            } if old(used) || !given.is_alive() => {
                freed.push(*slot);
                false
            }
            Entry::Svg { drawn, .. } => {
                let last = shown
                    .contains(key)
                    .then(|| drawn.values().map(|(_, used)| *used).max())
                    .flatten();
                drawn.retain(|_, (slot, used)| {
                    let keep = !old(used) || Some(*used) == last;
                    if !keep {
                        freed.push(*slot);
                    }
                    keep
                });
                !drawn.is_empty() || shown.contains(key)
            }
            _ => true,
        });
        // A texture let go of before its pixels were copied: they need not be.
        self.uploads.retain(|u| !freed.contains(&u.slot()));
        self.free.extend(&freed);
        freed
    }
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(512)];
    let text = String::from_utf8_lossy(head);
    let t = text.trim_start_matches('\u{feff}').trim_start();
    t.starts_with("<svg") || (t.starts_with("<?xml") && text.contains("<svg"))
}

/// A bitmap decoded into premultiplied sRGB, scaled down if too big.
fn decode(source: &Source) -> Result<(u32, u32, Vec<u8>), String> {
    let mut rgba = match source {
        Source::Rgba {
            width,
            height,
            pixels,
        } => image::RgbaImage::from_raw(*width, *height, pixels.to_vec())
            .ok_or("the pixels do not fill the size")?,
        Source::Bytes(b) => image::ImageReader::new(Cursor::new(&b[..]))
            .with_guessed_format()
            .map_err(|e| e.to_string())?
            .decode()
            .map_err(|e| e.to_string())?
            .into_rgba8(),
        Source::File(p) => image::open(p).map_err(|e| e.to_string())?.into_rgba8(),
    };
    if rgba.width() > MAX_SIDE || rgba.height() > MAX_SIDE {
        let k = MAX_SIDE as f32 / rgba.width().max(rgba.height()) as f32;
        let (w, h) = (
            ((rgba.width() as f32 * k) as u32).max(1),
            ((rgba.height() as f32 * k) as u32).max(1),
        );
        rgba = image::imageops::resize(&rgba, w, h, image::imageops::FilterType::Triangle);
    }
    let (w, h) = rgba.dimensions();
    let mut pixels = rgba.into_raw();
    premultiply(&mut pixels);
    Ok((w, h, pixels))
}

/// Multiplies each pixel's colors by its alpha, in place.
fn premultiply(pixels: &mut [u8]) {
    for px in pixels.chunks_exact_mut(4) {
        match px[3] {
            255 => {}
            0 => px[..3].fill(0),
            a => {
                let a = a as u32;
                px[0] = ((px[0] as u32 * a + 127) / 255) as u8;
                px[1] = ((px[1] as u32 * a + 127) / 255) as u8;
                px[2] = ((px[2] as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_premultiplies() {
        let px = [255u8, 0, 0, 128, 0, 255, 0, 255];
        let (w, h, out) = decode(&Source::Rgba {
            width: 2,
            height: 1,
            pixels: px.to_vec().into(),
        })
        .unwrap();
        assert_eq!((w, h), (2, 1));
        assert_eq!(out, [128, 0, 0, 128, 0, 255, 0, 255]);
    }

    #[test]
    fn tells_svg() {
        assert!(looks_like_svg(
            b"<?xml version=\"1.0\"?>\n<svg xmlns=\"\"/>"
        ));
        assert!(looks_like_svg(b"  <svg viewBox=\"0 0 1 1\"></svg>"));
        assert!(!looks_like_svg(b"\x89PNG\r\n"));
    }

    #[test]
    fn files_are_known_by_path() {
        assert_eq!(Image::file("a.png").key, Image::from("a.png").key);
        assert_ne!(Image::file("a.png").key, Image::file("b.png").key);
        assert_ne!(Image::bytes(vec![1u8]).key, Image::bytes(vec![1u8]).key);
    }

    /// A PNG of `width` by `height` pixels.
    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::RgbaImage::new(width, height)
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    const SVG: &[u8] = b"<svg xmlns='http://www.w3.org/2000/svg' width='24.5' height='10'/>";

    /// A file of this test's own, gone when it ends.
    struct File(PathBuf);

    impl File {
        fn new(name: &str, bytes: &[u8]) -> Self {
            let name = format!("oriel-ui-{}-{name}", std::process::id());
            let file = File(std::env::temp_dir().join(name));
            std::fs::write(&file.0, bytes).unwrap();
            file
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn an_image_says_its_size_at_once() {
        let size = |i: Image| i.size().map(|s| (s.x, s.y));
        assert_eq!(size(Image::bytes(png(3, 7))), Some((3.0, 7.0)));
        assert_eq!(size(Image::bytes(SVG)), Some((24.5, 10.0)));
        assert_eq!(size(Image::rgba(2, 1, vec![0u8; 8])), Some((2.0, 1.0)));
        let bitmap = File::new("size.png", &png(5, 4));
        let vector = File::new("size.svg", SVG);
        assert_eq!(size(Image::file(&bitmap.0)), Some((5.0, 4.0)));
        assert_eq!(size(Image::file(&vector.0)), Some((24.5, 10.0)));
        // What cannot be shown has none.
        assert_eq!(size(Image::bytes(*b"no image")), None);
        assert_eq!(size(Image::bytes(*b"<svg")), None);
        assert_eq!(size(Image::rgba(2, 2, vec![0u8; 8])), None);
        assert_eq!(size(Image::rgba(0, 5, vec![])), None);
        assert_eq!(size(Image::file("/nowhere/at/all.png")), None);
    }

    #[test]
    fn it_is_the_size_it_is_shown_at() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let file = File::new("shown.png", &png(6, 2));
        for img in [
            Image::bytes(png(3, 7)),
            Image::bytes(SVG),
            Image::rgba(2, 1, vec![0u8; 8]),
            Image::file(&file.0),
            Image::bytes(*b"no image"),
        ] {
            let size = img.size().map(|s| (s.x, s.y));
            assert_eq!(size, images.natural(&img), "{img:?}");
        }
    }

    #[test]
    fn an_svg_is_read_once_for_its_size_and_to_be_drawn() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let img = Image::bytes(SVG);
        let copy = img.clone();
        copy.size();
        images.natural(&img);
        let (Some(Head::Svg(head)), Some(Entry::Svg { tree, .. })) =
            (img.head.get(), images.entries.get(&img.key))
        else {
            panic!("an SVG");
        };
        assert!(Rc::ptr_eq(head, tree));
    }

    #[test]
    fn a_file_that_changes_is_shown_as_it_is_when_it_is_loaded() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let file = File::new("changes.png", &png(1, 1));
        let img = Image::file(&file.0);
        assert_eq!(img.size(), Some(Vec2::new(1.0, 1.0)));
        std::fs::write(&file.0, png(9, 3)).unwrap();
        assert_eq!(images.natural(&img), Some((9.0, 3.0)));
        let again = Image::file(&file.0);
        assert_eq!(again.size(), Some(Vec2::new(9.0, 3.0)));
    }

    #[test]
    fn the_size_of_an_external_texture_is_followed() {
        let scope = crate::reactive::Scope::new();
        scope.run(|| {
            let tex = ExternalTexture::new();
            let img = tex.image();
            let size = crate::reactive::memo(move || img.size());
            assert_eq!(size.get(), None);
            tex.set_rgba(2, 3, vec![0u8; 24]);
            crate::reactive::flush();
            assert_eq!(size.get(), Some(Vec2::new(2.0, 3.0)));
        });
        let gone = scope.run(ExternalTexture::new).image();
        scope.dispose();
        assert_eq!(gone.size(), None);
    }

    /// Takes what the workers decoded, waiting for it a while.
    fn wait(images: &mut Images) {
        let until = Instant::now() + Duration::from_secs(5);
        while !images.poll() {
            assert!(Instant::now() < until, "nothing was decoded");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_bitmap_let_go_of_comes_back_when_drawn() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let img = Image::rgba(1, 1, vec![255u8, 0, 0, 255]);
        assert_eq!(images.natural(&img), Some((1.0, 1.0)));
        wait(&mut images);
        let slot = images.texture(&img, (1, 1)).expect("decoded");
        // Not drawn for a while: kept while something shows it, let go of
        // once nothing does.
        if let Some(Entry::Bitmap { used, .. }) = images.entries.get_mut(&img.key) {
            *used -= KEEP * 2;
        }
        assert!(images.collect(&HashSet::from([img.key])).is_empty());
        assert_eq!(images.collect(&HashSet::new()), [slot]);
        assert_eq!(images.texture(&img, (1, 1)), None, "loading again");
        wait(&mut images);
        assert!(images.texture(&img, (1, 1)).is_some());
    }

    #[test]
    fn an_svg_not_drawn_for_a_while_is_let_go_of_with_its_textures() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let img = Image::bytes(SVG);
        let nothing = HashSet::new();
        let shown = HashSet::from([img.key]);
        let age = |images: &mut Images| {
            let Some(Entry::Svg { drawn, .. }) = images.entries.get_mut(&img.key) else {
                panic!("an SVG");
            };
            for (_, used) in drawn.values_mut() {
                *used -= KEEP * 2;
            }
        };
        // What shows but was not drawn yet is kept.
        images.natural(&img);
        assert!(images.collect(&shown).is_empty());
        assert!(images.entries.contains_key(&img.key));
        // As is what was drawn a moment ago, though nothing shows it now.
        let slot = images.texture(&img, (10, 10)).expect("drawn at once");
        assert!(images.collect(&nothing).is_empty());
        assert!(images.entries.contains_key(&img.key));
        // And the size it was last drawn at, of what still shows.
        age(&mut images);
        assert!(images.collect(&shown).is_empty());
        assert_eq!(images.texture(&img, (10, 10)), Some(slot));
        // Nothing is kept of what does not show and was not drawn for a while.
        age(&mut images);
        assert_eq!(images.collect(&nothing), [slot]);
        assert!(!images.entries.contains_key(&img.key));
        let Some(Head::Svg(tree)) = img.head.get() else {
            panic!("an SVG");
        };
        assert_eq!(Rc::strong_count(tree), 1, "the image's own");
        // It is drawn again when it shows again.
        assert!(images.texture(&img, (10, 10)).is_some());
        // Nor of one that was only asked about.
        let asked = Image::bytes(SVG);
        images.natural(&asked);
        images.collect(&nothing);
        assert!(!images.entries.contains_key(&asked.key));
    }

    #[test]
    fn textures_lost_with_the_device_come_back_when_drawn() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let img = Image::rgba(1, 1, vec![255u8, 0, 0, 255]);
        images.natural(&img);
        wait(&mut images);
        assert!(images.texture(&img, (1, 1)).is_some());
        images.lose_textures();
        assert!(
            images.uploads.is_empty(),
            "nothing is copied to a device that is gone"
        );
        assert_eq!(images.texture(&img, (1, 1)), None, "loading again");
        wait(&mut images);
        assert_eq!(images.texture(&img, (1, 1)), Some(0), "slots begin again");
        assert_eq!(images.uploads.len(), 1);
    }

    #[test]
    fn an_external_texture_lets_go_of_its_slot_with_its_scope() {
        let mut images = Images::new(crate::dispatch::Waker::new().unwrap());
        let scope = crate::reactive::Scope::new();
        let tex = scope.run(ExternalTexture::new);
        let img = tex.image();
        assert_eq!(images.natural(&img), None, "given nothing");
        assert_eq!(images.texture(&img, (1, 1)), None);
        tex.set_rgba(1, 1, vec![255u8, 0, 0, 255]);
        assert_eq!(images.natural(&img), Some((1.0, 1.0)));
        let slot = images.texture(&img, (1, 1)).expect("copied at once");
        assert_eq!(images.texture(&img, (1, 1)), Some(slot));
        assert_eq!(images.uploads.len(), 1, "copied once while unchanged");

        // A lost device has it copied again from what it was given.
        images.lose_textures();
        assert!(images.texture(&img, (1, 1)).is_some());
        assert_eq!(images.uploads.len(), 1);

        scope.dispose();
        assert_eq!(
            images.collect(&HashSet::new()).len(),
            1,
            "let go of without waiting"
        );
        assert_eq!(images.texture(&img, (1, 1)), None);
    }

    #[test]
    fn svg_scale_is_quantized_to_powers_of_two() {
        assert_eq!(raster_size((16.0, 16.0), 0.5), (16, 16));
        assert_eq!(raster_size((16.0, 16.0), 1.0), (16, 16));
        assert_eq!(raster_size((16.0, 16.0), 1.1), (32, 32));
        assert_eq!(raster_size((16.0, 16.0), 2.0), (32, 32));
        assert_eq!(raster_size((16.0, 16.0), 2.5), (64, 64));
        assert_eq!(raster_size((3000.0, 1500.0), 4.0), (MAX_SIDE, MAX_SIDE / 2));
    }

    #[test]
    fn a_dmabuf_is_not_taken_with_no_device() {
        // No device draws on this thread.
        let fd = rustix::fs::open(
            "/dev/null",
            rustix::fs::OFlags::RDONLY,
            rustix::fs::Mode::empty(),
        )
        .unwrap();
        let buf = crate::Dmabuf {
            size: (1, 1),
            fourcc: crate::dmabuf::ARGB8888,
            modifier: 0,
            planes: vec![crate::dmabuf::Plane {
                fd,
                offset: 0,
                stride: 4,
            }],
        };
        assert!(crate::dmabuf::import_dmabuf(buf).is_err());
    }
}
