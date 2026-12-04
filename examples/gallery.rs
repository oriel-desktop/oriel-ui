//! Images: a preview and thumbnails of the files given (or a few the
//! system has), an SVG icon at three sizes, a round avatar, and pixels made
//! by the program. Images dragged from a file manager, or pictures from a
//! browser, dropped on the window are added, and a thumbnail of a file can
//! be dragged out, into a file manager or anything that takes files or
//! their paths, or onto another thumbnail to put it there, which is told
//! by the value the drag carries rather than by its bytes.
//! `cargo run --example gallery [IMAGE…]`

use std::path::{Path, PathBuf};

use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);
const SUBTLE: Color = Color::hex(0x9399b2);
const ACCENT: Color = Color::hex(0x89b4fa);

const ICON: &str = "/usr/share/icons/hicolor/scalable/apps/blender.svg";

fn name(p: &Path) -> String {
    p.file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// A picture the gallery shows: a file's, or one dropped as it is.
#[derive(Clone)]
struct Shown {
    name: String,
    image: Image,
    /// The file it is, which is what dragging it out gives.
    path: Option<PathBuf>,
}

impl Shown {
    fn file(p: &Path) -> Self {
        Shown {
            name: name(p),
            image: Image::file(p),
            path: Some(p.to_path_buf()),
        }
    }
}

/// Which thumbnail a drag is of, as the drag carries it.
struct Thumb(usize);

/// `dragged` is the thumbnail being dragged out of the window, if one is.
fn thumb(
    pic: &Shown,
    i: usize,
    files: Signal<Vec<Shown>>,
    shown: Signal<usize>,
    dragged: Signal<Option<usize>>,
) -> El<kind::Div> {
    let path = pic.path.clone();
    let picture = pic.image.clone();
    // Another thumbnail is over this one, to be put here.
    let target = signal(false);
    col()
        .gap(4.0)
        .opacity(move || if dragged.get() == Some(i) { 0.4 } else { 1.0 })
        .on_drag_out(move |_| {
            dragged.set(Some(i));
            let picture = picture.clone();
            // Its file for other programs, if it has one; which it is for
            // the gallery itself.
            let content = match &path {
                Some(p) => Content::new().files([p.clone()]),
                None => Content::new(),
            };
            Some(
                Give::new(content.value(Thumb(i)))
                    // A small copy of it, held by its middle.
                    .icon(move || {
                        image(picture)
                            .size(96.0, 64.0)
                            .cover()
                            .radius(8.0)
                            .shadow(Shadow::new(0.0, 4.0, 12.0, Color::BLACK.alpha(0.5)))
                    })
                    .icon_at(48.0, 32.0)
                    .on_end(move |_| dragged.set(None)),
            )
        })
        .on_drag_over(move |d| {
            let from = d.value::<Thumb>()?.0;
            target.set(from != i);
            (from != i).then(|| Take::value().prefer(Action::Move))
        })
        .on_drag_leave(move || target.set(false))
        .on_drop(move |d| {
            let Some(from) = d.value::<Thumb>().map(|t| t.0) else {
                return;
            };
            files.update(|f| {
                let pic = f.remove(from);
                f.insert(i, pic);
            });
            shown.set(i);
            // The thumbnail it was dragged from is made again where it now
            // is, so its `on_end`, in the old one's scope, is never told.
            dragged.set(None);
        })
        .padding(4.0)
        .radius(10.0)
        .border(2.0, move || {
            if target.get() || shown.get() == i {
                ACCENT
            } else {
                Color::TRANSPARENT
            }
        })
        .hover(|l| l.background(SURFACE))
        .on_click(move |_| shown.set(i))
        .child(
            image(pic.image.clone())
                .w_full()
                .h(90.0)
                .cover()
                .radius(6.0),
        )
        .child(
            text(pic.name.clone())
                .ellipsis(Ellipsis::Middle)
                .font_size(12.0)
                .color(SUBTLE),
        )
}

/// Whether a file is one the gallery shows, by its name.
fn is_image(p: &Path) -> bool {
    let ext = p.extension().map(|e| e.to_string_lossy().to_lowercase());
    matches!(
        ext.as_deref(),
        Some("png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "svg")
    )
}

fn view(given: Vec<PathBuf>) -> El<kind::Div> {
    let files = signal(given.iter().map(|p| Shown::file(p)).collect::<Vec<_>>());
    let shown = signal(0usize);
    // A drag the window would take is over it.
    let over = signal(false);
    let dragged = signal(None::<usize>);
    let add = move |new: Vec<Shown>| {
        if !new.is_empty() {
            let first = files.with_untracked(|f| f.len());
            files.update(|f| f.extend(new));
            shown.set(first);
        }
    };
    let preview = dynamic(move || match files.with(|f| f.get(shown.get()).cloned()) {
        Some(p) => image(p.image).grow().contain().any(),
        None => text("No images given: drop some here").color(SUBTLE).any(),
    });
    let side = col()
        .w(150.0)
        .gap(12.0)
        .items_center()
        .child(
            row()
                .gap(8.0)
                .items_end()
                .child(image(ICON).w(16.0))
                .child(image(ICON).w(32.0))
                .child(image(ICON).w(64.0)),
        )
        .child(
            text("One SVG, drawn at each size")
                .font_size(12.0)
                .color(SUBTLE),
        )
        .child(
            image(
                files
                    .with_untracked(|f| f.first().map(|p| p.image.clone()))
                    .unwrap_or(Image::file(ICON)),
            )
            .size(80.0, 80.0)
            .cover()
            .radius(40.0),
        )
        .child(text("Cover, round").font_size(12.0).color(SUBTLE))
        .child(image(gradient(256, 128)).size(128.0, 64.0).radius(8.0))
        .child(text("Pixels made here").font_size(12.0).color(SUBTLE));
    col()
        .background(BG)
        .color(TEXT)
        .padding(16.0)
        .gap(16.0)
        .border(2.0, move || if over.get() { ACCENT } else { BG })
        .on_drag_enter(move |d| {
            over.set(!d.from_here() && (d.image_mime().is_some() || d.has(&Mime::URI_LIST)))
        })
        .on_drag_leave(move || over.set(false))
        // A picture as it is (a browser's), else files.
        .on_drag_over(|d| d.image_mime().map(Take::new))
        .on_drop_files(move |paths, d| {
            // One of its own, dragged out and back, is here already.
            if d.from_here() {
                return;
            }
            add(paths
                .iter()
                .filter(|p| is_image(p))
                .map(|p| Shown::file(p))
                .collect())
        })
        .on_drop(move |d| {
            if !d.mime().is_image() {
                return;
            }
            let read = d.read(d.mime().clone());
            let name = format!("Dropped {}", d.mime());
            spawn_local(async move {
                if let Some(bytes) = read.await {
                    add(vec![Shown {
                        name,
                        image: Image::bytes(bytes),
                        path: None,
                    }]);
                }
            })
            .detach();
        })
        .child(
            row().grow().gap(16.0).child(side).child(
                col()
                    .grow()
                    .radius(10.0)
                    .background(SURFACE.alpha(0.5))
                    .padding(8.0)
                    .child(preview),
            ),
        )
        .child(
            // As many columns as fit, at least 150 wide each.
            grid()
                .gap(8.0)
                .columns(Tracks::fill(Track::fr(1.0).at_least(150.0)))
                .child(for_each(
                    move || files.get().into_iter().enumerate().collect::<Vec<_>>(),
                    // Made again where another comes to be, as when one is
                    // put somewhere else.
                    |(i, p)| (*i, p.name.clone()),
                    move |(i, p)| thumb(&p, i, files, shown, dragged),
                )),
        )
}

fn gradient(w: u32, h: u32) -> Image {
    let mut px = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
            px.extend([
                (255.0 * u) as u8,
                (255.0 * (1.0 - u)) as u8,
                (255.0 * v) as u8,
                // Fading out to the right, to show transparency is kept.
                (255.0 * (1.0 - 0.7 * u)) as u8,
            ]);
        }
    }
    Image::rgba(w, h, px)
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    let mut files: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    if files.is_empty() {
        let dir = Path::new("/usr/share/backgrounds/fedora-workstation");
        if let Ok(entries) = std::fs::read_dir(dir) {
            let mut found: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            found.sort();
            files = found.into_iter().take(4).collect();
        }
        files.push(ICON.into());
    }
    App::new()
        .window(
            Window::new("oriel-ui gallery")
                .app_id("oriel-ui-gallery")
                .size(860.0, 640.0),
            move || view(files),
        )
        .run()
}
