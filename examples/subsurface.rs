//! A subsurface of the program's own over an element in a box that
//! scrolls, made with the library's connection (`oriel_ui::wayland`): its
//! colour is one pixel the compositor makes (single-pixel-buffer), and
//! before each commit of the window it is put over what of the element
//! shows (`NodeRef::shown`), so it follows the element as it scrolls and
//! is cut off where the box cuts it.
//! `cargo run --example subsurface`

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use oriel_ui::reactive::effect;
use oriel_ui::wayland::protocols::single_pixel_buffer_v1::client::wp_single_pixel_buffer_manager_v1::WpSinglePixelBufferManagerV1;
use oriel_ui::wayland::protocols::viewporter::client::wp_viewporter::WpViewporter;
use oriel_ui::wayland::protocols::wayland::client::{
    wl_compositor::WlCompositor, wl_subcompositor::WlSubcompositor, wl_surface::WlSurface,
};
use oriel_ui::wayland::{before_commit, bind};
use oriel_ui::*;

const BG: Color = Color::hex(0x1e1e2e);
const SURFACE: Color = Color::hex(0x313244);
const TEXT: Color = Color::hex(0xcdd6f4);

/// Puts a subsurface of one colour over what of `hole` shows in `parent`.
fn cover(parent: &WlSurface, hole: Memo<Option<Shown>>) -> Option<()> {
    let compositor: WlCompositor = bind(4)?;
    let subcompositor: WlSubcompositor = bind(1)?;
    let viewporter: WpViewporter = bind(1)?;
    let pixels: WpSinglePixelBufferManagerV1 = bind(1)?;
    let child = compositor.create_surface();
    let sub = subcompositor.get_subsurface(&child, parent);
    sub.place_above(parent);
    let viewport = viewporter.get_viewport(&child);
    // Peach, opaque: each channel is the whole of a u32.
    let peach = pixels.create_u32_rgba_buffer(0xfab3_87ff, 0xb4ff_ffff, 0x8000_0000, u32::MAX);
    let nothing = compositor.create_region();
    child.set_input_region(Some(&nothing));
    // In sync mode what the child is told waits for the window's commit,
    // which comes right after this; it is told only what changed.
    let told = Cell::new(None);
    before_commit(parent, move || {
        let now = hole
            .get_untracked()
            .filter(|s| s.visible)
            .map(|s| s.clip)
            .map(|c| {
                (
                    c.x.round() as i32,
                    c.y.round() as i32,
                    c.w.round() as i32,
                    c.h.round() as i32,
                )
            });
        if told.replace(Some(now)) == Some(now) {
            return;
        }
        match now {
            Some((x, y, w, h)) => {
                sub.set_position(x, y);
                viewport.set_destination(w.max(1), h.max(1));
                child.attach(Some(&peach), 0, 0);
                child.damage_buffer(0, 0, 1, 1);
            }
            None => child.attach(None, 0, 0),
        }
        child.commit();
    });
    Some(())
}

fn view() -> El {
    let hole = NodeRef::new();
    let shown = hole.shown();
    let surface = hole.surface();
    let made = Rc::new(RefCell::new(false));
    effect(move || {
        if let Some(parent) = surface.get()
            && !made.replace(true)
            && cover(&parent, shown).is_none()
        {
            log::warn!("the compositor lacks what the subsurface needs");
        }
    });
    let note = move || match shown.get() {
        Some(s) if s.visible => format!("covered: {}×{} at y {}", s.clip.w, s.clip.h, s.clip.y),
        Some(_) => "scrolled out of sight".into(),
        None => "not placed yet".into(),
    };
    col()
        .size(part(1.0), part(1.0))
        .background(BG)
        .color(TEXT)
        .padding(16.0)
        .gap(12.0)
        .child(text(note))
        .child(
            scroll()
                .grow()
                .radius(8.0)
                .background(SURFACE)
                .padding(16.0)
                .gap(16.0)
                .items_center()
                .child(text("Scroll: the coloured box is a surface of its own."))
                .child(row().h(300.0).no_shrink())
                .child(
                    row()
                        .size(200.0, 120.0)
                        .no_shrink()
                        .border(2.0, TEXT)
                        .node_ref(hole),
                )
                .child(row().h(600.0).no_shrink()),
        )
        .any()
}

fn main() -> oriel_ui::Result<()> {
    env_logger::init();
    App::new()
        .window(
            Window::new("oriel-ui subsurface")
                .app_id("oriel-ui-subsurface")
                .size(420.0, 480.0),
            view,
        )
        .run()
}
