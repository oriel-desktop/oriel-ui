//! Roles of a crate's own for the library's surfaces: what makes a
//! surface the library draws a layer surface, a lock surface, or whatever
//! else a protocol says a surface can be, said outside the library.
//!
//! A window opened with `Window::with_role` has no xdg-shell role of the
//! library's: its surface is made, given to the role (`SurfaceRole::give`)
//! before anything is committed to it, and from then on drawn as any
//! window's is, with no title bar, edges or background of the library's.
//! The compositor's events for the role's own objects go to the crate (it
//! `listen`s to them), and the crate tells the library what of them it
//! needs: the size (`configured`) and that the compositor closed it
//! (`closed`). Those are kept and handled just after the event the crate
//! was given, so they are in the order the compositor sent them.

use std::cell::RefCell;

use protocols::wayland::client::wl_surface::WlSurface;
use protocols::xdg_shell::client::xdg_popup::XdgPopup;

use crate::WindowRef;

/// What gives a surface of the library's its role.
pub trait SurfaceRole {
    /// Makes `surface` what this role is (its role object, made of the
    /// crate's own globals), for `window`. Nothing has been committed to
    /// it yet. An error leaves the window unopened, and is logged.
    fn give(&self, surface: &WlSurface, window: WindowRef) -> crate::Result<()>;

    /// Whether the surface is committed once with nothing on it, as most
    /// roles ask before their first configure; a lock surface is
    /// configured without it, and may not commit until it has acknowledged that.
    fn commits_first(&self) -> bool {
        true
    }

    /// Makes `popup`, made with no parent, a popup of `window`'s surface,
    /// as layer-shell's `get_popup` does; false where the role can have
    /// none, and the popup is not opened.
    fn adopt(&self, window: WindowRef, popup: &XdgPopup) -> bool {
        let _ = (window, popup);
        false
    }

    /// `window` is closing: what `give` made is to be destroyed, before
    /// its surface is.
    fn gone(&self, window: WindowRef);
}

/// What a crate said of a surface with a role of its own.
pub(crate) enum Said {
    /// Its size, in logical pixels; 0 is the size it was opened at.
    Configured(u32, u32),
    Closed,
}

thread_local! {
    static SAID: RefCell<Vec<(WlSurface, Said)>> = const { RefCell::new(Vec::new()) };
}

/// The compositor configured `surface` (one with a role of the crate's
/// own) `width` × `height` logical pixels, which the crate has
/// acknowledged: it is drawn at that size from its next picture. A size of
/// 0 is the size the window was opened at (`Window::size`).
pub fn configured(surface: &WlSurface, width: u32, height: u32) {
    SAID.with(|s| {
        s.borrow_mut()
            .push((surface.clone(), Said::Configured(width, height)))
    });
}

/// The compositor closed `surface`'s role: the window closes, without
/// asking its `on_close`.
pub fn closed(surface: &WlSurface) {
    SAID.with(|s| s.borrow_mut().push((surface.clone(), Said::Closed)));
}

/// What was said since last asked.
pub(crate) fn take_said() -> Vec<(WlSurface, Said)> {
    SAID.with(|s| std::mem::take(&mut *s.borrow_mut()))
}
