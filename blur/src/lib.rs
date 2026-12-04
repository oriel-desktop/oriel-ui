//! What is behind a window blurred by the compositor
//! (ext-background-effect-v1), where the window's own pixels are
//! translucent: `behind(on, radius)` in the window's view, and
//! `supported()` for the view to be less translucent where the compositor
//! does not blur.
//!
//! It is said of the window's surface outside the library, through
//! `oriel_ui::wayland`: the manager is bound once for the thread
//! (`wayland::global`), and each window that asks has its own effect
//! object, whose region is told just before a picture of the window is
//! committed (`before_commit`), so that a new size and the region that
//! goes with it reach the compositor together. A change of `on` alone
//! has the window drawn again (`WindowRef::redraw`) for that commit.

use std::cell::{Cell, OnceCell};
use std::rc::Rc;

use oriel_ui::wayland::protocols::ext_background_effect_v1::client::{
    ext_background_effect_manager_v1::{self as manager, Capability, ExtBackgroundEffectManagerV1},
    ext_background_effect_surface_v1::ExtBackgroundEffectSurfaceV1,
};
use oriel_ui::wayland::protocols::wayland::client::wl_compositor::WlCompositor;
use oriel_ui::wayland::{before_commit, global, listen_as};
use oriel_ui::{
    IntoValue, Memo, Scope, Signal, Value, current_window, effect, on_cleanup, signal, untrack,
};

thread_local! {
    /// The compositor says it blurs.
    static BLURS: OnceCell<Signal<bool>> = const { OnceCell::new() };
}

fn manager() -> Memo<Option<ExtBackgroundEffectManagerV1>> {
    global(1)
}

/// Whether the compositor blurs, followed from the manager's
/// capabilities, which it tells as soon as it is bound: so this is made
/// (in the thread's own scope) before anything binds it.
fn blurs() -> Signal<bool> {
    BLURS.with(|b| {
        *b.get_or_init(|| {
            Scope::root().run(|| {
                let blurs = signal(false);
                let manager = manager();
                effect(move || {
                    blurs.set_if_changed(false);
                    if let Some(m) = manager.get() {
                        listen_as(&m, manager::decode, move |e| {
                            let manager::Event::Capabilities { flags } = e;
                            blurs.set_if_changed(flags.contains(Capability::BLUR));
                        });
                    }
                });
                blurs
            })
        })
    })
}

/// Whether the compositor says it blurs what is behind a window that
/// asks, followed as a signal is, for a window to be less translucent
/// where it does not. False until the app has connected, and on a
/// compositor without ext-background-effect.
pub fn supported() -> bool {
    blurs().get()
}

/// Has the compositor blur what is behind the window whose view this is
/// made in (a window's or a layer surface's, not a popup's), the whole of
/// its surface, while `on` (a bool, or a signal or closure to follow),
/// for as long as the scope it is called in. It changes nothing of what
/// the window draws, so the window has to be translucent itself
/// (`Window::background`), and where the compositor does not blur
/// (`supported`) what is behind shows through as it is.
///
/// `radius` above 0 rounds the corners of what is blurred (logical
/// pixels), for a surface whose view is one rounded box over all of it
/// (a notification, a card), which would otherwise have blurred square
/// corners showing past its own: the place blurred is made of whole
/// logical pixels, cut in a little within the curve, and worked out
/// again when the window's size changes.
///
/// Once per window: the compositor takes one effect for a surface.
pub fn behind(on: impl IntoValue<bool>, radius: f32) {
    let Some(win) = current_window() else {
        log::warn!("blur::behind is for a window's view");
        return;
    };
    let on: Rc<dyn Fn() -> bool> = match on.into_value() {
        Value::Static(b) => Rc::new(move || b),
        Value::Dynamic(f) => Rc::from(f),
    };
    blurs();
    let manager = manager();
    let compositor: Memo<Option<WlCompositor>> = global(4);
    let surface = win.surface();

    // Turned on or off with nothing else changing: a commit for it.
    let follow = on.clone();
    let mut first = true;
    effect(move || {
        follow();
        if !std::mem::take(&mut first) {
            win.redraw();
        }
    });

    effect(move || {
        let (Some(surface), Some(manager), Some(compositor)) =
            (surface.get(), manager.get(), compositor.get())
        else {
            return;
        };
        let blur = manager.get_background_effect(&surface);
        // What was told last: on, and the size the region was made for
        // (none needed when it is not rounded).
        let told: Cell<Option<(bool, (i32, i32))>> = Cell::new(None);
        let (on, obj) = (on.clone(), blur.clone());
        before_commit(&surface, move || {
            let want = untrack(|| on());
            let size = untrack(|| win.state().size);
            let key = match radius > 0.0 {
                true => (size.0.round() as i32, size.1.round() as i32),
                false => (0, 0),
            };
            if told.replace(Some((want, key))) == Some((want, key)) {
                return;
            }
            tell(&obj, &compositor, want, size, radius);
        });
        on_cleanup(move || blur.destroy());
    });
}

