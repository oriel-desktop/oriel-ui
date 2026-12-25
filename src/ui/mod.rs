//! One window's or popup's part of the tree: its root, what the pointer and
//! keyboard are doing in it, and its frames.
//!
//! A frame is drawn only when something under its root changed (the tree
//! marks it) or something only this surface knows did (hover, focus). When
//! something moved or may have, it shapes the text that was marked (the
//! style pass goes only where the tree says something is to be looked at),
//! lets Taffy lay out (Taffy keeps what did not change) and places every
//! node in the window with what clips it; a list that finds other rows
//! showing has them made and laid out again. When only how something looks
//! changed (a color, what is hovered), none of that is done. Either way it
//! then paints, leaving out whatever is wholly cut off: each node knows
//! the rect it and all under it may draw in.
//!
//! A popup shown beside a node is a root of its own, drawn by a `Ui` of its
//! own in a surface of its own; a frame hands back the popups of its nodes
//! (`Frame::popups`), with where those nodes are.

pub(crate) mod bar;
mod capture;
pub(crate) mod caret;
pub(crate) mod drop;
mod events;
mod focus;
pub(crate) mod gesture;
pub(crate) mod ime;
mod interaction;
pub(crate) mod list;
mod paint;
pub(crate) mod scroll;
#[cfg(test)]
mod shift;
#[cfg(test)]
mod work;

use std::time::Instant;

use taffy::prelude::{AvailableSpace, Dimension, Size, TaffyMaxContent};

use crate::edit::Laid;
use crate::focus::{Ask, Focus};
use crate::gpu::Instance;
use crate::image::Images;
use crate::input::{Cursor, Mods};
use crate::reactive;
use crate::style::Font;
use crate::text::{self, AtlasFull, TextOptions, TextSystem};
use crate::tree::{
    self, Axis, Kind, NodeId, Placed, Rect, Restyle, ScrollTo, Shaped, Showing, Tree,
};
use crate::view::{El, Placement};

/// How many times a frame lays out again for rows lists made.
const LIST_PASSES: usize = 8;
/// How many times one frame is arranged, at most, as boxes are asked to be
/// shifted while it is.
const SHIFT_PASSES: usize = 8;

/// The most room a popup's surface leaves around its box for shadows
/// (logical pixels a side), so that a mistaken one cannot make it huge.
const MOST_MARGIN: f32 = 128.0;

/// What a frame is laid out in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fit {
    /// A window this big (logical pixels): the root fills it.
    Window(f32, f32),
    /// A window that draws its own frame (`Window::own_title_bar`): the
    /// root is this big, and the surface bigger by the room what is in it
    /// draws outside it (its shadows), as a popup's is.
    Framed(f32, f32),
    /// As big as the root's content wants (a popup).
    Content,
}

/// A popup a frame shows, for a surface of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PopupRequest {
    /// The popup's root.
    pub root: NodeId,
    /// Where the node it belongs to is, in logical pixels of its surface.
    pub anchor: Rect,
    pub placement: Placement,
    pub kind: tree::PopupKind,
}

/// A frame painted.
pub struct Frame {
    pub instances: Vec<Instance>,
    /// The parts of the shapes among them, and their gradients
    /// (`gpu::Renderer::draw`).
    pub parts: Vec<[f32; 4]>,
    /// How big it is, in logical pixels.
    pub size: (f32, f32),
    /// Where the root's box is in it: all of it for a window; for a popup,
    /// inside the room its shadows draw in, which is the popup's window
    /// geometry, what the compositor places and sizes.
    pub content: Rect,
    pub popups: Vec<PopupRequest>,
}

pub use bar::Scrollbar;
pub use events::{Key, Pointer, PointerButton, Response, Wheel};
pub use gesture::{Button, Click, Device, Drag, DragOut, LongPress, Phase, Pinch};
pub use interaction::Interaction;

/// How far a scrolled box is scrolled (down, or to the right for one that
/// scrolls sideways), and how far it can be (logical pixels).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Scrolled {
    pub offset: f32,
    pub max: f32,
}

/// What a surface's last frame left, which the next one starts from.
pub(crate) struct LastFrame {
    /// The nodes with a box, in painting order, as it placed them.
    order: Vec<NodeId>,
    /// What it was laid out in, and how big it came out: a frame for which
    /// nothing moved is painted as that one was placed.
    laid: Option<(Fit, (f32, f32))>,
    /// The room a popup's (or a framed window's) surface leaves around its
    /// root, for what its shadows draw outside it: top, right, bottom,
    /// left. None for any other window.
    margins: [f32; 4],
    /// A canvas in view asked for another frame.
    canvas_animating: bool,
    /// Which fonts there were (`text::fonts`).
    fonts: u64,
}

impl LastFrame {
    /// Before the first frame, with the fonts there are now.
    fn new() -> Self {
        Self {
            order: Vec::new(),
            laid: None,
            margins: [0.0; 4],
            canvas_animating: false,
            fonts: text::fonts(),
        }
    }
}

/// The last click, to tell double and triple clicks.
struct LastClick {
    at: Instant,
    node: NodeId,
    pos: (f32, f32),
    count: u32,
}

pub struct Ui {
    pub root: NodeId,
    /// Where keys go when nothing is focused: the program's view, inside
    /// what the library put around it.
    key_root: NodeId,
    /// What its last frame left.
    pub(crate) last: LastFrame,
    /// Something only this surface knows changed: it is drawn again.
    dirty: bool,
    /// The states last told to the elements an `Interaction` follows.
    told: interaction::Told,

    /// The surface has the keyboard.
    window_focused: bool,
    /// Where the keyboard focus is.
    focus: focus::State,
    /// What an input method is composing.
    ime: ime::State,
    /// The modifiers held at the last key, for shift-clicking.
    mods: Mods,
    /// What had the focus when the key that is held was pressed.
    key_on: Option<NodeId>,
    /// What an input asked of the clipboard last, read and put there.
    pasting: Option<crate::Task<()>>,

    /// Where the mouse is, what it is over and what it pressed.
    mouse: events::Mouse,
    /// The press that has the mouse, and how presses were counted.
    capture: capture::State,
    /// Text being selected with the mouse.
    select: events::Select,
    /// The fingers and touchpad, and the gestures they make.
    pointers: gesture::Pointers,
    /// The scrolled boxes that move by themselves, and where the wheel's
    /// moves go.
    scroll: scroll::State,
    /// The scrollbars that show.
    bars: bar::State,
    /// Where a drag another program brings would go, until it leaves or
    /// what was let go of comes.
    drop: Option<drop::Dragging>,
}

/// An image's size: its own, or what it is given, keeping its proportions
/// when given one side.
fn measure_image(natural: Option<(f32, f32)>, known: Size<Option<f32>>) -> Size<f32> {
    let (w0, h0) = natural.unwrap_or((0.0, 0.0));
    let (width, height) = match (known.width, known.height) {
        (Some(w), Some(h)) => (w, h),
        (Some(w), None) => (w, if w0 > 0.0 { w * h0 / w0 } else { 0.0 }),
        (None, Some(h)) => (if h0 > 0.0 { h * w0 / h0 } else { 0.0 }, h),
        (None, None) => (w0, h0),
    };
    Size { width, height }
}

/// A length, if it is one (not auto or a percentage).
fn length(raw: taffy::CompactLength) -> Option<f32> {
    (raw.tag() == taffy::CompactLength::LENGTH_TAG).then(|| raw.value())
}

/// The widest a leaf's content may be, as its `max_w` (which is of its
/// border box) says: Taffy measures a leaf before it holds it to that, so
/// text has to be told to wrap there itself.
fn content_max_width(style: &taffy::Style) -> Option<f32> {
    let max = length(style.max_size.width.into_raw())?;
    let side = |l: taffy::LengthPercentage| length(l.into_raw()).unwrap_or(0.0);
    Some(
        (max - side(style.padding.left)
            - side(style.padding.right)
            - side(style.border.left)
            - side(style.border.right))
        .max(0.0),
    )
}

fn measure(
    ts: &mut TextSystem,
    shaped: &mut Shaped,
    known: Size<Option<f32>>,
    avail: Size<AvailableSpace>,
    limit: Option<f32>,
) -> Size<f32> {
    if let (Some(width), Some(height)) = (known.width, known.height) {
        return Size { width, height };
    }
    let width = if shaped.layout.shrinks() {
        let room = known.width.or(match avail.width {
            AvailableSpace::Definite(w) => Some(w),
            AvailableSpace::MinContent => Some(0.0),
            AvailableSpace::MaxContent => None,
        });
        match (room, limit) {
            (Some(r), Some(l)) => Some(r.min(l)),
            (r, l) => r.or(l),
        }
    } else {
        None
    };
    let (w, h) = shaped.lay(ts, width);
    Size {
        width: known.width.unwrap_or(w + shaped.caret),
        height: known.height.unwrap_or(h.max(shaped.line_height)),
    }
}

/// Shapes `text` in `font`, and after it `spans`, each in its own.
pub(crate) fn shape(
    ts: &mut TextSystem,
    text: &str,
    font: &Font,
    spans: Vec<(String, Font)>,
    layout: TextOptions,
    caret: f32,
) -> Shaped {
    let runs: Vec<(&str, &Font)> = std::iter::once((text, font))
        .chain(spans.iter().map(|(t, f)| (t.as_str(), f)))
        .collect();
    Shaped {
        buffer: ts.buffer(&runs, layout),
        font: font.clone(),
        spans,
        layout,
        caret,
        line_height: font.line_height.unwrap_or(font.size * 1.25),
        fonts: text::fonts(),
        laid: None,
    }
}

/// What an input shows, and how.
fn shown_text(inp: &tree::InputNode) -> (String, Showing) {
    match &inp.edit.preedit {
        Some(p) if !p.text.is_empty() => {
            let at = inp.edit.cursor;
            let mut shown = inp.value.clone();
            shown.insert_str(at, &p.text);
            let showing = Showing::Preedit {
                at,
                len: p.text.len(),
                cursor: p.cursor.as_ref().map(|c| (at + c.start, at + c.end)),
            };
            (shown, showing)
        }
        _ if inp.value.is_empty() && !inp.placeholder.is_empty() => {
            (inp.placeholder.clone(), Showing::Placeholder)
        }
        _ => (inp.value.clone(), Showing::Value),
    }
}

