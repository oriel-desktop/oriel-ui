//! A window's own title bar and edges, for when the compositor does not
//! decorate it (GNOME's does not; oriel's does, unless `ORIEL_UI_CSD` is
//! set). They are elements like any other, put around the window's view:
//! a bar with its title and buttons that moves the window when dragged and
//! maximizes it when double-clicked, and thin edges and corners that resize
//! it. Fullscreen there is neither; maximized, no edges.

use std::rc::Rc;

use crate::app::WindowRef;
use crate::input::{Cursor, Edge};
use crate::reactive::{Signal, memo};
use crate::style::Color;
use crate::theme::{from_theme, theme};
use crate::ui::{Click, Drag, Phase};
use crate::view::{El, choose, col, dynamic, kind, row, show, text};

const BAR: f32 = 34.0;
/// How far in from the window's edge a press resizes it, and how far a corner reaches.
const EDGE: f32 = 4.0;
const CORNER: f32 = 10.0;
/// How far out of the window they reach besides, where the window draws
/// its own frame and its surface has room around it for its shadow, as
/// on most desktops: a grip wider than the window's thin edge, in what
/// looks like the shadow. The surface keeps this much room even where the
/// view casts no shadow.
pub(crate) const OUTSIDE: f32 = 8.0;

/// What the close button shows under the pointer, whatever the theme: the
/// red every desktop has there.
const CLOSE_HOVER: Color = Color::hex(0xc42b1c);

/// `content` with a title bar and edges, shown while `csd` says the window
/// draws its own, on the theme's background. A window whose view draws its
/// title bar itself (`own`) gets only the edges, and nothing under it but
/// `background` if that was given.
pub(crate) fn decorated(
    win: WindowRef,
    csd: Signal<bool>,
    title: Signal<String>,
    own: bool,
    background: Option<Rc<dyn Fn() -> Color>>,
    content: El,
) -> El<kind::Div> {
    let bar = memo(move || !own && csd.get() && !win.state().fullscreen);
    let edges = memo(move || {
        let s = win.state();
        csd.get() && !s.maximized && !s.fullscreen
    });
    let background = background.unwrap_or_else(|| match own {
        true => Rc::new(|| Color::TRANSPARENT),
        false => Rc::new(from_theme(|t| t.background)),
    });
    col()
        .background(move || background())
        .child(show(move || bar.get(), move || title_bar(win, title)))
        .child(content.grow())
        .child(dynamic(move || {
            if edges.get() {
                resize_edges(win, if own { OUTSIDE } else { 0.0 })
            } else {
                Vec::new()
            }
        }))
}

fn button<K: kind::Kind>(
    label: El<K>,
    hover: impl Fn() -> Color + Copy + 'static,
    on_click: impl Fn() + 'static,
) -> El<kind::Div> {
    row()
        .w(46.0)
        .h_full()
        .center()
        .hover(move |l| l.background(hover()))
        // Tab reaches them too.
        .focused(move |l| l.background(hover()))
        .on_click(move |_| on_click())
        // A press on a button that moves stays the button's (a click let go
        // of by moving off it), rather than the title bar's, which would move
        // the window.
        .on_drag(|_| {})
        .child(label)
}

fn title_bar(win: WindowRef, title: Signal<String>) -> El<kind::Div> {
    let theme = theme();
    let ink = move || {
        let active = win.state().active;
        theme.with(|t| if active { t.text } else { t.text_faint })
    };
    let fill = from_theme(|t| t.surface);
    // Minimize: a bar; maximize: a box, two overlapping when maximized; close: a cross.
    let minimize = row().size(10.0, 1.0).background(ink);
    // Made again only when it is maximized or no longer is, not whenever
    // the window's size changes.
    let maximize = choose(
        move || win.state().maximized,
        move |maximized| {
            let square = || row().size(9.0, 9.0).border(1.0, ink);
            if maximized {
                vec![
                    col()
                        .size(11.0, 11.0)
                        .child(
                            row()
                                .size(8.0, 8.0)
                                .border(1.0, ink)
                                .absolute()
                                .top(0.0)
                                .left(3.0),
                        )
                        .child(
                            row()
                                .size(8.0, 8.0)
                                .border(1.0, ink)
                                .background(fill)
                                .absolute()
                                .top(3.0)
                                .left(0.0),
                        ),
                ]
            } else {
                vec![square()]
            }
        },
    );
    row()
        .h(BAR)
        .no_shrink()
        .items_center()
        .clip()
        .background(from_theme(|t| t.surface))
        .color(ink)
        .on_click(move |c: &Click| {
            if c.count == 2 {
                win.set_maximized(!win.state().maximized);
            }
        })
        .on_drag(move |d: &Drag| {
            if d.phase == Phase::Start {
                win.start_move();
            }
        })
        // A title too long for the bar is cut off before the buttons, which stay.
        .child(
            row()
                .grow()
                .min_w(0.0)
                .clip()
                .child(text(title).nowrap().padding(crate::Edges::x(12.0))),
        )
        .child(button(minimize, from_theme(|t| t.hover()), move || {
            win.minimize()
        }))
        .child(button(
            row().child(maximize),
            from_theme(|t| t.hover()),
            move || win.set_maximized(!win.state().maximized),
        ))
        .child(button(
            text("✕").font_size(13.0),
            || CLOSE_HOVER,
            move || win.ask_close(),
        ))
}