/// Tells `effect` where to blur: nowhere, the whole surface, or a box of
/// `size` rounded by `radius`.
fn tell(
    effect: &ExtBackgroundEffectSurfaceV1,
    compositor: &WlCompositor,
    on: bool,
    size: (f32, f32),
    radius: f32,
) {
    if !on {
        effect.set_blur_region(None);
        return;
    }
    let region = compositor.create_region();
    if radius > 0.0 {
        for [x, y, width, height] in rounded_rect(size, radius) {
            region.add(x, y, width, height);
        }
    } else {
        // Larger than any surface; the compositor cuts it to this one.
        region.add(0, 0, i32::MAX, i32::MAX);
    }
    effect.set_blur_region(Some(&region));
    region.destroy();
}

/// A box of `size` with its corners rounded by `radius`, as rectangles
/// in whole logical pixels: a band for each row of the corners, cut in
/// as far as the curve is there anywhere in that row so that none of it
/// is outside the curve, rows cut in alike taken as one, and the middle.
fn rounded_rect(size: (f32, f32), radius: f32) -> Vec<[i32; 4]> {
    let (w, h) = (size.0.round() as i32, size.1.round() as i32);
    if w <= 0 || h <= 0 {
        return Vec::new();
    }
    let r = radius.min(w as f32 / 2.0).min(h as f32 / 2.0);
    let rows = r.ceil() as i32;
    let mut bands: Vec<(i32, i32, i32)> = Vec::new(); // (from row, rows, inset)
    for y in 0..rows {
        // The curve's distance from the side at the row's edge nearer the
        // middle of the corner, where it is furthest in.
        let dy = r - y as f32;
        let inset = (r - (r * r - dy * dy).max(0.0).sqrt()).ceil() as i32;
        match bands.last_mut() {
            Some((_, n, i)) if *i == inset => *n += 1,
            _ => bands.push((y, 1, inset)),
        }
    }
    let mut out = Vec::with_capacity(bands.len() * 2 + 1);
    for &(y, n, inset) in &bands {
        let width = w - 2 * inset;
        if width > 0 {
            out.push([inset, y, width, n]);
            out.push([inset, h - y - n, width, n]);
        }
    }
    if h > 2 * rows {
        out.push([0, rows, w, h - 2 * rows]);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::rounded_rect;

    #[test]
    fn a_rounded_box_is_bands_and_a_middle() {
        assert_eq!(rounded_rect((10.0, 10.0), 0.0), vec![[0, 0, 10, 10]]);
        let rects = rounded_rect((100.0, 40.0), 8.0);
        // Nothing outside the box, the corners cut, the middle whole.
        for [x, y, w, h] in &rects {
            assert!(*x >= 0 && *y >= 0 && x + w <= 100 && y + h <= 40);
        }
        assert!(rects.iter().all(|r| !(r[0] == 0 && r[1] == 0)));
        assert!(rects.contains(&[0, 8, 100, 24]));
        let area: i32 = rects.iter().map(|r| r[2] * r[3]).sum();
        // A little less than the rounded box's own, since the cut goes
        // as far as the curve anywhere in a row.
        let exact = 100.0 * 40.0 - (4.0 - std::f32::consts::PI) * 64.0;
        assert!((area as f32) < exact && (area as f32) > exact - 100.0 * 2.0);
    }
}