/// Works out the fonts under `id`, shapes text whose text or font changed,
/// and asks for the sizes of images not yet known. Only what was marked
/// (`Tree::restyle`) is looked at, and what is above it for its font; `all`
/// is set under a node whose whole subtree was. Says whether something is
/// still to be looked at (an image whose size is not known yet).
fn style(
    t: &mut Tree,
    id: NodeId,
    inherited: &Font,
    all: bool,
    ts: &mut TextSystem,
    images: &mut Images,
) -> bool {
    let Some(n) = t.nodes.get(id) else {
        return false;
    };
    if !all && n.restyle == Restyle::Clean {
        return false;
    }
    let all = all || n.restyle == Restyle::Subtree;
    let own = all || n.restyle == Restyle::Own;
    let font = n.font(inherited);
    // A text is shaped again when one of its spans is marked too, which
    // marks it as having something under it.
    let spans = matches!(n.kind, Kind::Text(_)).then(|| {
        let spans = n.link.children.iter().map(|&c| &t.nodes[c]);
        spans
            .filter_map(|c| match &c.kind {
                Kind::Span(sp) => Some((sp.text.clone(), c.font(&font))),
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    let n = &mut t.nodes[id];
    let mut relayout = false;
    let mut waiting = false;
    match &mut n.kind {
        Kind::Text(tn) => {
            let spans = spans.unwrap_or_default();
            if tn.shaped.as_ref().is_none_or(|s| {
                s.font != font
                    || s.fonts != text::fonts()
                    || s.layout != tn.layout
                    || s.spans != spans
            }) {
                tn.shaped = Some(shape(ts, &tn.text, &font, spans, tn.layout, 0.0));
                // What was selected may be other text now, or none.
                if let Some(sel) = &mut tn.select {
                    *sel = Default::default();
                }
                relayout = true;
            }
        }
        _ if !own => {}
        Kind::Input(inp) => {
            // An edit the program did not take may have left the cursor past the end.
            inp.edit.clamp(&inp.value);
            let mut shaped = inp.shown.iter().chain(&inp.value_shaped);
            if inp.font != font || shaped.any(|s| s.fonts != text::fonts()) {
                inp.font = font.clone();
                inp.shown = None;
                inp.value_shaped = None;
            }
            if inp.shown.is_none() {
                let (text, showing) = shown_text(inp);
                let masked = inp.password && showing != Showing::Placeholder;
                let laid = Laid::new(&text, masked);
                inp.shown = Some(shape(
                    ts,
                    laid.text(),
                    &font,
                    Vec::new(),
                    inp.layout(),
                    inp.caret.width.max(0.0),
                ));
                inp.shown_text = text;
                inp.showing = showing;
                relayout = true;
            }
        }
        Kind::Image(img) if img.natural.is_none() => {
            img.natural = images.natural(&img.image);
            relayout |= img.natural.is_some();
            waiting = img.natural.is_none();
        }
        _ => {}
    }
    if relayout && let Some(tn) = n.link.taffy {
        t.taffy.mark_dirty(tn).expect("taffy node");
    }
    let children = t.nodes[id].link.children.clone();
    let mut below = false;
    for c in children {
        below |= style(t, c, &font, all, ts, images);
    }
    t.nodes[id].restyle = match (waiting, below) {
        (true, _) => Restyle::Own,
        (false, true) => Restyle::Below,
        (false, false) => Restyle::Clean,
    };
    waiting || below
}

fn layout(t: &mut Tree, root: NodeId, space: Size<AvailableSpace>, ts: &mut TextSystem) {
    let Tree { taffy, nodes, .. } = t;
    let Some(root) = nodes.get(root).and_then(|n| n.link.taffy) else {
        return;
    };
    taffy
        .compute_layout_with_measure(root, space, |input, _, ctx, style| {
            let kind = ctx
                .and_then(|&mut id| nodes.get_mut(id))
                .map(|n| &mut n.kind);
            let limit = content_max_width(style);
            taffy::compute_leaf_layout(
                input,
                style,
                |_, _| 0.0,
                |known, avail| {
                    crate::counts::add(|c| c.measured += 1);
                    match kind {
                        Some(Kind::Text(tn)) => match &mut tn.shaped {
                            Some(s) => measure(ts, s, known, avail, limit),
                            None => Size::ZERO,
                        },
                        Some(Kind::Input(inp)) => match &mut inp.shown {
                            Some(s) => measure(ts, s, known, avail, limit),
                            None => Size::ZERO,
                        },
                        Some(Kind::Image(img)) => measure_image(img.natural, known),
                        _ => Size::ZERO,
                    }
                },
            )
        })
        .expect("layout");
}

/// Puts a text's spans where their glyphs are: `runs` are the boxes of its
/// buffer's runs (`TextSystem::run_boxes`), the first its own text's, from
/// `origin`. A span is cut off as its text is.
fn place_spans(t: &mut Tree, text: NodeId, runs: &[(usize, Rect)], origin: (f32, f32)) {
    let Placed {
        clip, round_clip, ..
    } = t.nodes[text].placed;
    let spans: Vec<NodeId> = (t.nodes[text].link.children.iter().copied())
        .filter(|&c| matches!(t.nodes[c].kind, Kind::Span(_)))
        .collect();
    for (i, c) in spans.into_iter().enumerate() {
        let n = &mut t.nodes[c];
        let boxes: Vec<Rect> = runs
            .iter()
            .filter(|(run, _)| *run == i + 1)
            .map(|(_, b)| Rect {
                x: b.x + origin.0,
                y: b.y + origin.1,
                ..*b
            })
            .collect();
        let all = boxes.iter().copied().reduce(|a, b| a.union(&b));
        n.placed = Placed {
            rect: all.unwrap_or_default(),
            clip,
            round_clip,
            ..Placed::default()
        };
        if let Kind::Span(sp) = &mut n.kind {
            sp.boxes = boxes;
        }
    }
}

/// What placing found.
#[derive(Default)]
struct Placing {
    order: Vec<NodeId>,
    /// Lists whose rows are not the ones that show.
    lists: Vec<NodeId>,
    /// Boxes that scrolled, or can scroll further or less far, whose bars
    /// now show.
    woke: Vec<NodeId>,
    /// Shapes whose box is another size, with the size to tell them.
    shapes: Vec<(crate::shape::BoxSize, (f32, f32))>,
}

/// How much room a popup's surface needs around its box `content`, top,
/// right, bottom and left, for what the nodes placed in it (`order`) draw
/// outside their boxes: their outer shadows and the parts their shapes
/// add, as far as what they are in lets them. Text is not counted: what of
/// its ink goes out of its box is little, and its box is in the popup.
fn shadow_room(t: &Tree, order: &[NodeId], content: Rect) -> [f32; 4] {
    let drawn = order.iter().fold(content, |r, &id| {
        let n = &t.nodes[id];
        r.union(&n.drawn().intersect(&n.placed.clip))
    });
    // A little is let go so that rounding cannot make it a pixel more
    // one pass and less the next.
    let room = |d: f32| (d - 0.01).ceil().clamp(0.0, MOST_MARGIN);
    [
        room(content.y - drawn.y),
        room(drawn.x + drawn.w - (content.x + content.w)),
        room(drawn.y + drawn.h - (content.y + content.h)),
        room(content.x - drawn.x),
    ]
}

/// Puts `id` and what is under it where they are in the window; returns
/// what they may draw in (`Placed::extent`).
fn place(
    t: &mut Tree,
    id: NodeId,
    origin: (f32, f32),
    clip: Rect,
    round: Option<(Rect, crate::geom::Corners)>,
    ts: &mut TextSystem,
    out: &mut Placing,
) -> Option<Rect> {
    let tn = t.nodes.get(id).and_then(|n| n.link.taffy)?;
    let l = *t.taffy.layout(tn).expect("layout");
    let children = t.visible_children(id);
    let n = &t.nodes[id];
    let axis = n.scroll_axis();
    let mut max_scroll = 0.0;
    if let Some(axis) = axis {
        // How far its children reach from its top (or left), with the
        // margin each keeps after it, as a browser counts it.
        let far = children
            .iter()
            .filter_map(|&c| t.nodes[c].link.taffy)
            .map(|c| t.taffy.layout(c).expect("layout"))
            .map(|cl| match axis {
                Axis::Y => cl.location.y + cl.size.height + cl.margin.bottom,
                Axis::X => cl.location.x + cl.size.width + cl.margin.right,
            })
            .fold(0.0, f32::max);
        max_scroll = match axis {
            Axis::Y => far + l.padding.bottom - (l.size.height - l.border.bottom),
            Axis::X => far + l.padding.right - (l.size.width - l.border.right),
        }
        .max(0.0);
    }
    let text_reach = t.text_shadow_reach(id);
    let moving = n.scroller().is_some_and(|s| s.motion.is_some());
    let n = &mut t.nodes[id];
    let shift = n
        .scroller_mut()
        .map_or(0.0, |s| std::mem::take(&mut s.shift));
    let offset = n.paint.offset;
    let p = &mut n.placed;
    p.rect = Rect {
        x: origin.0 + l.location.x + offset.0,
        y: origin.1 + l.location.y + offset.1,
        w: l.size.width,
        h: l.size.height,
    };
    p.border = [l.border.top, l.border.right, l.border.bottom, l.border.left];
    let inner = p.rect.inset(p.border);
    p.content = inner.inset([
        l.padding.top,
        l.padding.right,
        l.padding.bottom,
        l.padding.left,
    ]);
    p.clip = clip;
    p.round_clip = round;
    let clips = n.paint.clips || axis.is_some();
    if clips {
        p.child_clip = clip.intersect(&inner);
        p.child_round = if n.paint.radius.is_round() {
            Some((inner, n.paint.radius.inside(p.border)))
        } else {
            round
        };
    } else {
        p.child_clip = clip;
        p.child_round = round;
    }
    let mut shifted = 0.0;
    if axis.is_some() {
        let was = std::mem::replace(&mut p.max_scroll, max_scroll);
        // Before it is kept to its ends: what came above what it shows, or
        // went from there, moved those as well.
        if shift != 0.0 {
            let to = scroll::shifted(p.scroll, was, max_scroll, shift);
            shifted = to - std::mem::replace(&mut p.scroll, to);
        }
        // One that moves by itself may be past an end for a while: its
        // motion takes it back.
        if !moving {
            p.scroll = p.scroll.clamp(0.0, max_scroll);
        }
    }
    let (rect, content, scroll, child_clip, child_round) =
        (p.rect, p.content, p.scroll, p.child_clip, p.child_round);
    let placed = *p;
    if shift != 0.0
        && let Some(m) = n.scroller_mut().and_then(|s| s.motion.as_mut())
    {
        m.shifted(shifted, scroll, max_scroll);
    }
    let woke = n
        .scroller_mut()
        .is_some_and(|s| bar::moved(&mut s.bar, &placed));
    if let Some(s) = n.paint.shape.as_deref_mut()
        && s.told != Some((rect.w, rect.h))
    {
        s.told = Some((rect.w, rect.h));
        out.shapes.push((s.size, (rect.w, rect.h)));
    }
    let mut extent = n.drawn();
    let mut runs = None;
    let is_list = matches!(n.kind, Kind::List(_));
    // Text is drawn as big as it is, though its box be smaller; a glyph's
    // ink may go a little out of its line, and its shadow out of that.
    if let Kind::Text(tn) = &mut n.kind
        && let Some(shaped) = &mut tn.shaped
    {
        let (w, h) = shaped.lay(ts, shaped.layout.fills().then_some(content.w));
        let ink = Rect {
            x: content.x,
            y: content.y,
            w,
            h,
        };
        extent = extent.union(&ink.grown(shaped.buffer.largest() + text_reach));
        if !shaped.spans.is_empty() {
            runs = Some(TextSystem::run_boxes(&shaped.buffer));
        }
    } else if let Kind::Canvas(cn) = &n.kind
        && !clips
        && !cn.bounds.is_empty()
    {
        extent = extent.union(&cn.bounds.moved(content.origin()));
    }
    if let Some(runs) = runs {
        place_spans(t, id, &runs, (content.x, content.y));
    }
    if woke && bar::wake(t, id) {
        out.woke.push(id);
    }
    if is_list && list::place(t, id) {
        out.lists.push(id);
    }
    out.order.push(id);
    let child_origin = match axis {
        Some(Axis::X) => (rect.x - scroll, rect.y),
        _ => (rect.x, rect.y - scroll),
    };
    for c in children {
        let under = place(t, c, child_origin, child_clip, child_round, ts, out);
        // What it cuts off does not draw outside it.
        if let Some(under) = under
            && !clips
        {
            extent = extent.union(&under);
        }
    }
    t.nodes[id].placed.extent = extent;
    Some(extent)
}

/// What of `id` scrolling it into view shows: all of it, but for a
/// multiline input, which may be taller than the box it scrolls in, its
/// cursor's line with as much room either side as the input has inside
/// its edges, so that the line typed on and moved to shows.
fn into_view(t: &mut Tree, id: NodeId, ts: &mut TextSystem) -> Rect {
    let n = &mut t.nodes[id];
    let pl = n.placed;
    let Kind::Input(inp) = &mut n.kind else {
        return pl.rect;
    };
    if !inp.multiline {
        return pl.rect;
    }
    let (_, _, Some((x, top, h))) = paint::caret_spot(inp, pl.content.w, None, ts) else {
        return pl.rect;
    };
    let (c, r) = (pl.content, pl.rect);
    let (above, before) = (c.y - r.y, c.x - r.x);
    let (below, after) = (r.y + r.h - c.y - c.h, r.x + r.w - c.x - c.w);
    let line = Rect {
        x: c.x + x - before,
        y: c.y + top - above,
        w: before + inp.caret.width.max(1.0) + after,
        h: above + h + below,
    };
    // Kept to the input, so that it does not ask for more than it shows.
    line.intersect(&r)
}

/// Scrolls the boxes `id` is in, nearest first, as little as shows `r` (in
/// the surface, where it is placed now); says whether any moved.
fn scroll_into_view(t: &mut Tree, id: NodeId, mut r: Rect) -> bool {
    let mut moved = false;
    let mut at = id;
    while let Some(b) = t.box_parent(at) {
        at = b;
        let n = &mut t.nodes[b];
        let Some(axis) = n.scroll_axis() else {
            continue;
        };
        let p = &mut n.placed;
        let inner = p.rect.inset(p.border);
        // Where it and the box begin, and how long they are, the way the box scrolls.
        let (lo, len, box_lo, box_len) = match axis {
            Axis::Y => (r.y, r.h, inner.y, inner.h),
            Axis::X => (r.x, r.w, inner.x, inner.w),
        };
        let by = if lo < box_lo {
            lo - box_lo
        } else if lo + len > box_lo + box_len {
            // Its start stays in view when it is longer than the box.
            (lo + len - box_lo - box_len).min(lo - box_lo)
        } else {
            // Already in view: a box pulled past an end, which its spring
            // is taking back, is left to it rather than put back at once.
            continue;
        };
        let to = (p.scroll + by).clamp(0.0, p.max_scroll);
        if to != p.scroll {
            match axis {
                Axis::Y => r.y -= to - p.scroll,
                Axis::X => r.x -= to - p.scroll,
            }
            p.scroll = to;
            moved = true;
            if let Some(s) = n.scroller_mut() {
                s.motion = None;
            }
            list::asked(n);
        }
    }
    moved
}

/// Takes the focus and scrolling asked for nodes placed under `root`;
/// returns the node to focus, and whether anything scrolled. What was
/// asked for nodes of other surfaces is left for their frames.
fn take_requests(t: &mut Tree, root: NodeId, ts: &mut TextSystem) -> (Option<(NodeId, Ask)>, bool) {
    let mut focus = None;
    for (f, ask) in std::mem::take(&mut t.focus_requests) {
        if t.placed_under(f, root) {
            // The last asked has it.
            focus = Some((f, ask));
        } else if t.root_of(f) != Some(root) && t.get(f).is_some() {
            t.focus_requests.push((f, ask));
        }
    }
    if let Some((f, Ask::Take)) = focus {
        t.scroll_requests.push((f, ScrollTo::IntoView));
    }
    let mut moved = false;
    for (id, to) in std::mem::take(&mut t.scroll_requests) {
        if !t.placed_under(id, root) {
            // Another surface's, or not in one yet; one with no box is dropped.
            if t.root_of(id) != Some(root) && t.get(id).is_some() {
                t.scroll_requests.push((id, to));
            }
            continue;
        }
        moved |= match to {
            ScrollTo::Offset(y) => {
                let n = &mut t.nodes[id];
                if let Some(s) = n.scroller_mut() {
                    s.motion = None;
                }
                list::asked(n);
                let p = &mut n.placed;
                let y = y.clamp(0.0, p.max_scroll);
                let changed = y != p.scroll;
                p.scroll = y;
                changed
            }
            ScrollTo::IntoView => {
                let r = into_view(t, id, ts);
                scroll_into_view(t, id, r)
            }
            ScrollTo::End => {
                let n = &mut t.nodes[id];
                if let Some(s) = n.scroller_mut() {
                    s.motion = None;
                }
                // A list goes on to its end as its rows are made and measured.
                let list = list::to_end(n);
                let p = &mut n.placed;
                let changed = p.scroll != p.max_scroll;
                p.scroll = p.max_scroll;
                changed || list
            }
        };
    }
    if moved {
        t.mark(root);
    }
    (focus, moved)
}

impl Ui {
    /// A surface showing `root`, which becomes a root of the tree.
    pub fn new<K: crate::kind::Kind>(root: El<K>) -> Self {
        let root = root.into_id();
        tree::with(|t| t.set_root(root));
        Self {
            root,
            key_root: root,
            last: LastFrame::new(),
            dirty: true,
            told: Default::default(),
            window_focused: false,
            focus: Default::default(),
            ime: Default::default(),
            mods: Mods::default(),
            key_on: None,
            pasting: None,
            mouse: Default::default(),
            capture: Default::default(),
            select: Default::default(),
            pointers: Default::default(),
            scroll: Default::default(),
            bars: Default::default(),
            drop: None,
        }
    }

    /// A window showing `root`, which holds `view`, the program's own, which
    /// takes the keys when nothing is focused.
    pub fn with_view(root: El, view: NodeId) -> Self {
        Self {
            key_root: view,
            ..Self::new(root)
        }
    }

    /// For a popup's root, which the tree already has.
    pub fn for_root(root: NodeId) -> Self {
        Self::new(El::<crate::kind::Any>::from_id(root))
    }

    /// Something it shows changed since its last frame.
    pub fn needs_frame(&self) -> bool {
        self.dirty || self.last.fonts != text::fonts() || tree::with(|t| t.is_dirty(self.root))
    }

    pub fn redraw(&mut self) {
        self.dirty = true;
    }

    /// Lays out the root as `fit` says and paints it at `scale`. When
    /// nothing changed but how things look (a color that follows a signal,
    /// what is hovered or focused), it is painted as the last frame placed it.
    pub fn frame(
        &mut self,
        fit: Fit,
        scale: f32,
        ts: &mut TextSystem,
        images: &mut Images,
    ) -> Frame {
        let root = self.root;
        if std::mem::replace(&mut self.last.fonts, text::fonts()) != self.last.fonts {
            tree::with(|t| {
                t.restyle(root, Restyle::Subtree);
                t.mark(root);
            });
        }
        let mut size = self.arrange(fit, scale, ts, images);
        // Told where a box is scrolled, or drawing what shows there, the
        // program found how high it is and asked for the box to be shifted
        // by as much: what is drawn is already where that puts it.
        for pass in 1..=SHIFT_PASSES {
            if !self.shift_wanted() {
                break;
            }
            if pass == SHIFT_PASSES {
                log::warn!("a box kept being shifted as it was drawn; drawn as it is");
                break;
            }
            size = self.arrange(fit, scale, ts, images);
        }

        let mut painter = paint::Painter::new(scale, size.1);
        for attempt in 0..2 {
            painter.out.clear();
            painter.parts.clear();
            ts.next_frame();
            match self.paint_all(&mut painter, ts, images) {
                Ok(()) => break,
                Err(AtlasFull) if attempt == 0 => ts.reset_atlas(),
                Err(AtlasFull) => log::warn!("the glyph atlas cannot hold one frame's text"),
            }
        }
        let popups = tree::with(|t| {
            t.popups
                .iter()
                .filter(|p| t.root_of(p.owner) == Some(root))
                .map(|p| {
                    let owner = &t.nodes[p.owner];
                    PopupRequest {
                        root: p.root,
                        anchor: owner.placed.rect,
                        placement: p.placement,
                        kind: p.kind,
                    }
                })
                .collect()
        });
        let [top, right, bottom, left] = self.last.margins;
        Frame {
            instances: painter.out,
            parts: painter.parts,
            size,
            content: Rect {
                x: left,
                y: top,
                w: size.0 - left - right,
                h: size.1 - top - bottom,
            },
            popups,
        }
    }

    /// Puts everything under the root where it is to be drawn, if anything
    /// changed, and has the canvases drawn; returns how big the surface is.
    fn arrange(
        &mut self,
        fit: Fit,
        scale: f32,
        ts: &mut TextSystem,
        images: &mut Images,
    ) -> (f32, f32) {
        self.dirty = false;
        let root = self.root;
        self.tell_states();
        reactive::flush();
        // Once it is known what is written into now; what ending a
        // composition changes is in this frame.
        self.drain_ime_resets();
        self.let_go_of_composition();
        reactive::flush();
        let moved = tree::with(|t| t.take_repaint(root));
        let size = match self.last.laid {
            Some((was, size)) if was == fit && !moved => size,
            _ => {
                let size = self.lay_out(fit, ts, images);
                self.last.laid = Some((fit, size));
                size
            }
        };
        // Told whether or not it was laid out again: the scale may be
        // all that changed, or a ref may have just begun to follow.
        crate::view::tell_shown(root, scale);
        self.mouse.hit = self.mouse.at.and_then(|(x, y)| self.hit_test(x, y));
        // What moved may have come under the pointer or gone from under
        // it; told now, it is drawn in the next frame.
        self.tell_states();
        self.sync_canvases(scale);
        size
    }

    /// A box here was asked to be shifted since it was placed.
    fn shift_wanted(&self) -> bool {
        tree::with(|t| {
            let boxes = self
                .last
                .order
                .iter()
                .filter_map(|&id| t.get(id)?.scroller());
            boxes.into_iter().any(|s| s.shift != 0.0)
        })
    }

    /// Shapes what changed, lays out and places everything under the root,
    /// has lists make the rows that show and does the focusing and
    /// scrolling asked for; returns how big the surface is.
    fn lay_out(&mut self, fit: Fit, ts: &mut TextSystem, images: &mut Images) -> (f32, f32) {
        let root = self.root;
        let mut size = (0.0, 0.0);
        for pass in 0..LIST_PASSES {
            let margins = &mut self.last.margins;
            let (lists, shapes, focus, scrolled, remargined) = tree::with(|t| {
                let Some(rt) = t.get(root).and_then(|n| n.link.taffy) else {
                    return (Vec::new(), Vec::new(), None, false, false);
                };
                let space = match fit {
                    Fit::Window(w, h) | Fit::Framed(w, h) => {
                        let want = Size {
                            width: Dimension::length(w),
                            height: Dimension::length(h),
                        };
                        if t.taffy.style(rt).expect("root").size != want {
                            t.set_style(root, |s| s.size = want);
                        }
                        Size {
                            width: AvailableSpace::Definite(w),
                            height: AvailableSpace::Definite(h),
                        }
                    }
                    Fit::Content => Size::MAX_CONTENT,
                };
                // After the root was given its size, which marks it.
                t.take_dirty(root);
                style(t, root, &Font::default(), false, ts, images);
                layout(t, root, space, ts);
                // A popup's root (or a framed window's) is placed inside
                // the room the last pass found its shadows need, and
                // nothing cuts it off but what is in it: what shows is the
                // surface.
                let (w, h) = match fit {
                    Fit::Window(w, h) | Fit::Framed(w, h) => (w, h),
                    Fit::Content => {
                        let l = t.taffy.layout(rt).expect("root").size;
                        (l.width.ceil().max(1.0), l.height.ceil().max(1.0))
                    }
                };
                let roomy = !matches!(fit, Fit::Window(..));
                if !roomy {
                    *margins = [0.0; 4];
                }
                let [top, right, bottom, left] = *margins;
                size = (left + w + right, top + h + bottom);
                let content = Rect {
                    x: left,
                    y: top,
                    w,
                    h,
                };
                let clip = if roomy { content.grown(1e5) } else { content };
                let mut out = Placing::default();
                place(t, root, (content.x, content.y), clip, None, ts, &mut out);
                let remargined = roomy && {
                    let now = shadow_room(t, &out.order, content);
                    let changed = now != *margins;
                    *margins = now;
                    changed
                };
                let (focus, scrolled) = take_requests(t, root, ts);
                self.last.order = out.order;
                for id in out.woke {
                    if !self.bars.shown.contains(&id) {
                        self.bars.shown.push(id);
                    }
                }
                (out.lists, out.shapes, focus, scrolled, remargined)
            });
            if let Some((f, ask)) = focus {
                self.asked(f, ask);
            }
            // Shapes say their parts for the boxes they now have, which is
            // only painted, unless one changed something else besides.
            let reshaped = !shapes.is_empty();
            for (size, now) in shapes {
                size.set(Some(now));
            }
            let again = reshaped && {
                reactive::flush();
                tree::with(|t| t.take_repaint(root))
            };
            if lists.is_empty() && !scrolled && !again && !remargined {
                break;
            }
            if pass + 1 == LIST_PASSES {
                log::warn!("lists or scrolling kept changing; drawn as they are");
                break;
            }
            for l in lists {
                list::sync(l);
            }
            reactive::flush();
        }
        self.take_row();
        self.let_go_of_gone();
        if self.focus.node.is_some() {
            self.note_place();
        }
        crate::counts::add(|c| c.layouts += 1);
        self.tell_scrolled();
        size
    }

    /// Calls the `on_scroll` handlers of the boxes whose scrolling changed.
    /// What they change is drawn in the next frame, unless they ask for a
    /// box to be shifted: then all of it is in this one.
    fn tell_scrolled(&self) {
        let calls: Vec<_> = tree::with(|t| {
            self.last
                .order
                .iter()
                .filter_map(|&id| {
                    let n = t.nodes.get_mut(id)?;
                    let now = Scrolled {
                        offset: n.placed.scroll.clamp(0.0, n.placed.max_scroll),
                        max: n.placed.max_scroll,
                    };
                    let s = n.scroller_mut().filter(|s| !s.on_scroll.is_empty())?;
                    (s.told != Some(now)).then(|| {
                        s.told = Some(now);
                        (s.on_scroll.clone(), now)
                    })
                })
                .collect()
        });
        if !calls.is_empty() {
            for (handlers, s) in calls {
                handlers.iter().for_each(|f| f(&s));
            }
            reactive::flush();
        }
    }

    /// What the pointer at (x, y) is over: the topmost node with a box, or,
    /// on a text, the span under it if that takes the pointer.
    fn hit_test(&self, x: f32, y: f32) -> Option<NodeId> {
        let over = |n: &tree::Node| {
            let p = &n.placed;
            !n.interact.through
                && n.holds(x, y)
                && p.clip.contains(x, y)
                && p.round_clip.is_none_or(|(r, _)| r.contains(x, y))
        };
        tree::with(|t| {
            let id = self
                .last
                .order
                .iter()
                .rev()
                .copied()
                .find(|&id| t.get(id).is_some_and(over))?;
            let span = t.nodes[id].link.children.iter().copied().find(|&c| {
                let n = &t.nodes[c];
                matches!(&n.kind, Kind::Span(sp) if sp.boxes.iter().any(|b| b.contains(x, y)))
                    && n.takes_pointer()
                    && over(n)
            });
            Some(span.unwrap_or(id))
        })
    }

    /// The node and those above it, nearest first, but for what is
    /// disabled: what the pointer or keys at `id` go to, which is what is
    /// above a disabled node as though it took nothing.
    fn chain(t: &Tree, id: Option<NodeId>) -> Vec<NodeId> {
        let mut path = Self::path(t, id);
        path.drain(..Self::inert(t, &path));
        path
    }

    /// The node and every one above it, nearest first, disabled or not:
    /// what scrolls, which a disabled box still does.
    fn path(t: &Tree, id: Option<NodeId>) -> Vec<NodeId> {
        std::iter::successors(id.filter(|&i| t.get(i).is_some()), |&i| t.box_parent(i)).collect()
    }

    /// How many of a path, from its start, are disabled or under one that is.
    fn inert(t: &Tree, path: &[NodeId]) -> usize {
        path.iter()
            .rposition(|&i| t.nodes[i].interact.disabled)
            .map_or(0, |p| p + 1)
    }

    /// Lets go of what was focused, pressed or being selected if it is
    /// gone or disabled. The focus goes to the nearest above it that is
    /// still there and not disabled, or else where `focus_lost` says, and
    /// those it was in are told.
    fn let_go_of_gone(&mut self) {
        let was = self.focus.node;
        let heir = tree::with(|t| {
            let here = |id: NodeId| t.get(id).is_some() && !t.disabled(id);
            self.mouse.forget(here);
            self.select.forget(here);
            self.focus.forget(here)
        });
        match (heir, was) {
            _ if self.focus.node.is_some() => {}
            (Some(Some(heir)), _) => self.set_focus(Some(heir)),
            (Some(None), Some(was)) => self.focus_lost(was),
            _ => {
                let back = |&id: &NodeId| tree::with(|t| t.get(id).is_some() && !t.disabled(id));
                if let Some(id) = self.focus.waits.filter(back) {
                    self.set_focus(Some(id));
                }
            }
        }
        self.let_go_of_composition();
        self.let_go_of_disabled();
        // The pointer is over a node that was disabled as it was.
        self.update_hover();
    }

    /// What a press on `id` focuses: the nearest node at or above it that
    /// takes the focus (`Focus`), or nothing if none does. `None` is to
    /// leave the focus where it is: the press is on a node told never to
    /// take it, or on an input, which takes it when it is tapped instead,
    /// so that a finger scrolling over one does not. A span is not
    /// focused: its text is, if it takes the focus.
    fn press_focus(t: &Tree, id: Option<NodeId>) -> Option<Option<NodeId>> {
        for i in Self::chain(t, id) {
            let n = &t.nodes[i];
            if n.link.taffy.is_none() {
                continue;
            }
            // Told to take none, or an input, which takes it when tapped.
            if n.interact.focus == Some(Focus::Never) || n.input().is_some() {
                return None;
            }
            if n.focus() != Focus::Never {
                return Some(Some(i));
            }
        }
        Some(None)
    }

    /// The nearest node at or above `id` that takes the pointer: clickable, or an input.
    fn interactive(t: &Tree, id: Option<NodeId>) -> Option<NodeId> {
        Self::chain(t, id)
            .into_iter()
            .find(|&i| t.nodes[i].pressable())
    }

    fn sync_canvases(&mut self, scale: f32) {
        let root = self.root;
        let updates: Vec<_> = tree::with(|t| {
            let hovered = Self::chain(t, self.mouse.hit);
            self.last
                .order
                .iter()
                .filter_map(|&id| {
                    let n = t.nodes.get_mut(id)?;
                    let pl = n.placed;
                    let Kind::Canvas(cn) = &mut n.kind else {
                        return None;
                    };
                    if cn.told.is_some() && !pl.in_view() {
                        return None;
                    }
                    let now = crate::canvas::CanvasEnv {
                        size: crate::geom::Vec2::new(pl.content.w, pl.content.h),
                        scale,
                        focused: self.focus.node == Some(id),
                        window_focused: self.window_focused,
                        hovered: hovered.contains(&id),
                        tick: cn.tick,
                        fonts: text::fonts(),
                    };
                    (cn.told != Some(now)).then(|| {
                        cn.told = Some(now);
                        (cn.env, now)
                    })
                })
                .collect()
        });
        if !updates.is_empty() {
            for (env, now) in updates {
                env.set(Some(now));
            }
            reactive::flush();
            // They are drawn in this frame; a composition asked to end
            // since it began is for the next.
            self.dirty |= tree::with(|t| {
                t.take_repaint(root);
                !t.ime_resets.is_empty()
            });
        }
        // One out of view is not drawn, so it could not say that it is done:
        // it goes on when it comes into view, which takes a frame.
        self.last.canvas_animating = tree::with(|t| {
            self.last.order.iter().any(|&id| {
                t.nodes.get(id).is_some_and(|n| {
                    matches!(&n.kind, Kind::Canvas(cn) if cn.animating) && n.placed.in_view()
                })
            })
        });
    }

    /// Has the canvases in view that asked for another frame drawn again.
    pub(super) fn step_canvases(&mut self) -> bool {
        if !self.last.canvas_animating {
            return false;
        }
        tree::with(|t| {
            let mut any = false;
            for &id in &self.last.order {
                if let Some(n) = t.nodes.get_mut(id)
                    && n.placed.in_view()
                    && let Kind::Canvas(cn) = &mut n.kind
                    && cn.animating
                {
                    cn.tick = cn.tick.wrapping_add(1);
                    any = true;
                }
            }
            any
        })
    }

    fn paint_all(
        &self,
        p: &mut paint::Painter,
        ts: &mut TextSystem,
        images: &mut Images,
    ) -> Result<(), AtlasFull> {
        tree::with(|t| {
            if t.get(self.root).is_none() {
                return Ok(());
            }
            let states = paint::States {
                hovered: Self::chain(t, self.mouse.hit),
                pressed: self.mouse.pressed,
                focused: self.focus.node,
                focus_visible: self.focus.visible,
                ring: t.ring.get(&self.root).copied(),
                window_focused: self.window_focused,
                bar_wide: self.bars.drag.map(|d| d.node).or(self.bars.hover),
                drop_cursor: self.drop.as_ref().and_then(|d| d.input_cursor()),
            };
            let ink = t
                .ink
                .get(&self.root)
                .copied()
                .unwrap_or(crate::style::Color::BLACK);
            let mut ctx = paint::Ctx {
                t,
                ts,
                images,
                states: &states,
                p,
            };
            ctx.paint(self.root, (ink, 1.0, Default::default()))
        })
    }

    /// Where the mouse pointer is, if it is over the surface.
    pub fn pointer(&self) -> Option<(f32, f32)> {
        self.mouse.at
    }

    /// The pointer's look: what it is over says, or what it drags or
    /// selects in, which has it wherever it goes.
    pub fn cursor(&self) -> Cursor {
        let held = self.mouse_held();
        if held.is_none() && (self.bars.hover.is_some() || self.bars.drag.is_some()) {
            return Cursor::Default;
        }
        tree::with(|t| {
            for i in Self::chain(t, held.or(self.mouse.hit)) {
                let n = &t.nodes[i];
                if let Some(c) = n.interact.cursor {
                    return c;
                }
                if n.input().is_some() || n.selectable() {
                    return Cursor::Text;
                }
                if n.pressable() {
                    return Cursor::Pointer;
                }
            }
            Cursor::Default
        })
    }

    /// The compositor took the mouse (to move or resize the window): what
    /// it was pressed on is let go of, as the release will not come here.
    pub fn cancel_mouse(&mut self) -> events::Response {
        self.select.let_go();
        self.bars.drag = None;
        let cap_changed = self.cancel_capture();
        let mut r = self.cancel(gesture::MOUSE);
        r.changed |= cap_changed;
        r
    }

    /// The popup whose root is `root` was closed by the user: its signal is
    /// set to false and its `on_dismiss` called.
    pub fn dismiss(root: NodeId) {
        let found = tree::with(|t| {
            let p = t.popups.iter().find(|p| p.root == root)?;
            Some((p.open, p.on_dismiss.clone()))
        });
        if let Some((open, on_dismiss)) = found {
            open.set(false);
            on_dismiss.iter().for_each(|f| f());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{Corners, Length};
    use crate::grid::{Track, Tracks};
    use crate::reactive::{flush, signal};
    use crate::shape::{Circle, Triangle};
    use crate::style::Color;
    use crate::theme::Theme;
    use crate::ui::Interaction;
    use crate::view::{El, NodeRef, col, grid, input, kind, list, part, row, scroll, span, text};
    use std::cell::Cell;
    use std::rc::Rc;
    use xkbcommon::xkb::{Keysym, keysyms};

    pub(super) const BTN_LEFT: u32 = 0x110;

    /// The numbers from 0, as many as `n`, for a list's items.
    pub(super) fn numbers(n: usize) -> crate::Signal<Vec<usize>> {
        signal((0..n).collect())
    }

    pub(crate) fn images() -> Images {
        Images::new(crate::dispatch::Waker::new().unwrap())
    }

    pub(super) struct Rig {
        pub ts: TextSystem,
        pub im: Images,
        pub ui: Ui,
        pub size: (f32, f32),
        /// The time the wheel goes by.
        pub clock: Instant,
    }

    impl Rig {
        pub fn new<K: crate::kind::Kind>(root: El<K>, size: (f32, f32)) -> Self {
            let mut r = Rig {
                ts: TextSystem::new(),
                im: images(),
                ui: Ui::new(root),
                size,
                clock: Instant::now(),
            };
            r.frame();
            r
        }

        pub fn frame(&mut self) -> Frame {
            flush();
            self.ui.frame(
                Fit::Window(self.size.0, self.size.1),
                1.0,
                &mut self.ts,
                &mut self.im,
            )
        }

        /// The wheel moves once, and the box it moved is drawn as it moves
        /// until it is still.
        pub fn wheel(&mut self, dx: f32, dy: f32) -> Response {
            let r = self.ui.scroll(dx, dy, self.clock);
            flush();
            self.settle();
            r
        }

        /// Draws frames 8 ms apart until nothing moves by itself.
        pub fn settle(&mut self) {
            for _ in 0..1000 {
                self.clock += std::time::Duration::from_millis(8);
                self.ui.tick(self.clock);
                self.frame();
                if !self.ui.animating() {
                    // Past the time a run of moves goes on to one box.
                    self.clock += std::time::Duration::from_millis(200);
                    return;
                }
            }
            panic!("still moving");
        }

        pub fn click(&mut self, x: f32, y: f32) {
            self.ui.pointer_move(x, y, &mut self.ts);
            self.ui.button(BTN_LEFT, true, &mut self.ts);
            self.ui.button(BTN_LEFT, false, &mut self.ts);
            flush();
        }
    }

    #[test]
    fn layout_and_click() {
        let n = signal(0);
        let view = col()
            .padding(10.0)
            .gap(10.0)
            .child(
                row()
                    .size(50.0, 30.0)
                    .background(Color::hex(0x336699))
                    .on_click(move |_| n.update(|n| *n += 1)),
            )
            .child(text(move || format!("{}", n.get())));
        let mut r = Rig::new(view, (200.0, 100.0));
        let out = r.frame().instances;
        assert!(
            out.iter().any(|i| i.rect == [10.0, 10.0, 50.0, 30.0]),
            "{out:?}"
        );
        assert!(!r.ui.needs_frame(), "nothing changed");

        // A click on the button.
        r.ui.pointer_move(20.0, 20.0, &mut r.ts);
        assert_eq!(r.ui.cursor(), Cursor::Pointer);
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        let resp = r.ui.button(BTN_LEFT, false, &mut r.ts);
        assert!(resp.changed);
        assert_eq!(n.get(), 1);
        flush();
        assert!(r.ui.needs_frame(), "the text changed");
        r.frame();

        // Pressed on it but let go elsewhere: nothing.
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        r.ui.pointer_move(150.0, 90.0, &mut r.ts);
        assert_eq!(r.ui.cursor(), Cursor::Default);
        r.ui.button(BTN_LEFT, false, &mut r.ts);
        assert_eq!(n.get(), 1);

        // From the keyboard.
        let none = Mods::default();
        r.ui.key(Keysym::from(keysyms::KEY_Tab), "\t", true, none, &mut r.ts);
        r.ui.key(Keysym::from(keysyms::KEY_space), " ", true, none, &mut r.ts);
        assert_eq!(n.get(), 2);
    }

    /// Where each of `n` cells of `grid` was put, as [x, y, w, h].
    fn cells(r: &mut Rig, refs: &[NodeRef<kind::Div>]) -> Vec<[f32; 4]> {
        r.frame();
        refs.iter()
            .map(|c| {
                let b = c.bounds().unwrap();
                [b.x, b.y, b.w, b.h]
            })
            .collect()
    }

    fn cell_refs(n: usize) -> (Vec<NodeRef<kind::Div>>, Vec<El<kind::Div>>) {
        let refs: Vec<_> = (0..n).map(|_| NodeRef::new()).collect();
        let els = refs.iter().map(|&r| row().h(20.0).node_ref(r)).collect();
        (refs, els)
    }

    #[test]
    fn a_grid_puts_children_in_columns_then_rows() {
        let (refs, mut els) = cell_refs(4);
        // The third takes two columns, so the fourth goes on a third row.
        els[2] = row().h(20.0).col_span(2).node_ref(refs[2]);
        let view = grid()
            .w(230.0)
            .gap_x(10.0)
            .gap_y(5.0)
            .columns([Track::px(30.0), Track::fr(1.0), Track::fr(2.0)])
            .children(els);
        let mut r = Rig::new(col().items_start().child(view), (300.0, 200.0));
        assert_eq!(
            cells(&mut r, &refs),
            [
                [0.0, 0.0, 30.0, 20.0],
                [40.0, 0.0, 60.0, 20.0],
                [0.0, 25.0, 100.0, 20.0],
                [110.0, 25.0, 120.0, 20.0],
            ],
            "the two fr columns share the 180 left between them"
        );
    }

    #[test]
    fn a_grid_child_goes_where_it_says() {
        let (refs, mut els) = cell_refs(2);
        els[0] = row().h(20.0).cell(1, 1).row_span(2).node_ref(refs[0]);
        let view = grid()
            .w(200.0)
            .columns([Track::fr(1.0); 2])
            .auto_rows(Track::px(30.0))
            .children(els);
        let mut r = Rig::new(col().items_start().child(view), (300.0, 200.0));
        assert_eq!(
            cells(&mut r, &refs),
            [[100.0, 30.0, 100.0, 20.0], [0.0, 0.0, 100.0, 20.0]],
            "the rest fill the cells left before it"
        );
    }

    #[test]
    fn what_is_in_an_fr_column_does_not_widen_it() {
        let (refs, _) = cell_refs(2);
        let view = grid()
            .w(200.0)
            .columns([Track::fr(1.0); 2])
            .child(row().node_ref(refs[0]).child(row().size(500.0, 10.0)))
            .child(row().node_ref(refs[1]));
        let mut r = Rig::new(col().items_start().child(view), (300.0, 200.0));
        let got = cells(&mut r, &refs);
        assert_eq!((got[0][2], got[1][0]), (100.0, 100.0));
        // `auto` makes room for it.
        let (refs, _) = cell_refs(2);
        let view = grid()
            .w(700.0)
            .columns([Track::auto(), Track::fr(1.0)])
            .child(row().node_ref(refs[0]).child(row().size(500.0, 10.0)))
            .child(row().node_ref(refs[1]));
        let mut r = Rig::new(col().items_start().child(view), (800.0, 200.0));
        assert_eq!(cells(&mut r, &refs)[1][0], 500.0);
    }

    #[test]
    fn a_filled_grid_takes_as_many_columns_as_fit() {
        let (refs, els) = cell_refs(5);
        let view = grid()
            .w_full()
            .gap(10.0)
            .columns(Tracks::fill(Track::fr(1.0).at_least(100.0)))
            .children(els);
        let mut r = Rig::new(view, (330.0, 200.0));
        let xs = |r: &mut Rig| cells(r, &refs).iter().map(|c| c[0]).collect::<Vec<_>>();
        // Three of 100 and two gaps fit in 330; the 10 over is shared out.
        assert_eq!(xs(&mut r), [0.0, 113.333336, 226.66667, 0.0, 113.333336]);
        r.size = (520.0, 200.0);
        // Four, with 90 over.
        assert_eq!(xs(&mut r), [0.0, 132.5, 265.0, 397.5, 0.0]);
    }

    #[test]
    fn a_grid_follows_its_columns() {
        let n = signal(2usize);
        let (refs, els) = cell_refs(3);
        let view = grid()
            .w(300.0)
            .columns(move || Tracks::from(vec![Track::fr(1.0); n.get()]))
            .children(els);
        let mut r = Rig::new(col().items_start().child(view), (300.0, 200.0));
        assert_eq!(cells(&mut r, &refs)[2][..2], [0.0, 20.0]);
        n.set(3);
        assert_eq!(cells(&mut r, &refs)[2][..2], [200.0, 0.0]);
    }

    #[test]
    fn center_puts_each_child_in_the_middle_of_its_cell() {
        let c = NodeRef::new();
        let view = grid()
            .size(200.0, 100.0)
            .columns([Track::fr(1.0); 2])
            .rows([Track::fr(1.0)])
            .center()
            .child(row().size(20.0, 10.0).node_ref(c));
        let mut r = Rig::new(col().items_start().child(view), (300.0, 200.0));
        assert_eq!(cells(&mut r, &[c]), [[40.0, 45.0, 20.0, 10.0]]);
    }

    #[test]
    fn lengths_may_be_parts_of_the_parent() {
        let done = signal(0.25f32);
        let wide = signal(Length::Part(0.5));
        let view = col()
            .padding(10.0)
            .child(row().h(10.0).w(part(done)).background(Color::WHITE))
            .child(row().h(10.0).w(wide).background(Color::WHITE))
            .child(
                row().size(200.0, 20.0).child(
                    row()
                        .absolute()
                        .left(part(0.5))
                        .top(Length::Part(0.25))
                        .size(10.0, part(0.5))
                        .background(Color::WHITE),
                ),
            );
        let mut r = Rig::new(view, (220.0, 100.0));
        let rects =
            |r: &mut Rig| -> Vec<[f32; 4]> { r.frame().instances.iter().map(|i| i.rect).collect() };
        // Parts of the column's box inside its padding, 200 wide.
        assert_eq!(
            rects(&mut r),
            [
                [10.0, 10.0, 50.0, 10.0],
                [10.0, 20.0, 100.0, 10.0],
                [110.0, 35.0, 10.0, 10.0]
            ]
        );
        done.set(1.0);
        wide.set(Length::Px(30.0));
        flush();
        let now = rects(&mut r);
        assert_eq!((now[0][2], now[1][2]), (200.0, 30.0), "followed");
    }

    #[test]
    fn each_side_keeps_its_own_room() {
        use crate::Edges;
        use crate::spacing::Spacing;
        let (refs, els) = cell_refs(3);
        let mut els = els.into_iter();
        let pad = signal(Edges::new(1.0, 2.0, 3.0, 4.0));
        let view = col()
            .items_start()
            .padding(pad)
            .child(
                els.next()
                    .unwrap()
                    .w(10.0)
                    .margin(Edges::new(5.0, 0.0, 6.0, 7.0)),
            )
            .child(els.next().unwrap().w(10.0).mt(8.0).ml(9.0))
            .child(els.next().unwrap().w(10.0).p(3.0).pl(20.0));
        let mut r = Rig::new(col().items_start().child(view), (300.0, 200.0));
        let c = cells(&mut r, &refs);
        assert_eq!(c[0], [4.0 + 7.0, 1.0 + 5.0, 10.0, 20.0]);
        assert_eq!(c[1], [4.0 + 9.0, 26.0 + 6.0 + 8.0, 10.0, 20.0]);
        // Told to be 10 wide, but its padding alone is 23, which wins as
        // it does in CSS.
        assert_eq!(c[2][..3], [4.0, 60.0, 23.0]);
        pad.set(Edges::xy(0.0, 0.0));
        assert_eq!(cells(&mut r, &refs)[0][..2], [7.0, 5.0], "followed");
    }

    #[test]
    fn a_scroll_reaches_past_the_last_childs_margin() {
        use crate::Edges;
        let s = NodeRef::new();
        let view = scroll()
            .h(100.0)
            .padding(Edges::new(0.0, 0.0, 5.0, 0.0))
            .node_ref(s)
            .child(row().h(150.0).no_shrink())
            .child(
                row()
                    .h(20.0)
                    .no_shrink()
                    .margin(Edges::new(0.0, 0.0, 10.0, 0.0)),
            );
        let mut r = Rig::new(col().child(view), (300.0, 200.0));
        r.frame();
        let max = tree::with(|t| t.get(s.id().unwrap()).unwrap().placed.max_scroll);
        assert_eq!(max, 150.0 + 20.0 + 10.0 + 5.0 - 100.0);
    }

    #[test]
    fn offset_moves_an_element_and_nothing_else() {
        let by = signal(0.0);
        let n = signal(0);
        let view = col()
            .child(
                row()
                    .size(50.0, 30.0)
                    .background(Color::hex(0x336699))
                    .offset(by, 5.0)
                    .on_click(move |_| n.update(|n| *n += 1))
                    .child(row().size(10.0, 10.0).background(Color::WHITE)),
            )
            .child(row().size(50.0, 30.0).background(Color::BLACK));
        let mut r = Rig::new(view, (200.0, 100.0));
        let rects =
            |r: &mut Rig| -> Vec<[f32; 4]> { r.frame().instances.iter().map(|i| i.rect).collect() };
        assert_eq!(
            rects(&mut r),
            [
                [0.0, 5.0, 50.0, 30.0],
                [0.0, 5.0, 10.0, 10.0],
                [0.0, 30.0, 50.0, 30.0]
            ],
            "the one after it is where it would be"
        );
        by.set(100.0);
        flush();
        assert!(r.ui.needs_frame());
        assert_eq!(
            rects(&mut r),
            [
                [100.0, 5.0, 50.0, 30.0],
                [100.0, 5.0, 10.0, 10.0],
                [0.0, 30.0, 50.0, 30.0]
            ],
            "what is in it goes with it"
        );
        // The pointer finds it where it is drawn, not where it was laid out.
        r.click(120.0, 20.0);
        assert_eq!(n.get(), 1);
        r.click(20.0, 20.0);
        assert_eq!(n.get(), 1);
    }

    #[test]
    fn the_cursor_follows_what_it_is_given() {
        let (held, down) = (signal(false), signal(0.0));
        let view = col().child(row().size(50.0, 30.0).offset_y(down).cursor(move || {
            if held.get() {
                Cursor::Grabbing
            } else {
                Cursor::Grab
            }
        }));
        let mut r = Rig::new(view, (200.0, 100.0));
        r.frame();
        r.ui.pointer_move(20.0, 20.0, &mut r.ts);
        assert_eq!(r.ui.cursor(), Cursor::Grab);
        r.frame();
        assert!(!r.ui.needs_frame());

        // The pointer stays where it is; a frame comes to tell it.
        held.set(true);
        flush();
        assert!(r.ui.needs_frame());
        assert!(!tree::with(|t| t.take_dirty(r.ui.root)), "nothing moved");
        r.ui.redraw();
        r.frame();
        assert_eq!(r.ui.cursor(), Cursor::Grabbing);

        // It goes from under the pointer.
        down.set(50.0);
        flush();
        r.frame();
        assert_eq!(r.ui.cursor(), Cursor::Default);
    }

    #[test]
    fn what_is_dragged_has_the_cursor_wherever_it_goes() {
        let (held, there) = (signal(false), signal(true));
        let view = col()
            .child(crate::view::show(
                move || there.get(),
                move || {
                    row()
                        .size(50.0, 30.0)
                        .cursor(move || {
                            if held.get() {
                                Cursor::Grabbing
                            } else {
                                Cursor::Grab
                            }
                        })
                        .on_drag(move |d| held.set(matches!(d.phase, Phase::Start | Phase::Update)))
                        // What is under it does not say while it is dragged.
                        .child(row().size(10.0, 30.0).cursor(Cursor::Text))
                },
            ))
            .child(row().size(50.0, 30.0).on_click(|_| {}))
            .child(
                scroll()
                    .size(50.0, 30.0)
                    .scrollbar(Scrollbar::Always)
                    .child(row().size(50.0, 300.0)),
            );
        let mut r = Rig::new(view, (200.0, 100.0));
        r.frame();
        // Pointer moves or button, then the flush after it and a frame.
        let to = |r: &mut Rig, x: f32, y: f32| {
            r.ui.pointer_move(x, y, &mut r.ts);
            flush();
            r.frame();
            r.ui.cursor()
        };
        let press = |r: &mut Rig, down: bool| {
            r.ui.button(BTN_LEFT, down, &mut r.ts);
            flush();
            r.frame();
            r.ui.cursor()
        };
        assert_eq!(to(&mut r, 5.0, 45.0), Cursor::Pointer);
        assert_eq!(to(&mut r, 48.0, 75.0), Cursor::Default, "a scrollbar");
        assert!(r.ui.bars.hover.is_some());
        assert_eq!(to(&mut r, 5.0, 15.0), Cursor::Text);
        assert_eq!(to(&mut r, 30.0, 15.0), Cursor::Grab);

        assert_eq!(press(&mut r, true), Cursor::Grabbing);
        for (x, y) in [
            (5.0, 15.0),
            (5.0, 45.0),
            (48.0, 75.0),
            (150.0, 50.0),
            (-20.0, -20.0),
        ] {
            assert_eq!(to(&mut r, x, y), Cursor::Grabbing, "at {x}, {y}");
        }
        // Let go of, it is again what the pointer is over that says.
        assert_eq!(to(&mut r, 5.0, 45.0), Cursor::Grabbing);
        assert_eq!(press(&mut r, false), Cursor::Pointer);

        // What was dragged went: so it is then.
        to(&mut r, 30.0, 15.0);
        assert_eq!(press(&mut r, true), Cursor::Grabbing);
        assert_eq!(to(&mut r, 150.0, 15.0), Cursor::Grabbing);
        there.set(false);
        flush();
        r.frame();
        assert_eq!(r.ui.cursor(), Cursor::Default);
        assert_eq!(press(&mut r, false), Cursor::Default);
    }

    #[test]
    fn text_being_selected_has_the_cursor_wherever_it_goes() {
        let (words, there) = (signal(String::from("hello world")), signal(true));
        // A text (y 0 to 30), a button (30 to 60), an input (60 to 90).
        let view = col()
            .items_start()
            .child(text("hello world").selectable().size(100.0, 30.0))
            .child(row().size(100.0, 30.0).on_click(|_| {}))
            .child(crate::view::show(
                move || there.get(),
                move || input(words).size(100.0, 30.0),
            ));
        let mut r = Rig::new(view, (200.0, 100.0));
        if !r.ts.has_fonts() {
            return;
        }
        r.frame();
        let to = |r: &mut Rig, x: f32, y: f32| {
            r.ui.pointer_move(x, y, &mut r.ts);
            flush();
            r.frame();
            r.ui.cursor()
        };
        let press = |r: &mut Rig, down: bool| {
            r.ui.button(BTN_LEFT, down, &mut r.ts);
            flush();
            r.frame();
            r.ui.cursor()
        };
        for y in [8.0, 68.0] {
            assert_eq!(to(&mut r, 5.0, y), Cursor::Text);
            press(&mut r, true);
            for (x, y) in [(30.0, y), (50.0, 45.0), (150.0, 50.0), (-20.0, -20.0)] {
                assert_eq!(to(&mut r, x, y), Cursor::Text, "at {x}, {y}");
            }
            assert_eq!(to(&mut r, 50.0, 45.0), Cursor::Text);
            assert_eq!(press(&mut r, false), Cursor::Pointer, "let go of");
        }

        // A press beside them selects nothing.
        assert_eq!(to(&mut r, 150.0, 50.0), Cursor::Default);
        press(&mut r, true);
        assert_eq!(to(&mut r, 50.0, 45.0), Cursor::Pointer);
        press(&mut r, false);

        // The input went as it was selected in.
        to(&mut r, 60.0, 68.0);
        press(&mut r, true);
        assert_eq!(to(&mut r, 150.0, 50.0), Cursor::Text);
        there.set(false);
        flush();
        r.frame();
        assert_eq!(r.ui.cursor(), Cursor::Default);
    }

    #[test]
    fn z_orders_siblings() {
        let front = signal(0);
        let hit = signal("");
        let boxed = move |name: &'static str, c: u32| {
            row()
                .size(50.0, 30.0)
                .background(Color::hex(c))
                .on_click(move |_| hit.set(name))
        };
        // Three boxes on one another: a, then b among a fragment's, then c
        // out of the flow.
        let view = col()
            .child(boxed("a", 0xaa0000).z(front))
            .child(crate::view::show(
                || true,
                move || boxed("b", 0x00bb00).offset_y(-30.0),
            ))
            .child(boxed("c", 0x0000cc).absolute().top(0.0).left(0.0).z(-1));
        let mut r = Rig::new(view, (200.0, 100.0));
        let colors =
            |r: &mut Rig| -> Vec<[f32; 4]> { r.frame().instances.iter().map(|i| i.fill).collect() };
        let [a, b, c] = [0xaa0000, 0x00bb00, 0x0000cc].map(|c| Color::hex(c).to_array());
        assert_eq!(colors(&mut r), [c, a, b], "less than 0 is under the rest");
        r.click(20.0, 20.0);
        assert_eq!(hit.get(), "b", "the one drawn last takes the pointer");

        front.set(1);
        flush();
        assert_eq!(colors(&mut r), [c, b, a]);
        r.click(20.0, 20.0);
        assert_eq!(hit.get(), "a");
    }

    #[test]
    fn scaled_edges_land_on_pixels() {
        let mut ts = TextSystem::new();
        let mut im = images();
        let mut ui = Ui::new(
            col()
                .padding(3.3)
                .child(row().size(10.1, 10.1).background(Color::WHITE)),
        );
        let out = ui
            .frame(Fit::Window(100.0, 100.0), 1.25, &mut ts, &mut im)
            .instances;
        let r = out[0].rect;
        assert!(r.iter().all(|v| v.fract() == 0.0), "{r:?}");
    }

    #[test]
    fn scrolling() {
        let view = col().child(
            scroll()
                .h(100.0)
                .children((0..10).map(|_| row().h(30.0).background(Color::WHITE))),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        assert!(r.wheel(0.0, 1000.0).redraw);
        let out = r.frame().instances;
        // 300 of rows in 100 of box: scrolled 200 down, the last row ends at the bottom.
        let last = out
            .iter()
            .rfind(|i| i.fill == Color::WHITE.to_array())
            .unwrap();
        assert_eq!(last.rect, [0.0, 70.0, 100.0, 30.0]);
        // At the end it gives a little, and comes back.
        let scrolled = || {
            tree::with(|t| {
                t.nodes
                    .values()
                    .find(|n| n.scrolls())
                    .unwrap()
                    .placed
                    .scroll
            })
        };
        r.ui.scroll(0.0, 10.0, r.clock);
        r.clock += std::time::Duration::from_millis(30);
        r.ui.tick(r.clock);
        r.frame();
        assert!(scrolled() > 200.0 && scrolled() < 215.0, "{}", scrolled());
        r.settle();
        assert_eq!(scrolled(), 200.0);
        r.wheel(0.0, -10.0);
        assert_eq!(scrolled(), 190.0);
    }

    #[test]
    fn into_view_leaves_a_box_past_its_end_to_its_spring() {
        // As a drawer whose rows are chosen by hovering, and the one
        // chosen asked into view: pulled past the top, the row now under
        // the pointer is in view, and the box is not put back at once.
        let second = NodeRef::new();
        let view = col().child(scroll().h(100.0).children((0..10).map(move |i| {
            let r = row().h(30.0);
            if i == 1 { r.node_ref(second) } else { r }
        })));
        let mut r = Rig::new(view, (100.0, 100.0));
        let scrolled = || {
            tree::with(|t| {
                t.nodes
                    .values()
                    .find(|n| n.scrolls())
                    .unwrap()
                    .placed
                    .scroll
            })
        };
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.scroll(0.0, -20.0, r.clock);
        r.clock += std::time::Duration::from_millis(30);
        r.ui.tick(r.clock);
        r.frame();
        let past = scrolled();
        assert!(past < 0.0, "{past}");
        second.scroll_into_view();
        r.frame();
        assert_eq!(scrolled(), past);
        r.settle();
        assert_eq!(scrolled(), 0.0);
    }

    #[test]
    fn lists_make_only_rows_that_show() {
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let view = col().child(
            list(
                numbers(100_000),
                |&i| i,
                move |&i| {
                    m.set(m.get() + 1);
                    row().background(if i % 2 == 0 {
                        Color::WHITE
                    } else {
                        Color::BLACK
                    })
                },
            )
            .row_height(20.0)
            .h(100.0),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        // Five show, two more below.
        assert_eq!(made.get(), 7);
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        assert!(r.wheel(0.0, 1e9).redraw);
        // Made as it passes them, but not all it passed.
        assert!(made.get() < 10_000, "{}", made.get());
        made.set(0);
        let out = r.frame().instances;
        assert_eq!(made.get(), 0, "the last five and two above were made");
        let last = out
            .iter()
            .rfind(|i| i.params[0] == crate::gpu::KIND_RECT && i.rect[2] == 100.0);
        assert_eq!(
            last.unwrap().rect,
            [0.0, 80.0, 100.0, 20.0],
            "the last row ends at the bottom"
        );
        assert!(
            tree::with(|t| t.nodes.len()) < 40,
            "rows scrolled away are removed"
        );
    }

    #[test]
    fn list_rows_follow_what_they_read() {
        let flip = signal(false);
        let view = col().child(
            list(
                numbers(3),
                |&i| i,
                move |&i| {
                    row().h(20.0).background(move || {
                        if flip.get() == (i == 0) {
                            Color::WHITE
                        } else {
                            Color::BLACK
                        }
                    })
                },
            )
            .h(100.0),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let whites = |out: &[Instance]| {
            out.iter()
                .filter(|i| i.fill == Color::WHITE.to_array())
                .count()
        };
        assert_eq!(whites(&r.frame().instances), 2);
        flip.set(true);
        assert_eq!(whites(&r.frame().instances), 1);
    }

    fn press(r: &mut Rig, sym: Keysym, text: &str) -> events::Response {
        let resp = r.ui.key(sym, text, true, Mods::default(), &mut r.ts);
        flush();
        resp
    }

    #[test]
    fn an_input_selected_by_the_program() {
        let name = signal("photo.png".to_owned());
        let field = NodeRef::new();
        let view = col().child(
            input(name)
                .w(100.0)
                .autofocus()
                .on_change(move |t| name.set(t))
                .node_ref(field),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        r.ui.keyboard_focus(true);
        field.select(0..5);
        // What is typed takes the place of what was selected.
        press(&mut r, Keysym::a, "a");
        assert_eq!(name.get(), "a.png");
        // Past the end is the end.
        field.select(2..99);
        press(&mut r, Keysym::b, "b");
        assert_eq!(name.get(), "a.b");
    }

    #[test]
    fn keys_go_from_the_focus_up() {
        let log = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (l1, l2) = (log.clone(), log.clone());
        let name = signal(String::new());
        let view = col()
            .on_key(move |k| {
                l1.borrow_mut().push(format!("root {:?}", k.sym));
                k.is(Keysym::Escape)
            })
            .child(
                input(name)
                    .w(100.0)
                    .autofocus()
                    .on_change(move |t| name.set(t))
                    .on_key(move |k| {
                        l2.borrow_mut().push(format!("input {:?}", k.sym));
                        k.is(Keysym::Down)
                    }),
            );
        let mut r = Rig::new(view, (200.0, 100.0));
        r.ui.keyboard_focus(true);
        assert!(r.ui.focused_input().is_some(), "autofocus");
        // Taken by the input's handler: not typed, not passed up.
        assert!(press(&mut r, Keysym::Down, "").changed);
        // Not taken by either: the input types it.
        press(&mut r, Keysym::a, "a");
        assert_eq!(name.get(), "a");
        // Taken by the root's: Escape does not take the focus away.
        press(&mut r, Keysym::Escape, "");
        assert!(r.ui.focus.node.is_some());
        let log = log.borrow();
        assert_eq!(log.len(), 5, "{log:?}");
        let who: Vec<&str> = log.iter().map(|l| l.split(' ').next().unwrap()).collect();
        assert_eq!(who, ["input", "input", "root", "input", "root"]);
    }

    #[test]
    fn with_nothing_focused_the_root_gets_keys() {
        let n = signal(0);
        let view = col().on_key(move |_| {
            n.update(|n| *n += 1);
            true
        });
        let mut r = Rig::new(view, (100.0, 100.0));
        press(&mut r, Keysym::x, "x");
        assert_eq!(n.get(), 1);
    }

    #[test]
    fn a_disabled_element_passes_the_pointer_and_keys_to_what_it_is_in() {
        let (outer, inner) = (signal(0), signal(0));
        let off = signal(true);
        let red = Color::hex(0xff0000);
        let b = NodeRef::new();
        let view = col().on_click(move |_| outer.update(|n| *n += 1)).child(
            row()
                .node_ref(b)
                .size(100.0, 40.0)
                .hover(move |l| l.background(red))
                .disabled(off)
                .on_click(move |_| inner.update(|n| *n += 1)),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        r.click(10.0, 10.0);
        assert_eq!(
            (inner.get(), outer.get()),
            (0, 1),
            "the click is the column's"
        );
        let red_fill = |out: &[Instance]| out.iter().any(|i| i.fill == red.to_array());
        assert!(!red_fill(&r.frame().instances), "no look while hovered");
        // Tab passes it by: the column is the only stop.
        press(&mut r, Keysym::Tab, "\t");
        assert_ne!(r.ui.focus.node, b.id());

        off.set(false);
        r.frame();
        r.click(10.0, 10.0);
        assert_eq!((inner.get(), outer.get()), (1, 1));
        assert_eq!(r.ui.focus.node, b.id(), "a press focuses it");
        assert!(red_fill(&r.frame().instances));

        // Disabled while focused, it lets go of the focus, and of the keys
        // at once, before a frame.
        off.set(true);
        flush();
        press(&mut r, Keysym::Return, "\r");
        assert_eq!(inner.get(), 1, "Enter does not click it");
        assert_ne!(r.ui.focus.node, b.id());
        assert_eq!(r.ui.cursor(), Cursor::Pointer, "the column's hand");
    }

    #[test]
    fn a_look_that_follows_an_interaction_is_drawn_when_it_changes() {
        let i = Interaction::new();
        let ring = Color::hex(0x00ff00);
        let view = col().padding(10.0).child(
            row()
                .size(50.0, 20.0)
                .interaction(i)
                .on_click(|_| {})
                .shadow(move || {
                    let c = if i.focus_visible() {
                        ring
                    } else {
                        Color::TRANSPARENT
                    };
                    crate::style::Shadow::new(0.0, 0.0, 0.0, c).spread(2.0)
                }),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        let ringed = |out: &[Instance]| out.iter().any(|x| x.fill == ring.to_array());
        assert!(!ringed(&r.frame().instances));
        press(&mut r, Keysym::Tab, "");
        assert!(
            ringed(&r.frame().instances),
            "drawn in the frame after the key"
        );
    }

    #[test]
    fn a_disabled_box_still_scrolls() {
        let view = col().child(
            scroll()
                .h(100.0)
                .disabled(true)
                .children((0..10).map(|_| row().h(30.0).on_click(|_| {}))),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        r.ui.pointer_move(10.0, 10.0, &mut r.ts);
        r.wheel(0.0, 40.0);
        r.settle();
        let scroll = tree::with(|t| {
            t.nodes
                .values()
                .find(|n| n.scrolls())
                .unwrap()
                .placed
                .scroll
        });
        assert!(scroll > 0.0);
    }

    #[test]
    fn an_interaction_follows_hovering_pressing_and_the_focus() {
        let i = Interaction::new();
        let field = NodeRef::new();
        let view = col()
            .child(
                row()
                    .size(100.0, 40.0)
                    .interaction(i)
                    .on_click(|_| {})
                    .child(row().size(20.0, 20.0)),
            )
            .child(input("").w(100.0).node_ref(field));
        let mut r = Rig::new(view, (200.0, 100.0));
        let states = || (i.hovered(), i.pressed(), i.focused(), i.focus_visible());
        assert_eq!(states(), (false, false, false, false));
        r.ui.pointer_move(5.0, 5.0, &mut r.ts);
        r.frame();
        assert_eq!(states(), (true, false, false, false), "over its child");
        r.ui.button(BTN_LEFT, true, &mut r.ts);
        r.frame();
        assert_eq!(
            states(),
            (true, true, true, false),
            "a press focuses it, unseen"
        );
        r.ui.button(BTN_LEFT, false, &mut r.ts);
        r.ui.pointer_leave();
        r.frame();
        assert_eq!(states(), (false, false, true, false));
        // Tab to the input and back (a key that types nothing reaches
        // the library with no text): the focus shows.
        press(&mut r, Keysym::Tab, "");
        r.frame();
        assert_eq!(r.ui.focus.node, field.id());
        assert_eq!(states(), (false, false, false, false));
        press(&mut r, Keysym::Tab, "");
        r.frame();
        assert_eq!(states(), (false, false, true, true));
    }

    #[test]
    fn tab_scrolls_the_focus_into_view() {
        let view = col().child(
            scroll()
                .h(100.0)
                .children((0..10).map(|_| row().h(30.0).on_click(|_| {}))),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        for _ in 0..5 {
            press(&mut r, Keysym::Tab, "\t");
        }
        r.frame();
        // The fifth row (120 to 150) ends at the bottom of the box.
        let scroll = tree::with(|t| {
            t.nodes
                .values()
                .find(|n| n.scrolls())
                .unwrap()
                .placed
                .scroll
        });
        assert_eq!(scroll, 50.0);
    }

    #[test]
    fn a_row_scrolled_away_leaves_the_focus_with_its_list() {
        // A clicked row takes the focus; when the list scrolls it away the
        // list's keys must still be heard.
        let keys = signal(0);
        let list_ref = NodeRef::new();
        let view = col().child(
            list(
                numbers(1000),
                |&i| i,
                |i| text(format!("{i}")).on_click(|_| {}),
            )
            .row_height(20.0)
            .h(100.0)
            .node_ref(list_ref)
            .focusable()
            .on_key(move |_| {
                keys.update(|n| *n += 1);
                true
            }),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        r.click(10.0, 10.0);
        let row = r.ui.focus.node;
        assert!(row.is_some() && row != list_ref.id(), "the row has it");
        list_ref.scroll_to(500.0 * 20.0);
        r.frame();
        assert_eq!(r.ui.focus.node, list_ref.id());
        press(&mut r, Keysym::Down, "");
        assert_eq!(keys.get(), 1);
    }

    #[test]
    fn scrolling_from_the_program() {
        let at = signal(Scrolled::default());
        let list_ref = NodeRef::new();
        let view = col().child(
            list(numbers(1000), |&i| i, |i| text(format!("{i}")))
                .row_height(20.0)
                .h(100.0)
                .node_ref(list_ref)
                .on_scroll(move |s| at.set(*s)),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        assert_eq!(
            at.get(),
            Scrolled {
                offset: 0.0,
                max: 19_900.0
            },
            "told at first"
        );
        list_ref.scroll_to(500.0 * 20.0);
        assert!(r.ui.needs_frame());
        r.frame();
        assert_eq!(at.get().offset, 10_000.0);
        let first = tree::with(|t| match &t.get(list_ref.id().unwrap()).unwrap().kind {
            Kind::List(l) => l.rows.keys().map(|r| l.index[r]).min(),
            _ => None,
        });
        assert_eq!(
            first,
            Some(498),
            "the rows there were made in the same frame"
        );
        list_ref.scroll_to(1e9);
        r.frame();
        assert_eq!(at.get().offset, 19_900.0, "as far as it goes");
    }

    #[test]
    fn text_wraps_at_its_own_max_width() {
        let mut ts = TextSystem::new();
        if !ts.has_fonts() {
            return;
        }
        let mut im = images();
        let words = "words enough to need more than one line at a hundred pixels";
        let mut ui = Ui::new(col().child(text(words).max_w(100.0).padding(4.0)));
        let f = ui.frame(Fit::Content, 1.0, &mut ts, &mut im);
        let line = crate::style::Font::default().size * 1.25;
        assert!(f.size.0 <= 100.0, "{:?}", f.size);
        assert!(
            f.size.1 > 2.0 * line + 8.0,
            "wrapped, and as high as its lines: {:?}",
            f.size
        );
    }

    /// The left and right edges of the glyphs a frame paints.
    fn glyph_span(out: &[Instance]) -> Option<(f32, f32)> {
        let glyphs = out.iter().filter(|i| {
            i.params[0] == crate::gpu::KIND_GLYPH || i.params[0] == crate::gpu::KIND_COLOR_GLYPH
        });
        glyphs.fold(None, |span, i| {
            let (l, r) = (i.rect[0], i.rect[0] + i.rect[2]);
            Some(span.map_or((l, r), |(a, b): (f32, f32)| (a.min(l), b.max(r))))
        })
    }

    #[test]
    fn text_cut_off_gives_way_in_a_row() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let long = "a title far too long for the room there is beside the button";
        let cut = NodeRef::new();
        let room = signal(200.0);
        let view = col().child(
            row()
                .w(room)
                .items_start()
                .child(
                    text(long)
                        .ellipsis(crate::style::Ellipsis::End)
                        .node_ref(cut),
                )
                .child(row().size(50.0, 20.0).no_shrink()),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        let out = r.frame().instances;
        let b = cut.bounds().unwrap();
        assert!(
            (b.w - 150.0).abs() < 1.0,
            "it gives way to the button: {b:?}"
        );
        let line = crate::style::Font::default().size * 1.25;
        assert!(b.h <= line + 1.0, "one line: {b:?}");
        let (_, right) = glyph_span(&out).unwrap();
        assert!(right <= 151.0, "nothing is painted past its box: {right}");
        let glyphs = out.iter().filter(|i| i.params[0] == crate::gpu::KIND_GLYPH);
        assert!(
            glyphs.count() < long.replace(' ', "").len(),
            "some of it is cut"
        );
        // With hardly any room, it is hardly anything.
        room.set(60.0);
        r.frame();
        let b = cut.bounds().unwrap();
        assert!(b.w <= 12.0, "down to the ellipsis: {b:?}");
    }

    #[test]
    fn max_lines_holds_the_text_to_them() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let words = "words enough to need more than two lines at a hundred pixels wide";
        let (two, all) = (NodeRef::new(), NodeRef::new());
        let view = row()
            .child(col().w(100.0).child(text(words).max_lines(2).node_ref(two)))
            .child(col().w(100.0).child(text(words).node_ref(all)));
        let _r = Rig::new(view, (200.0, 400.0));
        let line = crate::style::Font::default().size * 1.25;
        let (two, all) = (two.bounds().unwrap(), all.bounds().unwrap());
        assert!((two.h - 2.0 * line).abs() <= 1.0, "two lines: {two:?}");
        assert!(all.h > 2.5 * line, "uncut, it takes more: {all:?}");
    }

    #[test]
    fn the_last_line_kept_begins_where_the_others_do() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let words = "words enough to need more than two lines at a hundred pixels wide";
        let view = col().child(text(words).max_lines(2).w(100.0));
        let mut r = Rig::new(view, (200.0, 200.0));
        let out = r.frame().instances;
        let line = crate::style::Font::default().size * 1.25;
        let first = |top: f32, bottom: f32| {
            let on = out.iter().filter(|i| {
                i.params[0] == crate::gpu::KIND_GLYPH && i.rect[1] >= top && i.rect[1] < bottom
            });
            on.map(|i| i.rect[0]).fold(f32::MAX, f32::min)
        };
        let (one, two) = (first(0.0, line - 2.0), first(line, 2.0 * line));
        assert!(
            (one - two).abs() < 2.0,
            "both lines begin at the left: {one} {two}"
        );
    }

    #[test]
    fn aligned_text_sits_where_it_is_told() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let span = |align| {
            // A column stretches it across its 300 pixels.
            let view = col().child(text("middle").align(align));
            let mut r = Rig::new(view, (300.0, 100.0));
            glyph_span(&r.frame().instances).unwrap()
        };
        use crate::style::TextAlign;
        let (l, r) = span(TextAlign::Start);
        assert!(l < 5.0 && r < 100.0, "at the left: {l}..{r}");
        let (l, r) = span(TextAlign::Center);
        assert!(
            (l - (300.0 - r)).abs() < 4.0,
            "as far from either side: {l}..{r}"
        );
        let (l, r) = span(TextAlign::End);
        assert!(r > 295.0 && l > 200.0, "at the right: {l}..{r}");
    }

    #[test]
    fn what_is_scrolled_out_of_view_is_not_painted() {
        let boxed = NodeRef::new();
        let view = col().child(
            scroll()
                .h(100.0)
                .node_ref(boxed)
                .children((0..1000).map(|i| {
                    row()
                        .h(20.0)
                        .child(text(format!("row {i}")).background(Color::WHITE))
                })),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let whites = |out: &[Instance]| {
            out.iter()
                .filter(|i| i.fill == Color::WHITE.to_array())
                .count()
        };
        assert_eq!(whites(&r.frame().instances), 5, "the five rows that show");
        boxed.scroll_to(10_010.0);
        let out = r.frame().instances;
        assert_eq!(whites(&out), 6, "five, and the two cut off at either end");
        assert!(out.len() < 100, "{} instances", out.len());
    }

    #[test]
    fn what_overflows_its_box_is_still_painted() {
        // A box with no height, whose child hangs out of it.
        let view = col().child(
            row().h(0.0).child(
                row()
                    .absolute()
                    .top(40.0)
                    .size(10.0, 10.0)
                    .background(Color::WHITE),
            ),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let out = r.frame().instances;
        assert!(
            out.iter().any(|i| i.rect == [0.0, 40.0, 10.0, 10.0]),
            "{out:?}"
        );
    }

    #[test]
    fn a_change_of_look_is_painted_without_laying_out() {
        let c = signal(Color::BLACK);
        let label = signal("a".to_string());
        let view = col()
            .child(
                row()
                    .size(10.0, 10.0)
                    .background(c)
                    .hover(|l| l.background(Color::WHITE)),
            )
            .child(text(label));
        let mut r = Rig::new(view, (100.0, 100.0));
        crate::counts::take();
        c.set(Color::hex(0xff0000));
        flush();
        assert!(r.ui.needs_frame());
        let out = r.frame().instances;
        assert!(
            out.iter()
                .any(|i| i.fill == Color::hex(0xff0000).to_array())
        );
        r.ui.pointer_move(5.0, 5.0, &mut r.ts);
        assert!(
            r.frame()
                .instances
                .iter()
                .any(|i| i.fill == Color::WHITE.to_array()),
            "hovered"
        );
        assert_eq!(crate::counts::take().layouts, 0, "neither moved anything");
        assert!(!r.ui.needs_frame());
        label.set("b".into());
        r.frame();
        assert_eq!(crate::counts::take().layouts, 1, "text is laid out");
        r.size = (120.0, 100.0);
        r.frame();
        assert_eq!(
            crate::counts::take().layouts,
            1,
            "and so is a window of another size"
        );
    }

    #[test]
    fn a_look_while_hovered_follows_what_it_reads() {
        let (blue, red) = (Color::hex(0x0000ff), Color::hex(0xff0000));
        let tint = signal(blue);
        let view = col().child(
            row()
                .size(100.0, 40.0)
                .background(Color::WHITE)
                .hover(move |l| l.background(tint.get())),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        let fills =
            |out: &[Instance], c: Color| out.iter().filter(|i| i.fill == c.to_array()).count();
        let mut ts = TextSystem::new();
        r.ui.pointer_move(10.0, 10.0, &mut ts);
        assert_eq!(fills(&r.frame().instances, blue), 1);
        crate::counts::take();
        tint.set(red);
        let out = r.frame().instances;
        assert_eq!((fills(&out, blue), fills(&out, red)), (0, 1));
        assert_eq!(crate::counts::take().layouts, 0, "only painted again");
    }

    #[test]
    fn text_under_a_root_is_in_the_theme_s_color_unless_told() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let ours = Theme {
            text: Color::hex(0x00ff00),
            ..Theme::dark()
        };
        let theme = signal(ours.clone());
        let root = crate::reactive::Scope::new();
        let view = root.run(|| {
            crate::reactive::provide_context(theme);
            let view = col().child(text("abc"));
            crate::theme::follow_ink(view.id());
            view
        });
        let mut r = Rig::new(view, (200.0, 100.0));
        let glyphs = |out: &[Instance], c: Color| {
            out.iter()
                .filter(|i| i.params[0] == crate::gpu::KIND_GLYPH && i.fill == c.to_array())
                .count()
        };
        assert_eq!(glyphs(&r.frame().instances, ours.text), 3);
        let red = Color::hex(0xff0000);
        theme.update(|t| t.text = red);
        assert_eq!(glyphs(&r.frame().instances, red), 3);
        root.dispose();
    }

    #[test]
    fn text_shadows_are_its_glyphs_again_moved_and_under_them() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        use crate::style::TextShadow;
        let (shade, other) = (Color::hex(0x0000ff), Color::hex(0x00ff00));
        let shadow = signal(TextShadow::new(0.0, 1.0, shade));
        let (words, far) = (NodeRef::new(), NodeRef::new());
        let deep = Color::hex(0xff0000);
        let view = col()
            .color(Color::WHITE)
            .child(
                text("ab")
                    .text_shadow(shadow)
                    .span(span("c"))
                    .span(span("d").text_shadow(TextShadow::NONE))
                    .span(span("e").text_shadow(TextShadow::new(2.0, 0.0, other)))
                    .node_ref(words),
            )
            .child(
                text("f")
                    .text_shadow(TextShadow::new(0.0, 40.0, deep))
                    .node_ref(far),
            );
        let mut r = Rig::new(view, (200.0, 200.0));
        let glyphs = |out: &[Instance], c: Color| -> Vec<Instance> {
            out.iter()
                .filter(|i| i.params[0] == crate::gpu::KIND_GLYPH && i.fill == c.to_array())
                .copied()
                .collect()
        };
        let out = r.frame().instances;
        let ink = glyphs(&out, Color::WHITE);
        let (shadows, others) = (glyphs(&out, shade), glyphs(&out, other));
        assert_eq!(ink.len(), 6);
        assert_eq!(
            shadows.len(),
            3,
            "the text's, its first span's, not the second's"
        );
        assert_eq!(others.len(), 1, "the third span's own");
        for (sh, g) in shadows.iter().zip(&ink) {
            assert_eq!((sh.rect[0], sh.rect[1]), (g.rect[0], g.rect[1] + 1.0));
        }
        assert_eq!(others[0].rect[0], ink[4].rect[0] + 2.0);
        let first = |c: Color| out.iter().position(|i| i.fill == c.to_array()).unwrap();
        assert!(first(shade) < first(Color::WHITE), "drawn under the glyphs");

        // What it may draw in holds the shadows, when placed and when only
        // painted after a change.
        let reaches = |el: NodeRef<kind::Text>, by: f32| {
            let e = tree::with(|t| t.nodes[el.id().unwrap()].placed.extent);
            let b = el.bounds().unwrap();
            e.y + e.h >= b.y + b.h + by
        };
        assert!(reaches(far, 40.0), "placed");
        assert!(!reaches(words, 40.0));
        shadow.set(TextShadow::new(0.0, 40.0, shade));
        let out = r.frame().instances;
        assert!(reaches(words, 40.0), "changed");
        assert_eq!(glyphs(&out, shade)[0].rect[1], ink[0].rect[1] + 40.0);

        shadow.set(TextShadow::NONE);
        let out = r.frame().instances;
        assert!(glyphs(&out, shade).is_empty());
    }

    #[test]
    fn blurred_text_shadows_are_its_glyphs_blurred_and_bigger_by_the_blur() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        use crate::style::TextShadow;
        let shade = Color::hex(0x0000ff);
        // A blur of 4 is a standard deviation of 2: 6 pixels of room each way.
        let shadow = signal(TextShadow::new(0.0, 2.0, shade).blur(4.0));
        let words = NodeRef::new();
        let view = col().color(Color::WHITE).padding(20.0).child(
            text("ab")
                .underline(true)
                .text_shadow(shadow)
                .node_ref(words),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let of = |out: &[Instance], kind: f32, c: Color| -> Vec<Instance> {
            out.iter()
                .filter(|i| i.params[0] == kind && i.fill == c.to_array())
                .copied()
                .collect()
        };
        let out = r.frame().instances;
        let ink = of(&out, crate::gpu::KIND_GLYPH, Color::WHITE);
        let shadows = of(&out, crate::gpu::KIND_GLYPH, shade);
        assert_eq!((ink.len(), shadows.len()), (2, 2));
        for (sh, g) in shadows.iter().zip(&ink) {
            // On the whole pixel nearest, whatever quarter the glyph is on.
            let off = sh.rect[0] - (g.rect[0] - 6.0);
            assert!(off.abs() <= 1.0, "{sh:?} {g:?}");
            assert_eq!(sh.rect[1], g.rect[1] + 2.0 - 6.0);
            assert!(sh.rect[2] >= g.rect[2] + 11.0 && sh.rect[3] == g.rect[3] + 12.0);
        }
        // Its line's shadow is a box's, blurred as much and not cut out.
        let lines = of(&out, crate::gpu::KIND_SHADOW, shade);
        assert_eq!(lines.len(), 1);
        assert_eq!((lines[0].params[1], lines[0].border[3]), (2.0, 1.0));
        // What it may draw in holds what its blur spreads to.
        let e = tree::with(|t| t.nodes[words.id().unwrap()].placed.extent);
        let b = words.bounds().unwrap();
        assert!(e.y + e.h >= b.y + b.h + 2.0 + 6.0);

        // Too little to blur, it is the glyphs again.
        shadow.set(TextShadow::new(0.0, 2.0, shade).blur(0.1));
        let out = r.frame().instances;
        let shadows = of(&out, crate::gpu::KIND_GLYPH, shade);
        for (sh, g) in shadows.iter().zip(&ink) {
            assert_eq!(sh.rect, [g.rect[0], g.rect[1] + 2.0, g.rect[2], g.rect[3]]);
        }
    }

    #[test]
    fn several_text_shadows_are_drawn_the_last_first_and_all_under_the_glyphs() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        use crate::style::{TextShadow, TextShadows};
        let near = Color::hex(0x0000ff);
        let wide = Color::hex(0xff0000);
        let hard = Color::hex(0x00ff00);
        let (over, under) = (Color::hex(0xff00ff), Color::hex(0x00ffff));
        // A tight one over a wide one, over one not blurred at all.
        let shadows = signal(TextShadows::from([
            TextShadow::new(0.0, 1.0, near).blur(2.0),
            TextShadow::new(0.0, 2.0, wide).blur(8.0),
            TextShadow::new(3.0, 0.0, hard),
        ]));
        let words = NodeRef::new();
        let view = col().color(Color::WHITE).padding(20.0).child(
            text("ab")
                .underline(true)
                .text_shadows(shadows)
                .span(span("c").text_shadows([
                    TextShadow::new(0.0, 1.0, over).blur(2.0),
                    TextShadow::new(0.0, -1.0, under).blur(2.0),
                ]))
                .span(span("d").text_shadows(TextShadows::NONE))
                .node_ref(words),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let at = |out: &[Instance], kind: f32, c: Color| -> Vec<usize> {
            let of = |i: &Instance| i.params[0] == kind && i.fill == c.to_array();
            (0..out.len()).filter(|&k| of(&out[k])).collect()
        };
        let glyph = crate::gpu::KIND_GLYPH;
        let out = r.frame().instances;
        let ink = at(&out, glyph, Color::WHITE);
        let [near_at, wide_at, hard_at] = [near, wide, hard].map(|c| at(&out, glyph, c));
        assert_eq!(ink.len(), 4);
        assert_eq!((near_at.len(), wide_at.len(), hard_at.len()), (2, 2, 2));
        let (over_at, under_at) = (at(&out, glyph, over), at(&out, glyph, under));
        assert_eq!((over_at.len(), under_at.len()), (1, 1), "the span's own");

        // Each shadow of all the glyphs under the one before it, and all of
        // them under the glyphs.
        let before = |a: &[usize], b: &[usize]| a.iter().max() < b.iter().min();
        assert!(before(&hard_at, &wide_at) && before(&wide_at, &near_at));
        assert!(before(&near_at, &ink) && before(&over_at, &ink));
        assert!(before(&hard_at, &under_at) && before(&under_at, &near_at));
        // Each shadow's line under its glyphs, over the shadow after it.
        let wide_line = at(&out, crate::gpu::KIND_SHADOW, wide);
        let hard_line = at(&out, crate::gpu::KIND_RECT, hard);
        assert_eq!((wide_line.len(), hard_line.len()), (1, 1));
        assert!(before(&hard_at, &wide_line) && before(&wide_line, &wide_at));

        // Each as its own blur has it: 3 and 12 pixels of room each way.
        let g = out[ink[0]];
        let (n, w, h) = (out[near_at[0]], out[wide_at[0]], out[hard_at[0]]);
        assert_eq!((n.rect[3], w.rect[3]), (g.rect[3] + 6.0, g.rect[3] + 24.0));
        assert_eq!(n.rect[1], g.rect[1] + 1.0 - 3.0);
        assert_eq!(w.rect[1], g.rect[1] + 2.0 - 12.0);
        assert_eq!(h.rect, [g.rect[0] + 3.0, g.rect[1], g.rect[2], g.rect[3]]);
        // Blurred alike, two are the same glyph blurred once.
        let (o, u) = (out[over_at[0]], out[under_at[0]]);
        assert_eq!((o.uv, o.params[2]), (u.uv, u.params[2]));
        assert_eq!(o.rect[1], u.rect[1] + 2.0);
        // What it may draw in holds the one that reaches farthest.
        let e = tree::with(|t| t.nodes[words.id().unwrap()].placed.extent);
        let b = words.bounds().unwrap();
        assert!(e.y + e.h >= b.y + b.h + 2.0 + 12.0);

        // One of them, as one alone is.
        shadows.set(TextShadow::new(0.0, 1.0, near).into());
        let out = r.frame().instances;
        assert_eq!(at(&out, glyph, near).len(), 2);
        assert!(at(&out, glyph, wide).is_empty() && at(&out, glyph, hard).is_empty());
    }

    #[test]
    fn spans_are_set_in_their_own_font_and_color() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let red = Color::hex(0xff0000);
        let tint = signal(red);
        let tail = signal("ef".to_string());
        let size = signal(14.0);
        let (plain, mixed) = (NodeRef::new(), NodeRef::new());
        let view = col()
            .color(Color::WHITE)
            .child(text("abcdef").node_ref(plain))
            .child(
                text("ab")
                    .span(span("cd").color(tint).font_size(size))
                    .span(span(tail))
                    .node_ref(mixed),
            );
        let mut r = Rig::new(view, (300.0, 200.0));
        let glyphs = |out: &[Instance], c: Color| {
            out.iter()
                .filter(|i| i.params[0] == crate::gpu::KIND_GLYPH && i.fill == c.to_array())
                .count()
        };
        let out = r.frame().instances;
        assert_eq!(glyphs(&out, red), 2, "the span's own color");
        assert_eq!(glyphs(&out, Color::WHITE), 6 + 4, "the text's, around it");
        let height = |n: NodeRef<kind::Text>| n.bounds().unwrap().h;
        assert_eq!(height(mixed), height(plain), "one line, of the same font");

        // A bigger span makes its line higher.
        size.set(28.0);
        r.frame();
        assert!(height(mixed) >= 28.0 * 1.25, "{}", height(mixed));

        // A color is only painted again.
        crate::counts::take();
        let blue = Color::hex(0x0000ff);
        tint.set(blue);
        let out = r.frame().instances;
        assert_eq!((glyphs(&out, red), glyphs(&out, blue)), (0, 2));
        assert_eq!(crate::counts::take().layouts, 0, "nothing moved");

        // Its text is shaped again with the rest.
        tail.set("efgh".into());
        let out = r.frame().instances;
        assert_eq!(glyphs(&out, Color::WHITE), 6 + 6);
        assert_eq!(crate::counts::take().layouts, 1);
    }

    #[test]
    fn a_span_takes_clicks_and_hovering() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let (blue, red) = (Color::hex(0x0000ff), Color::hex(0xff0000));
        let link_clicks: Rc<Cell<Option<Rect>>> = Rc::default();
        let text_clicks = Rc::new(Cell::new(0));
        let over = signal(false);
        let s = NodeRef::new();
        let (got, n) = (link_clicks.clone(), text_clicks.clone());
        let view = col().color(Color::WHITE).child(
            text("aaaa ")
                .span(
                    span("link")
                        .color(blue)
                        .hover(move |l| l.color(red))
                        .on_hover(move |o| over.set(o))
                        .on_click(move |c| got.set(Some(c.bounds))),
                )
                .span(span(" bbbb"))
                .on_click(move |_| n.set(n.get() + 1))
                .node_ref(s),
        );
        let mut r = Rig::new(view, (300.0, 100.0));
        let text = s.id().unwrap();
        let (link, plain) = tree::with(|t| {
            let c = &t.get(text).unwrap().link.children;
            (c[0], c[1])
        });
        let rect = |id| tree::with(|t| t.get(id).unwrap().placed.rect);
        let (tb, lb, pb) = (s.bounds().unwrap(), rect(link), rect(plain));
        assert!(
            lb.x > tb.x + 10.0 && lb.w > 10.0 && lb.x + lb.w <= pb.x + 0.5,
            "{lb:?}"
        );
        assert!(
            lb.y >= tb.y && lb.y + lb.h <= tb.y + tb.h + 0.5,
            "{lb:?} in {tb:?}"
        );

        // Only a span that takes the pointer is told apart from its text.
        let mid = |b: Rect| (b.x + b.w / 2.0, b.y + b.h / 2.0);
        let (lx, ly) = mid(lb);
        assert_eq!(r.ui.hit_test(lx, ly), Some(link));
        assert_eq!(r.ui.hit_test(mid(pb).0, mid(pb).1), Some(text));
        assert_eq!(r.ui.hit_test(tb.x + 2.0, ly), Some(text));

        let glyphs = |out: &[Instance], c: Color| {
            out.iter()
                .filter(|i| i.params[0] == crate::gpu::KIND_GLYPH && i.fill == c.to_array())
                .count()
        };
        r.ui.pointer_move(lx, ly, &mut r.ts);
        flush();
        assert!(over.get());
        assert_eq!(r.ui.cursor(), Cursor::Pointer);
        let out = r.frame().instances;
        assert_eq!((glyphs(&out, red), glyphs(&out, blue)), (4, 0), "hovered");

        r.click(lx, ly);
        assert_eq!(link_clicks.get(), Some(lb), "the span's, with its bounds");
        assert_eq!(text_clicks.get(), 0, "the nearest takes it");
        assert_eq!(
            r.ui.focus.node,
            Some(text),
            "a span is not focused; its text is"
        );

        r.click(tb.x + 2.0, ly);
        flush();
        assert_eq!(text_clicks.get(), 1);
        assert!(!over.get());
        let out = r.frame().instances;
        assert_eq!((glyphs(&out, red), glyphs(&out, blue)), (0, 4));
    }

    #[test]
    fn a_span_broken_over_lines_is_where_its_glyphs_are() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let s = NodeRef::new();
        let view = col().child(
            text("aaaa ")
                .span(span("bbbb cccc").on_click(|_| {}))
                .span(span(" dddd"))
                .w(80.0)
                .node_ref(s),
        );
        let r = Rig::new(view, (300.0, 200.0));
        let text = s.id().unwrap();
        let (boxes, rect) = tree::with(|t| {
            let link = t.get(text).unwrap().link.children[0];
            let n = t.get(link).unwrap();
            match &n.kind {
                Kind::Span(sp) => (sp.boxes.clone(), n.placed.rect),
                _ => unreachable!(),
            }
        });
        assert_eq!(boxes.len(), 2, "one on each line: {boxes:?}");
        assert!(boxes[1].y > boxes[0].y);
        for b in &boxes {
            let (x, y) = (b.x + b.w / 2.0, b.y + b.h / 2.0);
            assert_eq!(r.ui.hit_test(x, y).map(|h| h != text), Some(true));
        }
        // In what joins them, but on neither, is the text
        // (the second line begins further left than the span did on the first).
        let (x, y) = (boxes[1].x + 1.0, boxes[0].y + boxes[0].h / 2.0);
        assert!(
            rect.contains(x, y) && !boxes.iter().any(|b| b.contains(x, y)),
            "{boxes:?} {rect:?} {x},{y}"
        );
        assert_eq!(r.ui.hit_test(x, y), Some(text));
    }

    #[test]
    fn a_span_inherits_its_texts_font() {
        if !TextSystem::new().has_fonts() {
            return;
        }
        let size = signal(14.0);
        let s = NodeRef::new();
        let view = col()
            .font_size(size)
            .child(text("a").span(span("b").bold().italic(true)).node_ref(s));
        let mut r = Rig::new(view, (200.0, 200.0));
        let fonts = || {
            tree::with(|t| match &t.get(s.id().unwrap()).unwrap().kind {
                Kind::Text(tn) => tn.shaped.as_ref().map(|sh| {
                    let (_, f) = &sh.spans[0];
                    (sh.font.size, f.size, f.weight, f.italic)
                }),
                _ => None,
            })
        };
        assert_eq!(fonts(), Some((14.0, 14.0, 700, true)));
        size.set(20.0);
        r.frame();
        assert_eq!(fonts(), Some((20.0, 20.0, 700, true)), "shaped again");
    }

    #[test]
    fn only_what_changed_is_styled_again() {
        let label = signal("a".to_string());
        let on = signal(false);
        let (a, b, late) = (NodeRef::new(), NodeRef::new(), NodeRef::new());
        let view = col()
            .child(text(label).node_ref(a))
            .child(text("still").node_ref(b))
            .child(col().font_size(30.0).child(crate::view::show(
                move || on.get(),
                move || text("late").node_ref(late),
            )));
        let mut r = Rig::new(view, (200.0, 200.0));
        let root = r.ui.root;
        let flag = |n: NodeId| tree::with(|t| t.get(n).unwrap().restyle);
        assert_eq!(flag(root), Restyle::Clean);
        label.set("b".into());
        flush();
        assert_eq!(flag(a.id().unwrap()), Restyle::Own);
        assert_eq!(flag(b.id().unwrap()), Restyle::Clean);
        assert_eq!(flag(root), Restyle::Below);
        r.frame();
        assert_eq!(flag(root), Restyle::Clean);
        // What is made later takes the font of where it is put.
        on.set(true);
        r.frame();
        let size = tree::with(|t| match &t.get(late.id().unwrap()).unwrap().kind {
            Kind::Text(tn) => tn.shaped.as_ref().map(|s| s.font.size),
            _ => None,
        });
        assert_eq!(size, Some(30.0));
        assert_eq!(flag(root), Restyle::Clean);
    }

    #[test]
    fn layout_and_fonts_follow_signals() {
        let pad = signal(10.0);
        let size = signal(14.0);
        let round = signal(0.0);
        let label = NodeRef::new();
        let view = col()
            .padding(move || crate::Edges::all(pad.get()))
            .font_size(size)
            .child(
                row()
                    .size(20.0, 20.0)
                    .radius(round)
                    .background(Color::WHITE),
            )
            .child(text("label").node_ref(label));
        let mut r = Rig::new(view, (200.0, 200.0));
        let white = |out: &[Instance]| {
            *out.iter()
                .find(|i| i.fill == Color::WHITE.to_array())
                .unwrap()
        };
        assert_eq!(white(&r.frame().instances).rect, [10.0, 10.0, 20.0, 20.0]);
        let height = || label.bounds().map_or(0.0, |b| b.h);
        let before = height();
        pad.set(30.0);
        round.set(5.0);
        size.set(28.0);
        let box_ = white(&r.frame().instances);
        assert_eq!(box_.rect, [30.0, 30.0, 20.0, 20.0]);
        assert_eq!(box_.radii, [5.0; 4]);
        let font = tree::with(|t| match &t.get(label.id().unwrap()).unwrap().kind {
            Kind::Text(tn) => tn.shaped.as_ref().map(|s| s.font.size),
            _ => None,
        });
        assert_eq!(font, Some(28.0), "the text under it was shaped again");
        assert!(height() > before);
    }

    #[test]
    fn corners_each_their_own() {
        let c = signal(Corners::top(12.0));
        let view = col().child(
            row()
                .size(60.0, 40.0)
                .corners(c)
                .border(4.0, Color::BLACK)
                .background(Color::WHITE)
                .clip()
                .child(row().size(60.0, 40.0).background(Color::hex(0x336699))),
        );
        let mut r = Rig::new(view, (200.0, 200.0));
        let find =
            |out: &[Instance], c: Color| *out.iter().find(|i| i.fill == c.to_array()).unwrap();
        let out = r.frame().instances;
        assert_eq!(find(&out, Color::WHITE).radii, [12.0, 12.0, 0.0, 0.0]);
        // What it clips is cut off by its corners inside the border.
        assert_eq!(
            find(&out, Color::hex(0x336699)).round_clip_radii,
            [8.0, 8.0, 0.0, 0.0]
        );
        c.set(Corners::new(1.0, 2.0, 3.0, 4.0));
        assert_eq!(
            find(&r.frame().instances, Color::WHITE).radii,
            [1.0, 2.0, 3.0, 4.0]
        );
    }

    #[test]
    fn each_surface_takes_its_own_focus() {
        // Two windows opened at once, each with something that wants the focus.
        let mut a = Rig::new(
            col().child(row().size(10.0, 10.0).focusable()),
            (100.0, 100.0),
        );
        let (first, second) = (
            col().child(row().size(10.0, 10.0).focusable().autofocus()),
            col().child(row().size(10.0, 10.0).focusable().autofocus()),
        );
        let mut b = Rig::new(first, (100.0, 100.0));
        let c = Rig::new(second, (100.0, 100.0));
        a.frame();
        assert!(a.ui.focus.node.is_none());
        assert!(b.ui.focus.node.is_some() && c.ui.focus.node.is_some());
        assert_ne!(b.ui.focus.node, c.ui.focus.node);
        b.frame();
        assert!(tree::with(|t| t.focus_requests.is_empty()));
    }

    #[test]
    fn what_is_out_of_the_flow_is_over_what_is_in_it() {
        let n = signal(0);
        // The one taken out of the flow comes first, and is still on top.
        let view = col()
            .child(
                row()
                    .absolute()
                    .top(0.0)
                    .left(0.0)
                    .size(50.0, 50.0)
                    .background(Color::WHITE)
                    .on_click(move |_| n.set(1)),
            )
            .child(
                row()
                    .size(50.0, 50.0)
                    .background(Color::BLACK)
                    .on_click(move |_| n.set(2)),
            );
        let mut r = Rig::new(view, (100.0, 100.0));
        let out = r.frame().instances;
        let at = |c: Color| out.iter().position(|i| i.fill == c.to_array()).unwrap();
        assert!(at(Color::WHITE) > at(Color::BLACK), "painted after");
        r.click(10.0, 10.0);
        assert_eq!(n.get(), 1, "and it takes the click");
        // Tab goes by the order they were given in, not the order they are
        // drawn in: from the one clicked, the first given, to the second.
        press(&mut r, Keysym::Tab, "\t");
        press(&mut r, Keysym::space, " ");
        assert_eq!(n.get(), 2);
        press(&mut r, Keysym::Tab, "\t");
        press(&mut r, Keysym::space, " ");
        assert_eq!(n.get(), 1, "and around again");
    }

    /// A box of 100 by 40 at (20, 20) with a tail under it and a hole cut
    /// out of its right side, both as big as `k` says.
    fn bubble(k: crate::Signal<f32>, clicks: crate::Signal<u32>) -> El<kind::Div> {
        col().padding(20.0).child(
            row()
                .size(100.0, 40.0)
                .background(Color::WHITE)
                .on_click(move |_| clicks.update(|n| *n += 1))
                .shape(move |r, s| {
                    let k = k.get();
                    s.add(Triangle::new(
                        (20.0, r.h),
                        (40.0, r.h),
                        (30.0, r.h + 10.0 * k),
                    ));
                    s.cut(Circle::new((r.w, r.h / 2.0), 8.0 * k));
                }),
        )
    }

    #[test]
    fn a_shape_is_painted_and_takes_the_pointer_by_its_outline() {
        let (k, clicks) = (signal(1.0), signal(0));
        let mut r = Rig::new(bubble(k, clicks), (200.0, 200.0));
        let frame = r.frame();
        let shaped: Vec<_> = frame
            .instances
            .iter()
            .filter(|i| i.params[3] > 0.0)
            .collect();
        assert_eq!(shaped.len(), 1);
        let i = shaped[0];
        assert_eq!(
            i.uv,
            [20.0, 20.0, 100.0, 40.0],
            "its box is as layout put it"
        );
        assert_eq!(
            i.rect,
            [20.0, 20.0, 100.0, 50.0],
            "and it draws where its tail is"
        );
        assert_eq!((i.params[2], i.params[3]), (0.0, 2.0));
        assert_eq!(frame.parts.len(), 6, "three to a part");

        r.click(50.0, 65.0);
        assert_eq!(clicks.get(), 1, "the tail is part of it");
        r.click(60.0, 65.0);
        assert_eq!(clicks.get(), 1, "what is beside the tail is not");
        r.click(117.0, 40.0);
        assert_eq!(clicks.get(), 1, "nor what was cut out of the box");
        r.click(105.0, 40.0);
        assert_eq!(clicks.get(), 2);
    }

    #[test]
    fn a_shape_follows_signals_and_its_box() {
        let (k, clicks) = (signal(1.0), signal(0));
        let wide = signal(100.0);
        let view = col().padding(20.0).child(
            row()
                .w(wide)
                .h(40.0)
                .background(Color::WHITE)
                .on_click(move |_| clicks.update(|n| *n += 1))
                .shape(move |r, s| {
                    s.add(Circle::new((r.w, r.h / 2.0), 10.0 * k.get()));
                }),
        );
        let mut r = Rig::new(view, (300.0, 200.0));
        let shaped = |r: &mut Rig| {
            let out = r.frame().instances;
            out.into_iter()
                .find(|i| i.params[0] == 0.0 && i.fill == Color::WHITE.to_array())
        };
        assert_eq!(shaped(&mut r).unwrap().rect, [20.0, 20.0, 110.0, 40.0]);
        crate::counts::take();

        k.set(2.0);
        flush();
        assert!(r.ui.needs_frame());
        assert_eq!(shaped(&mut r).unwrap().rect, [20.0, 20.0, 120.0, 40.0]);
        assert_eq!(
            crate::counts::take().layouts,
            0,
            "a shape that changes is only painted"
        );
        assert!(!r.ui.needs_frame());
        r.click(135.0, 40.0);
        assert_eq!(clicks.get(), 1, "and the pointer finds it as it is now");

        k.set(0.0);
        let i = shaped(&mut r).unwrap();
        assert_eq!(
            (i.rect, i.params[3]),
            ([20.0, 20.0, 100.0, 40.0], 0.0),
            "nothing left of it"
        );

        // The closure is run again for a box of another size.
        k.set(1.0);
        wide.set(200.0);
        assert_eq!(shaped(&mut r).unwrap().rect, [20.0, 20.0, 210.0, 40.0]);
        assert!(!r.ui.needs_frame(), "in the frame that laid it out");
    }

    #[test]
    fn what_a_shape_adds_is_painted_though_its_box_is_out_of_view() {
        let k = signal(0.0);
        // The box is just above what the scrolled box shows.
        let view = scroll().size(100.0, 50.0).child(
            col()
                .child(
                    row()
                        .size(50.0, 20.0)
                        .background(Color::WHITE)
                        .shape(move |r, s| {
                            s.add(Circle::new((r.w / 2.0, r.h), 30.0 * k.get()));
                        }),
                )
                .child(row().size(50.0, 200.0)),
        );
        let mut r = Rig::new(view, (100.0, 50.0));
        r.ui.pointer_move(50.0, 25.0, &mut r.ts);
        r.wheel(0.0, 400.0);
        let scroll = tree::with(|t| t.get(r.ui.root).unwrap().placed.scroll);
        assert!(scroll >= 20.0, "{scroll}");
        let white = |r: &mut Rig| {
            let out = r.frame().instances;
            out.iter().any(|i| i.fill == Color::WHITE.to_array())
        };
        assert!(!white(&mut r), "scrolled away, it is not painted");
        k.set(1.0 + scroll / 30.0);
        assert!(white(&mut r), "what it adds reaches into view");
    }

    #[test]
    fn gradients_and_inset_shadows_are_painted_with_the_shape() {
        use crate::gpu::{KIND_INSET_SHADOW, KIND_RECT};
        use crate::style::{Gradient, Shadow};
        let (a, b) = (Color::hex(0x112233), Color::hex(0x445566));
        let view = col().child(
            row()
                .size(100.0, 40.0)
                .gradient(Gradient::linear(crate::Angle::deg(90.0), [a, b]))
                .shadow(Shadow::new(0.0, 2.0, 4.0, Color::BLACK).inset())
                .hover(|l| l.background(Color::WHITE))
                .shape(|_, s| {
                    s.add(Circle::new((50.0, 40.0), 10.0));
                }),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        let f = r.frame();
        let rect = f
            .instances
            .iter()
            .find(|i| i.params[0] == KIND_RECT)
            .unwrap();
        // The shape's three, then the gradient, then what names it.
        assert_eq!((rect.params[2], rect.params[3]), (0.0, 1.0));
        let names = f.parts[rect.params[1] as usize - 1];
        assert_eq!((names[0], names[1]), (4.0, 0.0));
        let at = names[0] as usize - 1;
        assert_eq!(at, 3);
        // A line to the right: it starts at the left edge, a box's width long.
        let near = |x: [f32; 4], y: [f32; 4]| x.iter().zip(y).all(|(x, y)| (x - y).abs() < 1e-4);
        assert!(
            near(f.parts[at], [0.0, 2.0, 0.0, 20.0]),
            "{:?}",
            f.parts[at]
        );
        assert!(
            near(f.parts[at + 1], [0.01, 0.0, 0.0, 0.0]),
            "{:?}",
            f.parts[at + 1]
        );
        assert_eq!(f.parts[at + 4], b.to_array());
        assert_eq!(f.parts[at + 5][0], 1.0);
        let inset = f
            .instances
            .iter()
            .position(|i| i.params[0] == KIND_INSET_SHADOW);
        let rect_at = f.instances.iter().position(|i| i.params[0] == KIND_RECT);
        assert!(inset > rect_at, "over the background");

        // A color while hovered takes the gradient's place.
        r.ui.pointer_move(50.0, 20.0, &mut r.ts);
        let f = r.frame();
        let rect = f
            .instances
            .iter()
            .find(|i| i.params[0] == KIND_RECT)
            .unwrap();
        assert_eq!((rect.params[1], rect.fill), (0.0, Color::WHITE.to_array()));
    }

    #[test]
    fn a_border_takes_a_gradient_of_its_own_and_a_color_while_hovered() {
        use crate::gpu::KIND_RECT;
        use crate::style::Gradient;
        let (a, b) = (Color::hex(0x112233), Color::hex(0x445566));
        let view = col().child(
            row()
                .size(100.0, 40.0)
                .background(a)
                .border_width(2.0)
                .border_gradient(Gradient::radial([a, b, a]))
                .opacity(0.5)
                .hover(|l| l.border_color(Color::WHITE)),
        );
        let mut r = Rig::new(view, (200.0, 100.0));
        let f = r.frame();
        let rect = f
            .instances
            .iter()
            .find(|i| i.params[0] == KIND_RECT)
            .unwrap();
        assert_eq!(rect.border, [2.0; 4]);
        assert_eq!(rect.fill, a.alpha(0.5).to_array());
        // Its alpha is the opacity; its colors are the gradient's.
        assert_eq!(rect.border_color, Color::WHITE.alpha(0.5).to_array());
        let names = f.parts[rect.params[1] as usize - 1];
        assert_eq!(names[0], 0.0, "the background is a color");
        let at = names[1] as usize - 1;
        // A radial one, centered in the box, of three stops.
        assert_eq!(f.parts[at][..2], [1.0, 3.0]);
        assert_eq!(f.parts[at][2..], [50.0, 20.0]);
        assert_eq!(f.parts[at + 4], b.to_array());

        // A color while hovered takes the gradient's place.
        r.ui.pointer_move(50.0, 20.0, &mut r.ts);
        let f = r.frame();
        let rect = f
            .instances
            .iter()
            .find(|i| i.params[0] == KIND_RECT)
            .unwrap();
        assert_eq!(rect.params[1], 0.0);
        assert_eq!(rect.border_color, Color::WHITE.alpha(0.5).to_array());
    }

    #[test]
    fn a_border_width_alone_draws_nothing() {
        use crate::gpu::KIND_RECT;
        let view = col().child(row().size(100.0, 40.0).border_width(2.0));
        let mut r = Rig::new(view, (200.0, 100.0));
        let f = r.frame();
        assert!(f.instances.iter().all(|i| i.params[0] != KIND_RECT));
    }

    #[test]
    fn shadows_are_drawn_first_over_the_rest_and_inset_over_the_background() {
        use crate::gpu::{KIND_INSET_SHADOW, KIND_RECT, KIND_SHADOW};
        use crate::style::Shadow;
        let c = |n: u32| Color::hex(n);
        let shadows = [
            Shadow::new(0.0, 0.0, 2.0, c(1)),
            Shadow::new(0.0, 0.0, 2.0, c(2)).inset(),
            Shadow::new(0.0, 0.0, 20.0, c(3)),
            Shadow::new(0.0, 0.0, 2.0, c(4)).inset(),
        ];
        let view = col().padding(40.0).child(
            row()
                .size(100.0, 40.0)
                .background(Color::WHITE)
                .shadows(shadows)
                .focused(move |l| l.shadow(Shadow::new(0.0, 0.0, 0.0, c(5)).spread(2.0)))
                .focusable(),
        );
        let mut r = Rig::new(view, (200.0, 140.0));
        let drawn = |r: &mut Rig| -> Vec<(f32, [f32; 4])> {
            r.frame()
                .instances
                .iter()
                .filter(|i| [KIND_SHADOW, KIND_INSET_SHADOW, KIND_RECT].contains(&i.params[0]))
                .map(|i| (i.params[0], i.fill))
                .collect()
        };
        assert_eq!(
            drawn(&mut r),
            [
                (KIND_SHADOW, c(3).to_array()),
                (KIND_SHADOW, c(1).to_array()),
                (KIND_RECT, Color::WHITE.to_array()),
                (KIND_INSET_SHADOW, c(4).to_array()),
                (KIND_INSET_SHADOW, c(2).to_array()),
            ]
        );
        // Only those outside reach out of the box: the blur of 20 does.
        let id = tree::with(|t| t.get(r.ui.root).unwrap().link.children[0]);
        assert_eq!(tree::with(|t| t.get(id).unwrap().shadow_reach()), 30.0);

        // A look while focused gives the shadows anew, all of them.
        press(&mut r, Keysym::Tab, "\t");
        assert_eq!(
            drawn(&mut r),
            [
                (KIND_SHADOW, c(5).to_array()),
                (KIND_RECT, Color::WHITE.to_array())
            ]
        );
    }

    #[test]
    fn nodes_stay_small() {
        // A tripwire, not a budget to count bytes against: it is there to
        // catch a kind's own state (an input's is some 800 bytes) or the
        // handlers few nodes have (`Handlers`, `StateLooks`) put in the node
        // itself, which would make every box several times bigger. A few
        // more numbers in a node are no reason to split it up.
        assert!(
            std::mem::size_of::<tree::Node>() <= 512,
            "{}",
            std::mem::size_of::<tree::Node>()
        );
    }

    #[test]
    fn right_and_middle_clicks() {
        let log = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (l1, l2, l3, l4) = (log.clone(), log.clone(), log.clone(), log.clone());
        let view = col().child(
            row()
                .size(50.0, 50.0)
                .on_click(move |_| l1.borrow_mut().push("left"))
                .on_click(move |_| l2.borrow_mut().push("left again"))
                .on_right_click(move |c| {
                    l3.borrow_mut().push(if c.button == Button::Right {
                        "right"
                    } else {
                        "?"
                    })
                })
                .on_middle_click(move |_| l4.borrow_mut().push("middle")),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        r.click(10.0, 10.0);
        for b in [0x111, 0x112] {
            r.ui.button(b, true, &mut r.ts);
            assert!(r.ui.button(b, false, &mut r.ts).changed);
        }
        // Pressed on it, let go elsewhere: no click.
        r.ui.button(0x111, true, &mut r.ts);
        r.ui.pointer_move(90.0, 90.0, &mut r.ts);
        assert!(!r.ui.button(0x111, false, &mut r.ts).changed);
        // The Menu key, on what is focused.
        press(&mut r, Keysym::Tab, "\t");
        press(&mut r, Keysym::Menu, "");
        assert_eq!(
            *log.borrow(),
            ["left", "left again", "right", "middle", "right"]
        );
    }

    #[test]
    fn the_wheel_goes_to_handlers_before_boxes() {
        let zoom = signal(0.0);
        let view = col().child(
            scroll()
                .h(100.0)
                .on_wheel(move |w| {
                    if w.mods.ctrl {
                        zoom.update(|z| *z += w.delta.y);
                    }
                    w.mods.ctrl
                })
                .children((0..10).map(|_| row().h(30.0))),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let scrolled = || {
            tree::with(|t| {
                t.nodes
                    .values()
                    .find(|n| n.scrolls())
                    .unwrap()
                    .placed
                    .scroll
            })
        };
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.wheel(0.0, 30.0);
        assert_eq!(
            (scrolled(), zoom.get()),
            (30.0, 0.0),
            "not taken: the box scrolls"
        );
        let ctrl = Mods {
            ctrl: true,
            ..Mods::default()
        };
        r.ui.key(Keysym::Control_L, "", true, ctrl, &mut r.ts);
        assert!(r.wheel(0.0, 30.0).changed);
        assert_eq!((scrolled(), zoom.get()), (30.0, 30.0), "taken: it does not");
    }

    #[test]
    fn what_scrolls_under_the_pointer_does_not_take_the_wheel() {
        let taken = signal(0);
        let view = col().child(scroll().h(100.0).children((0..10).map(move |i| {
            let r = row().h(30.0);
            if i >= 2 {
                r.on_wheel(move |_| {
                    taken.update(|n| *n += 1);
                    true
                })
            } else {
                r
            }
        })));
        let mut r = Rig::new(view, (100.0, 100.0));
        let scrolled = || {
            tree::with(|t| {
                t.nodes
                    .values()
                    .find(|n| n.scrolls())
                    .unwrap()
                    .placed
                    .scroll
            })
        };
        // Over the second row; the third and those after it, which take
        // the wheel, come under the pointer as the box goes.
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.ui.scroll(0.0, 30.0, r.clock);
        flush();
        for _ in 0..30 {
            r.clock += std::time::Duration::from_millis(8);
            r.ui.tick(r.clock);
            r.frame();
            r.ui.pointer_move(50.0, 50.0, &mut r.ts);
            if scrolled() > 15.0 {
                break;
            }
        }
        let before = scrolled();
        r.wheel(0.0, 30.0);
        let after = scrolled();
        assert!(after > before && taken.get() == 0, "the box keeps it");
        // Once the box is still, what is under the pointer takes it.
        r.ui.pointer_move(50.0, 50.0, &mut r.ts);
        r.wheel(0.0, 30.0);
        assert_eq!((scrolled(), taken.get()), (after, 1));
    }

    #[test]
    fn a_run_a_handler_took_stays_with_it() {
        let taken = signal(0);
        let view = col().child(
            scroll()
                .h(100.0)
                .child(row().h(30.0).on_wheel(move |_| {
                    taken.update(|n| *n += 1);
                    true
                }))
                .children((0..9).map(|_| row().h(30.0))),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        let scrolled = || {
            tree::with(|t| {
                t.nodes
                    .values()
                    .find(|n| n.scrolls())
                    .unwrap()
                    .placed
                    .scroll
            })
        };
        let ms = |n| std::time::Duration::from_millis(n);
        r.ui.pointer_move(50.0, 10.0, &mut r.ts);
        r.ui.scroll(0.0, 15.0, r.clock);
        // The pointer leaves it as the moves go on.
        r.ui.pointer_move(50.0, 70.0, &mut r.ts);
        r.clock += ms(30);
        r.ui.scroll(0.0, 15.0, r.clock);
        r.settle();
        assert_eq!((scrolled(), taken.get()), (0.0, 2), "the run is its");
        // A run begun away from it scrolls the box.
        r.ui.pointer_move(50.0, 70.0, &mut r.ts);
        r.wheel(0.0, 15.0);
        assert_eq!((scrolled(), taken.get()), (15.0, 2));
    }

    #[test]
    fn a_box_that_scrolls_sideways() {
        let seen = signal(Scrolled::default());
        let last = NodeRef::new();
        let view = col().child(
            crate::view::scroll_x()
                .w(100.0)
                .h(50.0)
                .on_scroll(move |s| seen.set(*s))
                .children((0..9).map(|_| row().w(30.0).background(Color::WHITE)))
                .child(row().w(30.0).node_ref(last)),
        );
        let mut r = Rig::new(view, (100.0, 100.0));
        assert_eq!(
            seen.get(),
            Scrolled {
                offset: 0.0,
                max: 200.0
            }
        );
        r.ui.pointer_move(50.0, 25.0, &mut r.ts);
        assert!(!r.wheel(0.0, 40.0).redraw, "the wheel goes up and down");
        assert!(r.wheel(40.0, 0.0).redraw);
        r.frame();
        assert_eq!(seen.get().offset, 40.0);
        // With Shift, the wheel goes sideways.
        let shift = Mods {
            shift: true,
            ..Mods::default()
        };
        r.ui.key(Keysym::Shift_L, "", true, shift, &mut r.ts);
        r.wheel(0.0, 20.0);
        let out = r.frame().instances;
        assert_eq!(seen.get().offset, 60.0);
        assert!(
            out.iter().any(|i| i.rect == [0.0, 0.0, 30.0, 50.0]),
            "the third, now at the left: {out:?}"
        );
        last.scroll_into_view();
        r.frame();
        assert_eq!(seen.get().offset, 200.0);
    }

    #[test]
    fn focus_keys_let_go_and_the_pointer_are_told() {
        let log = Rc::new(std::cell::RefCell::new(Vec::new()));
        let (l1, l2, l3, l4) = (log.clone(), log.clone(), log.clone(), log.clone());
        let view = col()
            .on_focus(move |on| l1.borrow_mut().push(format!("group {on}")))
            .on_key_up(move |k| {
                l2.borrow_mut().push(format!("up {:?}", k.sym));
                true
            })
            .child(
                row()
                    .size(50.0, 50.0)
                    .focusable()
                    .on_focus(move |on| l3.borrow_mut().push(format!("item {on}")))
                    .on_pointer_move(move |p| {
                        l4.borrow_mut()
                            .push(format!("at {} {}", p.local.x, p.local.y))
                    }),
            )
            .child(row().size(50.0, 50.0).focusable());
        let mut r = Rig::new(view, (100.0, 100.0));
        press(&mut r, Keysym::Tab, "\t");
        press(&mut r, Keysym::Tab, "\t");
        assert!(
            r.ui.key(Keysym::a, "a", false, Mods::default(), &mut r.ts)
                .changed
        );
        r.ui.pointer_move(10.0, 20.0, &mut r.ts);
        press(&mut r, Keysym::Escape, "");
        let log = log.borrow();
        assert_eq!(
            *log,
            [
                "item true",
                "group true",
                "item false",
                "up XK_a",
                "at 10 20",
                "group false"
            ],
            "{log:?}"
        );
    }

    #[test]
    fn the_pointer_goes_through_what_lets_it() {
        let n = signal(0);
        let view = col()
            .child(
                row()
                    .size(50.0, 50.0)
                    .on_click(move |_| n.update(|n| *n += 1)),
            )
            .child(
                row()
                    .absolute()
                    .top(0.0)
                    .left(0.0)
                    .size(50.0, 50.0)
                    .pass_through(),
            );
        let mut r = Rig::new(view, (100.0, 100.0));
        r.click(10.0, 10.0);
        assert_eq!(n.get(), 1);
    }

    #[test]
    fn tooltips_show_after_a_rest_and_go_when_the_pointer_does() {
        let view = col()
            .padding(10.0)
            .child(row().size(50.0, 20.0).tooltip("Saves the file"));
        let mut r = Rig::new(view, (200.0, 200.0));
        r.ui.pointer_move(20.0, 20.0, &mut r.ts);
        flush();
        crate::task::run(std::time::Instant::now());
        flush();
        assert!(r.frame().popups.is_empty(), "not at once");
        crate::task::run(std::time::Instant::now() + std::time::Duration::from_secs(1));
        flush();
        let popups = r.frame().popups;
        assert_eq!(popups.len(), 1);
        assert_eq!(popups[0].kind, tree::PopupKind::Tooltip);
        assert_eq!(popups[0].placement, Placement::Below);
        r.ui.pointer_move(150.0, 150.0, &mut r.ts);
        flush();
        assert!(r.frame().popups.is_empty());
    }

    #[test]
    fn tooltips_with_no_words_do_not_show() {
        let words = signal(String::new());
        let view = col()
            .padding(10.0)
            .child(row().size(50.0, 20.0).tooltip(move || words.get()));
        let mut r = Rig::new(view, (200.0, 200.0));
        r.ui.pointer_move(20.0, 20.0, &mut r.ts);
        flush();
        crate::task::run(std::time::Instant::now());
        flush();
        crate::task::run(std::time::Instant::now() + std::time::Duration::from_secs(1));
        flush();
        assert!(r.frame().popups.is_empty(), "nothing to say");
        words.set("Saves the file".into());
        flush();
        assert_eq!(
            r.frame().popups.len(),
            1,
            "words to say, the pointer resting"
        );
        words.set(String::new());
        flush();
        assert!(r.frame().popups.is_empty(), "nothing again");
    }

    #[test]
    fn popups_come_with_the_frame() {
        let open = signal(true);
        let dismissed = Rc::new(Cell::new(false));
        let d = dismissed.clone();
        let view = col().padding(10.0).child(row().size(50.0, 20.0).popup(
            crate::Popup::menu(open, || col().child(text("menu"))).on_dismiss(move || d.set(true)),
        ));
        let mut r = Rig::new(view, (200.0, 200.0));
        let frame = r.frame();
        assert_eq!(frame.popups.len(), 1);
        let p = frame.popups[0];
        assert_eq!(
            p.anchor,
            Rect {
                x: 10.0,
                y: 10.0,
                w: 50.0,
                h: 20.0
            }
        );
        // Laid out on its own, as big as its content.
        let mut popup = Ui::for_root(p.root);
        let f = popup.frame(Fit::Content, 1.0, &mut r.ts, &mut r.im);
        assert!(f.size.0 > 10.0 && f.size.1 > 10.0, "{:?}", f.size);
        Ui::dismiss(p.root);
        assert!(!open.get());
        assert!(dismissed.get());
        assert!(r.frame().popups.is_empty());
        assert!(
            tree::with(|t| t.get(p.root).is_none()),
            "its nodes went with it"
        );
    }
    #[test]
    fn a_popup_set_open_again_stays() {
        let open = signal(true);
        let view = row()
            .size(50.0, 20.0)
            .popup(crate::Popup::dropdown(open, || col().child(text("rows"))));
        let mut r = Rig::new(view, (200.0, 200.0));
        let first = r.frame().popups[0].root;
        open.set(true);
        flush();
        let frame = r.frame();
        assert_eq!(frame.popups.len(), 1);
        assert_eq!(frame.popups[0].root, first, "the same popup, not another");
    }

    #[test]
    fn a_popups_surface_has_room_for_its_shadow() {
        let mut ts = TextSystem::new();
        let mut im = images();
        let shadow = crate::Shadow::new(0.0, 4.0, 8.0, Color::BLACK);
        // Reaching 1.5 × 8 + 4 = 16 every way; the shadow of what is in
        // it is cut off by it, so it needs none.
        let card = col()
            .size(60.0, 30.0)
            .clip()
            .shadow(shadow)
            .child(row().size(20.0, 20.0).shadow(shadow));
        let mut ui = Ui::new(card);
        let f = ui.frame(Fit::Content, 1.0, &mut ts, &mut im);
        assert_eq!(f.size, (92.0, 62.0));
        assert_eq!(
            f.content,
            Rect {
                x: 16.0,
                y: 16.0,
                w: 60.0,
                h: 30.0
            }
        );
        assert_eq!(ui.hit_test(10.0, 10.0), None, "the shadow takes nothing");
        assert!(ui.hit_test(17.0, 17.0).is_some(), "its box does");
        // A window has none.
        let mut ui = Ui::new(col().shadow(shadow));
        let f = ui.frame(Fit::Window(50.0, 50.0), 1.0, &mut ts, &mut im);
        assert_eq!(
            (f.size, f.content.x, f.content.w),
            ((50.0, 50.0), 0.0, 50.0)
        );
        // A framed one is as big as it is told, with the room around it,
        // and none once its view draws no shadow (maximized).
        let lifted = signal(true);
        let mut ui = Ui::new(col().shadows(move || match lifted.get() {
            true => crate::Shadows::from(shadow),
            false => crate::Shadows::default(),
        }));
        let f = ui.frame(Fit::Framed(50.0, 40.0), 1.0, &mut ts, &mut im);
        assert_eq!(f.size, (82.0, 72.0));
        assert_eq!(
            f.content,
            Rect {
                x: 16.0,
                y: 16.0,
                w: 50.0,
                h: 40.0
            }
        );
        assert_eq!(ui.hit_test(10.0, 10.0), None, "the shadow takes nothing");
        lifted.set(false);
        flush();
        let f = ui.frame(Fit::Framed(60.0, 40.0), 1.0, &mut ts, &mut im);
        assert_eq!((f.size, f.content.x), ((60.0, 40.0), 0.0));
    }

    #[test]
    fn a_framed_windows_edges_reach_into_the_room_around_it() {
        use crate::decor::{OUTSIDE, decorated};
        let mut ts = TextSystem::new();
        let mut im = images();
        let (csd, title) = (signal(true), signal(String::new()));
        let win = crate::app::WindowRef::test();
        let root = decorated(win, csd, title, true, None, col().any());
        let mut ui = Ui::new(root);
        let f = ui.frame(Fit::Framed(100.0, 80.0), 1.0, &mut ts, &mut im);
        // With no shadow, the room is the edges' own.
        assert_eq!(f.content.x, OUTSIDE);
        assert_eq!(f.size, (100.0 + 2.0 * OUTSIDE, 80.0 + 2.0 * OUTSIDE));
        let cursor = |x, y| {
            let id = ui.hit_test(x, y)?;
            tree::with(|t| t.nodes[id].interact.cursor)
        };
        // Out of the window on its left, and in its top left corner.
        let mid = OUTSIDE + 40.0;
        assert_eq!(cursor(1.0, mid), Some(Cursor::ResizeW));
        assert_eq!(cursor(1.0, 1.0), Some(Cursor::ResizeNw));
        assert_eq!(cursor(OUTSIDE + 2.0, mid), Some(Cursor::ResizeW));
        assert_ne!(cursor(OUTSIDE + 20.0, mid), Some(Cursor::ResizeW));
    }

    #[test]
    fn shown_follows_where_an_element_shows() {
        let (inside, there) = (NodeRef::<kind::Scroll>::new(), signal(true));
        let item = NodeRef::new();
        let view = col().child(
            scroll()
                .h(100.0)
                .node_ref(inside)
                .child(row().h(150.0).no_shrink())
                .child(crate::view::show(
                    move || there.get(),
                    move || row().h(20.0).no_shrink().node_ref(item),
                )),
        );
        let shown = item.shown();
        let mut r = Rig::new(view, (100.0, 200.0));
        let s = shown.get().expect("placed");
        assert_eq!((s.rect.y, s.rect.h), (150.0, 20.0));
        assert!(!s.visible && s.clip.is_empty(), "below the box: {s:?}");
        assert_eq!(s.scale, 1.0);

        // Scrolled as far as it goes, it shows, and its rect is where it shows.
        inside.scroll_to(70.0);
        r.frame();
        let s = shown.get().expect("placed");
        assert_eq!(s.rect.y, 80.0);
        assert!(s.visible);
        assert_eq!((s.clip.y, s.clip.h), (80.0, 20.0));

        // Half of it out of the box, only that half is in the clip.
        inside.scroll_to(60.0);
        r.frame();
        let s = shown.get().expect("placed");
        assert_eq!((s.rect.y, s.clip.y, s.clip.h), (90.0, 90.0, 10.0));

        there.set(false);
        r.frame();
        assert_eq!(shown.get(), None, "gone with its element");
    }

    #[test]
    fn shown_asked_late_comes_without_anything_else_changing() {
        let item = NodeRef::new();
        let view = col().child(row().size(30.0, 40.0).node_ref(item));
        let mut r = Rig::new(view, (100.0, 100.0));
        let shown = item.shown();
        assert_eq!(shown.get(), None, "nothing is told until a frame");
        assert!(tree::with(|t| t.is_dirty(r.ui.root)), "it asks for one");
        r.frame();
        assert_eq!(
            shown.get().map(|s| (s.rect.w, s.rect.h)),
            Some((30.0, 40.0))
        );
    }

    #[test]
    fn an_external_texture_is_laid_out_again_only_for_a_new_size() {
        let tex = crate::image::ExternalTexture::new();
        let el = NodeRef::new();
        let view = col()
            .items_start()
            .child(crate::view::image(tex).node_ref(el));
        let mut r = Rig::new(view, (100.0, 100.0));
        assert_eq!(
            el.bounds().map(|b| (b.w, b.h)),
            Some((0.0, 0.0)),
            "given nothing"
        );

        tex.set_rgba(4, 2, vec![255u8; 4 * 2 * 4]);
        let out = r.frame().instances;
        assert_eq!(el.bounds().map(|b| (b.w, b.h)), Some((4.0, 2.0)));
        assert!(out.iter().any(|i| i.params[0] == crate::gpu::KIND_IMAGE));
        let slot = r.im.uploads.last().expect("copied").slot();

        // Straight alpha in, premultiplied out, into the same slot.
        tex.set_rgba(4, 2, [255u8, 255, 255, 128].repeat(8));
        flush();
        let root = r.ui.root;
        assert!(
            tree::with(|t| t.is_dirty(root) && !t.take_repaint(root)),
            "only painted again"
        );
        r.frame();
        let up = r.im.uploads.last().unwrap();
        assert_eq!(
            (up.slot(), &up.pixels()[..4]),
            (slot, &[128u8, 128, 128, 128][..])
        );
        assert_eq!(
            r.im.uploads.iter().filter(|u| u.slot() == slot).count(),
            1,
            "what was not yet copied is not"
        );

        tex.set_rgba(8, 8, vec![0u8; 8 * 8 * 4]);
        r.frame();
        assert_eq!(el.bounds().map(|b| (b.w, b.h)), Some((8.0, 8.0)));
    }

    #[test]
    fn an_image_scaled_or_turned_keeps_its_box_and_is_only_painted() {
        let svg = crate::image::Image::bytes(
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="10"><rect width="20" height="10"/></svg>"#.to_vec(),
        );
        let (scale, angle, clicks) = (signal(1.0), signal(crate::Angle::default()), signal(0));
        let (pic, next) = (NodeRef::new(), NodeRef::new());
        let view = row()
            .padding(20.0)
            .items_start()
            .child(
                crate::view::image(svg.clone())
                    .node_ref(pic)
                    .scale(scale)
                    .rotate(angle)
                    .on_click(move |_| clicks.update(|n| *n += 1)),
            )
            .child(row().size(10.0, 10.0).node_ref(next));
        let mut r = Rig::new(view, (100.0, 80.0));
        let img = |r: &mut Rig| {
            r.frame()
                .instances
                .into_iter()
                .find(|i| i.params[0] == crate::gpu::KIND_IMAGE)
        };
        let i = img(&mut r).unwrap();
        assert_eq!(i.rect, [20.0, 20.0, 20.0, 10.0]);
        assert_eq!(i.border, [30.0, 25.0, 10.0, 5.0]);
        assert_eq!(next.bounds().map(|b| b.x), Some(40.0));
        crate::counts::take();

        // Turned a quarter turn and doubled: its box and its neighbor stay put.
        scale.set(2.0);
        angle.set(crate::Angle::deg(90.0));
        let i = img(&mut r).unwrap();
        assert_eq!(crate::counts::take().layouts, 0, "only painted");
        assert_eq!(pic.bounds().map(|b| (b.w, b.h)), Some((20.0, 10.0)));
        assert_eq!(next.bounds().map(|b| b.x), Some(40.0));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(
            near(i.rect[0], 20.0)
                && near(i.rect[1], 5.0)
                && near(i.rect[2], 20.0)
                && near(i.rect[3], 40.0),
            "{:?}",
            i.rect
        );
        // Hit testing stays on the layout box, not the turned picture.
        r.click(30.0, 10.0);
        assert_eq!(clicks.get(), 0, "outside the box");
        r.click(30.0, 25.0);
        assert_eq!(clicks.get(), 1, "inside the box");

        // Scrolled just out of view, a scaled image still paints what reaches
        // into view, unless `clip` cuts it off at its own box.
        let zoom = signal(1.0);
        let view = scroll().size(60.0, 40.0).child(
            col()
                .child(crate::view::image(svg.clone()).size(20.0, 20.0).scale(zoom))
                .child(crate::view::image(svg).size(20.0, 20.0).clip().scale(zoom))
                .child(row().size(20.0, 200.0)),
        );
        let mut r = Rig::new(view, (60.0, 40.0));
        r.ui.pointer_move(30.0, 20.0, &mut r.ts);
        r.wheel(0.0, 500.0);
        let sc = tree::with(|t| t.get(r.ui.root).unwrap().placed.scroll);
        assert!(sc >= 40.0, "{sc}");
        let count = |r: &mut Rig| {
            r.frame()
                .instances
                .iter()
                .filter(|i| i.params[0] == crate::gpu::KIND_IMAGE)
                .count()
        };
        assert_eq!(count(&mut r), 0, "both scrolled away");
        zoom.set(1.0 + sc * 2.0 / 20.0);
        assert_eq!(count(&mut r), 1, "only the unclipped one reaches into view");
    }

    #[test]
    fn an_element_s_surface_is_its_root_s() {
        use protocols::wayland::client::wl_surface::WlSurface;
        use wire::ProxyType;
        let item = NodeRef::new();
        let r = Rig::new(col().child(row().node_ref(item)), (100.0, 100.0));
        let surface = item.surface();
        assert_eq!(surface.get(), None, "no compositor");
        let conn = wire::Connection::new();
        let made = WlSurface::from_proxy(conn.display().create(WlSurface::interface(), 6));
        crate::wayland::surface_made(r.ui.root, None, made.clone());
        assert_eq!(surface.get(), Some(made));
        crate::wayland::surface_gone(r.ui.root);
        assert_eq!(surface.get(), None);
    }
}