/// Eight thin elements along the edges and in the corners, over the rest,
/// reaching `out` out of the window.
fn resize_edges(win: WindowRef, out: f32) -> Vec<El<kind::Div>> {
    use Edge::*;
    let (edge, corner) = (EDGE + out, CORNER + out);
    let place = |side: Edge, el: El<kind::Div>| -> El<kind::Div> {
        let (cursor, el) = match side {
            Top => (
                Cursor::ResizeN,
                el.top(-out).left(CORNER).right(CORNER).h(edge),
            ),
            Bottom => (
                Cursor::ResizeS,
                el.bottom(-out).left(CORNER).right(CORNER).h(edge),
            ),
            Left => (
                Cursor::ResizeW,
                el.left(-out).top(CORNER).bottom(CORNER).w(edge),
            ),
            Right => (
                Cursor::ResizeE,
                el.right(-out).top(CORNER).bottom(CORNER).w(edge),
            ),
            TopLeft => (
                Cursor::ResizeNw,
                el.top(-out).left(-out).size(corner, corner),
            ),
            TopRight => (
                Cursor::ResizeNe,
                el.top(-out).right(-out).size(corner, corner),
            ),
            BottomLeft => (
                Cursor::ResizeSw,
                el.bottom(-out).left(-out).size(corner, corner),
            ),
            BottomRight => (
                Cursor::ResizeSe,
                el.bottom(-out).right(-out).size(corner, corner),
            ),
        };
        el.cursor(cursor).on_drag(move |d: &Drag| {
            if d.phase == Phase::Start {
                win.start_resize(side);
            }
        })
    };
    [
        Top,
        Bottom,
        Left,
        Right,
        TopLeft,
        TopRight,
        BottomLeft,
        BottomRight,
    ]
    .into_iter()
    .map(|e| place(e, row().absolute()))
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reactive::{flush, signal};
    use crate::tree::{self, Kind, NodeId, Tree};

    fn texts(t: &Tree, id: NodeId, out: &mut Vec<String>) {
        for c in t.visible_children(id) {
            if let Kind::Text(tn) = &t.get(c).unwrap().kind {
                out.push(tn.text.clone());
            }
            texts(t, c, out);
        }
    }

    #[test]
    fn a_bar_and_edges_only_while_the_window_draws_its_own() {
        let csd = signal(false);
        let title = signal("Notes".to_string());
        let root = decorated(
            WindowRef::test(),
            csd,
            title,
            false,
            None,
            text("content").any(),
        )
        .into_id();
        let shown = || {
            tree::with(|t| {
                let mut out = Vec::new();
                texts(t, root, &mut out);
                (out, t.visible_children(root).len())
            })
        };
        assert_eq!(shown(), (vec!["content".to_string()], 1));
        csd.set(true);
        flush();
        let (words, children) = shown();
        assert_eq!(words, ["Notes", "✕", "content"]);
        assert_eq!(children, 1 + 1 + 8, "the bar, the content and eight edges");
        title.set("Notes — edited".into());
        flush();
        assert_eq!(shown().0[0], "Notes — edited");
    }

    #[test]
    fn a_window_with_its_own_bar_gets_only_the_edges() {
        let csd = signal(true);
        let title = signal("Notes".to_string());
        let root = decorated(
            WindowRef::test(),
            csd,
            title,
            true,
            None,
            text("content").any(),
        )
        .into_id();
        let shown = tree::with(|t| {
            let mut out = Vec::new();
            texts(t, root, &mut out);
            (out, t.visible_children(root).len())
        });
        assert_eq!(shown, (vec!["content".to_string()], 1 + 8));
    }
}
