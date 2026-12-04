//! How a layer surface or a popup comes, goes and moves, which oriel
//! draws (oriel-surface-effect-v1): `comes(open, close)` and
//! `glides(on)` in the view of a layer surface, `popup(element, open,
//! close)` around what a popup shows.
//!
//! The compositor is told as soon as the surface is made, before the
//! library commits anything to it but the first empty commit, so the
//! effect a surface opens in is known by the time it has something to
//! show. Without oriel, or with an oriel too old, nothing is told and
//! surfaces come and go at once.

use oriel_ui::wayland::global;
use oriel_ui::wayland::protocols::oriel_surface_effect_v1::client::OrielSurfaceEffectManagerV1;
use oriel_ui::wayland::protocols::wayland::client::wl_surface::WlSurface;
use oriel_ui::{El, Memo, NodeRef, current_window, effect, kind};

/// The effects there are, as the compositor names them.
pub use oriel_ui::wayland::protocols::oriel_surface_effect_v1::oriel_surface_effect_manager_v1::Effect;

fn manager() -> Memo<Option<OrielSurfaceEffectManagerV1>> {
    global(1)
}

/// Says `what` of `surface` once it and the manager are there, and again
/// whenever either is made anew.
fn tell(
    surface: Memo<Option<WlSurface>>,
    what: impl Fn(&OrielSurfaceEffectManagerV1, &WlSurface) + 'static,
) {
    let manager = manager();
    effect(move || {
        if let (Some(surface), Some(manager)) = (surface.get(), manager.get()) {
            what(&manager, &surface);
        }
    });
}

/// Has the layer surface whose view this is made in come in `open` and
/// go in `close`. Once per surface: what is said last holds.
pub fn comes(open: Effect, close: Effect) {
    let Some(win) = current_window() else {
        log::warn!("effect::comes is for a layer surface's view");
        return;
    };
    tell(win.surface(), move |m, s| m.set_effect(s, open, close));
}

/// Has the layer surface whose view this is made in glide to where it is
/// put and to the size it is given while it shows, as windows do,
/// rather than being there at once.
pub fn glides(on: bool) {
    let Some(win) = current_window() else {
        log::warn!("effect::glides is for a layer surface's view");
        return;
    };
    tell(win.surface(), move |m, s| m.set_glide(s, u32::from(on)));
}

/// `element`, what a popup shows (made in its `content`), with the popup
/// coming in `open` and going in `close`.
pub fn popup<K: kind::Boxed>(element: El<K>, open: Effect, close: Effect) -> El<K> {
    let at = NodeRef::new();
    tell(at.surface(), move |m, s| m.set_effect(s, open, close));
    element.node_ref(at)
}
