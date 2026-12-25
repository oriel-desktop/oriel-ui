//! The retained tree: every node the views of all windows and popups made,
//! kept from frame to frame, with Taffy's tree beside it.
//!
//! A view runs once and makes nodes; what changes afterwards is changed in
//! place, by effects that follow signals (`view.rs`). A change marks the
//! root the node is under, so that only the windows that show it are drawn
//! again, and Taffy lays out again only what was touched. There are two
//! marks: one for what may have moved something, and one for a change of
//! look alone, after which the root is painted as it was placed. Text to
//! shape again is marked on the node itself and on those above it
//! (`Restyle`), so that the style pass finds it without walking the tree.
//!
//! A fragment is a node with no box of its own: its children are laid out
//! and drawn as its parent's. A span has none either, nor is it laid out or
//! drawn as a child: it is a part of its text's, which shapes it with its
//! own text and draws it with the rest. It is what a dynamic part of a view (`dynamic`,
//! `show`, `for_each`) puts its changing children in, so that siblings do not
//! move into a box of their own when a part becomes dynamic.
//!
//! The tree is one per thread, in a `RefCell`, and borrowed only by the
//! library's own code: no handler, effect or view runs while it is
//! borrowed. Disposing of scopes, which runs a program's cleanups, is
//! deferred to the next flush for the same reason, and so is letting go of
//! a removed node: what a program gave it (its handlers, and whatever
//! those hold) may do anything as it goes, the tree's own code included.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use rustc_hash::FxHashMap;
use slotmap::{SlotMap, new_key_type};
use taffy::prelude::{Position, Style, TaffyTree};

use crate::canvas::{CanvasNode, CanvasRecording};
use crate::edit::EditState;
use crate::focus::{Ask, Focus, Group};
use crate::image::Image;
use crate::input::TextClient;
use crate::reactive::{Scope, Signal, defer, defer_or_now};
use crate::shape::{Angle, Outline, Part};
use crate::style::{Caret, Color, Font, FontPatch, Look, Shadows, TextAlign, TextShadows};
use crate::text::Buffer;
use crate::text::{TextOptions, TextSystem};
use crate::ui::bar::Bar;
use crate::ui::list::{Anchor, Heights, RowId};
use crate::ui::scroll::Motion;
use crate::ui::{Click, Drag, Key, LongPress, Pinch, Pointer, PointerButton, Scrolled, Wheel};
use crate::view::{El, Placement};

new_key_type! {
    /// A node of the tree.
    pub struct NodeId;
}

pub use crate::geom::Rect;
use crate::geom::{Corners, Vec2};

/// How an image fills its node's content box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ImageFit {
    /// Stretched to it.
    #[default]
    Fill,
    /// All of it shown, as big as fits, centered.
    Contain,
    /// All of the box covered, centered, what is outside it cut off.
    Cover,
}

/// Text shaped in a font, kept until the text, its font or which fonts
/// there are change.
pub(crate) struct Shaped {
    pub buffer: Buffer,
    pub font: Font,
    /// A text's spans after its own, each in its font: runs 1 on of the buffer.
    pub spans: Vec<(String, Font)>,
    pub layout: TextOptions,
    /// The room an input takes after its last character, for the cursor
    /// there (its width); none for a text.
    pub caret: f32,
    /// The height of a line, which even empty text takes.
    pub line_height: f32,
    /// Which fonts there were (`text::fonts`).
    pub fonts: u64,
    /// The width the buffer was last laid out for, and how big it came out.
    pub laid: Option<(Option<f32>, (f32, f32))>,
}

impl Shaped {
    /// Lays the text out for `width` (None: as wide as its lines) and says how big it
    /// is. Every layout of the buffer goes through here, so that asking
    /// again for the same width costs nothing.
    pub fn lay(&mut self, ts: &mut TextSystem, width: Option<f32>) -> (f32, f32) {
        match self.laid {
            Some((w, size)) if w == width => size,
            _ => {
                let size = ts.layout(&mut self.buffer, width);
                self.laid = Some((width, size));
                size
            }
        }
    }
}

pub(crate) struct TextNode {
    pub text: String,
    pub layout: TextOptions,
    /// Made by the style pass once the font is known; `None` when the
    /// text or font changed since.
    pub shaped: Option<Shaped>,
    /// Where its selection is, if the user can select it.
    pub select: Option<Selected>,
    /// What its selection is painted with: the theme's, followed, until
    /// the program says (`told`).
    pub selection_color: Color,
    pub selection_told: bool,
    pub shadows: Option<TextShadows>,
}

/// Where a text's selection is, by byte offsets into its own text and its
/// spans' after it, as one string (`Tree::text_of`): from where it was
/// pressed (`anchor`) to where the pointer went (`cursor`). Nothing is
/// selected while they are the same.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Selected {
    pub anchor: usize,
    pub cursor: usize,
}

impl Selected {
    pub fn range(&self) -> std::ops::Range<usize> {
        self.anchor.min(self.cursor)..self.anchor.max(self.cursor)
    }
}

/// A run of a text's in a font or color of its own, after the text's own
/// and those of its spans before it. It is a child of the text, with no box.
pub(crate) struct SpanNode {
    pub text: String,
    /// Where its glyphs were placed in the window: a box for each stretch
    /// of a line it covers. Its `Placed::rect` is all of them.
    pub boxes: Vec<Rect>,
    /// Its own shadows; its text's when it has none of its own.
    pub shadows: Option<TextShadows>,
}

/// What an input shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Showing {
    Value,
    /// Its placeholder, as it is empty.
    Placeholder,
    /// Its value with what the input method composes put in at `at`; the
    /// input method's cursor is from and to `cursor` in it, if it shows one.
    Preedit {
        at: usize,
        len: usize,
        cursor: Option<(usize, usize)>,
    },
}

pub(crate) struct InputNode {
    pub value: String,
    pub multiline: bool,
    pub placeholder: String,
    /// Each character shown as a dot, and none of it copied or told to the
    /// input method.
    pub password: bool,
    /// Focused, selected and copied, but not edited.
    pub read_only: bool,
    /// At most this many characters (as a person counts them) go in.
    pub max_length: Option<usize>,
    pub align: TextAlign,
    /// What its selection is painted with: the theme's, followed, until
    /// the program says (`selection_told`).
    pub selection: Color,
    pub selection_told: bool,
    /// How its cursor looks: the theme's, followed, until the program
    /// says (`caret_told`).
    pub caret: Caret,
    pub caret_told: bool,
    /// How its cursor was last drawn, for blinking and gliding from there.
    pub drawn: crate::ui::caret::Drawn,
    pub edit: EditState,
    /// Its font, as the last style pass worked it out.
    pub font: Font,
    /// What it shows, shaped; made again by the style pass when it is `None`.
    pub shown: Option<Shaped>,
    /// The text of `shown`.
    pub shown_text: String,
    pub showing: Showing,
    /// Its value shaped as it is laid out, for finding where a click is;
    /// the same as `shown` while that shows the value.
    pub value_shaped: Option<Shaped>,
    /// What of `value` is being dragged out of it now, so that moving it
    /// takes it from where it was.
    pub dragged: Option<std::ops::Range<usize>>,
    /// The scope it was made in, for reading what is dropped on it.
    pub scope: Scope,
    /// Called with the text as edited.
    pub on_change: Vec<ChangeHandler>,
    /// Called when Enter (Ctrl+Enter in a multiline input) is pressed.
    pub on_submit: Vec<Handler>,
}

/// What a box whose children scroll keeps besides where layout put it: a
/// `scroll`'s, and a list's.
impl InputNode {
    /// How what it shows is broken into lines and set in its box.
    pub fn layout(&self) -> TextOptions {
        TextOptions {
            align: self.align,
            ..TextOptions::plain(self.multiline)
        }
    }

    /// Whether the user can change it: not read-only, and something hears
    /// of an edit.
    pub fn editable(&self) -> bool {
        !self.read_only && !self.on_change.is_empty()
    }
}

pub(crate) struct ScrollNode {
    pub axis: Axis,
    /// Called when how far its children are scrolled, or can be, changed.
    pub on_scroll: Vec<On<Scrolled>>,
    /// What `on_scroll` was last told.
    pub told: Option<Scrolled>,
    /// What it is doing, while it moves by itself or past an end.
    pub motion: Option<Motion>,
    /// How much further on it was asked to go on from (`request_shift`),
    /// when it is next placed.
    pub shift: f32,
    /// Its bar: when it shows, and how much of it does now.
    pub bar: Bar,
}

impl ScrollNode {
    pub fn new(axis: Axis) -> Self {
        Self {
            axis,
            on_scroll: Vec::new(),
            told: None,
            motion: None,
            shift: 0.0,
            bar: Bar::default(),
        }
    }
}

pub(crate) struct ImageNode {
    pub image: Image,
    pub fit: ImageFit,
    /// What it is painted in instead of its own colors, keeping only its
    /// alpha, when told (`El::tint`, `El::symbolic`).
    pub tint: Option<Tint>,
    /// Its size in pixels, once known.
    pub natural: Option<(f32, f32)>,
    pub scale: f32,
    pub angle: Angle,
}

impl ImageNode {
    /// Where the unscaled, unturned picture goes in `pl.content`, and which
    /// part of the texture shows there; `None` when nothing can show.
    pub fn place(&self, pl: &Placed, clips: bool) -> Option<(Rect, [f32; 4])> {
        let (iw, ih) = self.natural?;
        let b = pl.content;
        if iw <= 0.0
            || ih <= 0.0
            || b.w <= 0.0
            || b.h <= 0.0
            || !self.scale.is_finite()
            || self.scale <= 0.0
        {
            return None;
        }
        let fit_box = |k: f32| {
            let (w, h) = (iw * k, ih * k);
            Rect {
                x: b.x + (b.w - w) / 2.0,
                y: b.y + (b.h - h) / 2.0,
                w,
                h,
            }
        };
        Some(match self.fit {
            ImageFit::Fill => (b, [0.0, 0.0, 1.0, 1.0]),
            ImageFit::Contain => (fit_box((b.w / iw).min(b.h / ih)), [0.0, 0.0, 1.0, 1.0]),
            // Cut off at its own unpadded box, the whole picture is placed
            // behind the clip so turning or zooming shows what is past the
            // edges rather than empty corners.
            ImageFit::Cover if clips && b == pl.rect.inset(pl.border) => {
                (fit_box((b.w / iw).max(b.h / ih)), [0.0, 0.0, 1.0, 1.0])
            }
            ImageFit::Cover => {
                let k = (b.w / iw).max(b.h / ih);
                let (u, v) = (b.w / (iw * k), b.h / (ih * k));
                (
                    b,
                    [
                        (1.0 - u) / 2.0,
                        (1.0 - v) / 2.0,
                        (1.0 + u) / 2.0,
                        (1.0 + v) / 2.0,
                    ],
                )
            }
        })
    }
}

/// The one color an image is painted in.
#[derive(Clone, Copy)]
pub(crate) enum Tint {
    /// The color text is painted in where it is.
    Ink,
    Color(Color),
}

/// What builds the row of a list's item, given where the item is in the
/// items.
pub(crate) type RowBuilder = Rc<dyn Fn(usize) -> El>;

/// What names the row of a list's item, given where the item is in the
/// items: the name its key has, or a new one.
pub(crate) type RowNamer = Rc<dyn Fn(usize) -> RowId>;

/// A list (`ui/list.rs` says how it is made).
pub(crate) struct ListNode {
    /// The name of the row of each item, in order, or `UNNAMED` for one
    /// that needs none: only rows made, measured or focused since the
    /// items last changed are known by their key.
    pub ids: Vec<RowId>,
    /// Where each named row is in `ids`.
    pub index: FxHashMap<RowId, usize>,
    pub build: RowBuilder,
    pub name: RowNamer,
    /// The scope its rows are made in, inside the one it was made in, which
    /// the effect following its items decides on.
    pub scope: Scope,
    pub heights: Heights,
    /// The rows made: each a scope and the box the row is in.
    pub rows: FxHashMap<RowId, (Scope, NodeId)>,
    /// Children as high as the rows above and below those made, which
    /// make the list as high as all its rows.
    pub above: NodeId,
    pub below: NodeId,
    /// How high they were last made.
    pub spaced: (f32, f32),
    /// Where it was at the last placing that knew where its rows were.
    pub anchor: Option<Anchor>,
    /// Its rows are where the last placing found them: none changed height
    /// or came or went since.
    pub settled: bool,
    /// Scrolled to within this far of its end, it goes to its end, and
    /// stays there, as rows come or grow; 0 when it does not.
    pub stick_to_end: f32,
    /// How high it shows its rows, at the last placing.
    pub viewport: f32,
    /// The row the focus was last in, which a list that is a `focus_group`
    /// goes on from though the row is scrolled away and no longer made.
    pub focus_row: Option<RowId>,
    /// The row the focus was sent into and goes into once it is made.
    pub focus_to: Option<RowId>,
    /// It scrolls, up and down.
    pub scroll: ScrollNode,
}

pub(crate) enum Kind {
    /// A box of children.
    Div,
    /// Children with no box of their own.
    Fragment,
    Text(Box<TextNode>),
    /// A part of its parent text's.
    Span(Box<SpanNode>),
    /// A box whose children scroll inside it, up and down or sideways.
    Scroll(Box<ScrollNode>),
    Input(Box<InputNode>),
    Image(Box<ImageNode>),
    List(Box<ListNode>),
    Canvas(Box<CanvasNode>),
}

pub(crate) type Handler = Rc<dyn Fn()>;
pub(crate) type ChangeHandler = Rc<dyn Fn(String)>;
pub(crate) type ClickHandler = Rc<dyn Fn(&Click)>;
/// Says whether it took the key.
pub(crate) type KeyHandler = Rc<dyn Fn(&Key) -> bool>;

/// Which way a drag may go, or a box scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Axis {
    X,
    Y,
}

impl Axis {
    /// The part of a move that goes this way.
    pub fn of(self, v: crate::geom::Vec2) -> f32 {
        match self {
            Axis::X => v.x,
            Axis::Y => v.y,
        }
    }
}

/// Says whether it took the wheel.
pub(crate) type WheelHandler = Rc<dyn Fn(&Wheel) -> bool>;
/// Says whether it captured the pointer on press.
pub(crate) type PointerDownHandler = Rc<dyn Fn(&PointerButton) -> bool>;

/// What a gesture's handler is given its event by.
pub(crate) type On<E> = Rc<dyn Fn(&E)>;

/// What a node's handlers are, besides those for clicks and keys pressed
/// (which most nodes that have any have): kept apart, as most nodes have
/// none. They are the handlers any element may have; those only an input
/// or a scrolled box has are kept with it (`InputNode`, `ScrollNode`), and
/// those of a popup with the popup. Each `on_…` adds a handler, and all of
/// an event's are called, in the order they were added; only a drag and a
/// pinch, which are recognized rather than told, are one each.
#[derive(Default)]
pub(crate) struct Handlers {
    pub long_press: Vec<On<LongPress>>,
    /// A drag, and the one way it may go, if only one.
    pub drag: Option<(Option<Axis>, On<Drag>)>,
    pub pinch: Option<On<Pinch>>,
    /// Asked what it gives when it is dragged out of the app (`on_drag_out`).
    pub drag_out: Option<crate::ui::gesture::OutHandler>,
    /// Called when the mouse pointer comes over the node and leaves it
    /// (the program's `on_hover`, and a tooltip's).
    pub hover: Vec<On<bool>>,
    /// Called as the mouse pointer moves over the node (or anywhere while captured).
    pub pointer_move: Vec<On<Pointer>>,
    /// Asked whether it takes the mouse, when a button goes down (`ui/capture.rs`).
    pub pointer_down: Vec<PointerDownHandler>,
    /// Called when the button it took the mouse with comes up.
    pub pointer_up: Vec<On<PointerButton>>,
    /// Called when the mouse it took is taken away.
    pub pointer_cancel: Vec<Handler>,
    /// Called when the keyboard focus comes to the node or what is under
    /// it, and when it leaves.
    pub focus: Vec<On<bool>>,
    pub wheel: Vec<WheelHandler>,
    pub right_click: Vec<ClickHandler>,
    pub middle_click: Vec<ClickHandler>,
    pub key_up: Vec<KeyHandler>,
    /// Told that a drag came to it (`on_drag_enter`).
    pub drag_enter: Vec<On<crate::dnd::DragOver>>,
    /// Asked what it would take of what another program drags over it, in
    /// order until one says (`on_drag_over`).
    pub drag_over: Vec<crate::ui::drop::OverHandler>,
    /// Called with what was dropped on it (`on_drop`).
    pub drop: Vec<On<crate::dnd::DropOffer>>,
    /// Told that a drag it was asked about went (`on_drag_leave`).
    pub drag_leave: Vec<On<()>>,
    /// The signals a program follows its states by (`El::interaction`).
    pub watch: Option<crate::ui::Interaction>,
    /// The arrows go through what is in it, one stop for Tab (`focus_group`).
    pub group: Option<Group>,
    /// Tab stays in it while it is there (`focus_trap`).
    pub trap: bool,
    /// The one of its group Tab comes to (`focus_default`).
    pub focus_default: bool,
    /// What input methods write into it by, if it was given one.
    pub text_client: Option<Rc<dyn TextClient>>,
}

/// How a node looks while hovered, pressed or focused, where that is other
/// than how it looks: kept apart, as few nodes say.
#[derive(Default)]
pub(crate) struct StateLooks {
    pub hover: Option<Look>,
    pub active: Option<Look>,
    pub focused: Option<Look>,
}

/// What of a node the style pass has to look at again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Restyle {
    Clean,
    /// Something under it.
    Below,
    /// Itself: its text, or an image's size.
    Own,
    /// Itself and everything under it: its font changed, or it is new here.
    Subtree,
}

/// Where layout put a node, with what cuts it off, in the window.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Placed {
    /// Its border box.
    pub rect: Rect,
    /// Its border widths: top, right, bottom, left.
    pub border: [f32; 4],
    /// Its content box, where text goes.
    pub content: Rect,
    /// What cuts it off: a plain rect, and the nearest rounded one.
    pub clip: Rect,
    pub round_clip: Option<(Rect, Corners)>,
    /// What cuts its children off.
    pub child_clip: Rect,
    pub child_round: Option<(Rect, Corners)>,
    /// How far its children are scrolled (up, or to the left), and how far
    /// they can be.
    pub scroll: f32,
    pub max_scroll: f32,
    /// What it and everything under it may draw in: nothing of them is
    /// drawn when this is out of `clip`.
    pub extent: Rect,
}

impl Placed {
    /// Whether any of what it and all under it draw shows.
    pub fn in_view(&self) -> bool {
        self.extent.intersects(&self.clip)
    }
}

/// Where a node is in the tree: only `Tree`'s own methods change it.
pub(crate) struct Link {
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    /// Its node in Taffy's tree; a fragment has none.
    pub taffy: Option<taffy::NodeId>,
    /// A window's or popup's root.
    pub root: bool,
}

/// How a node is drawn, which the style pass and painting read.
#[derive(Default)]
pub(crate) struct Paint {
    pub look: Look,
    pub states: Option<Box<StateLooks>>,
    pub radius: Corners,
    /// What is added to its rounded box or cut out of it (`shape`), if anything.
    pub shape: Option<Box<Outline>>,
    pub clips: bool,
    /// What it changes of the font it inherits, if anything.
    pub font: Option<Box<FontPatch>>,
    /// Taken out of the flow (`absolute`): drawn over its siblings that are
    /// not, and taking the pointer before them.
    pub absolute: bool,
    /// How far from where it was laid out it and all under it are put
    /// (`offset`): nothing else is anywhere else for it.
    pub offset: (f32, f32),
    /// Where it is among its parent's children, back to front (`z`): those
    /// with more are drawn over those with less.
    pub z: i32,
}

/// What a node does with the pointer and keys, which only dispatching
/// input reads.
#[derive(Default)]
pub(crate) struct Interact {
    pub on_click: Vec<ClickHandler>,
    pub on_key: Vec<KeyHandler>,
    /// How it takes the focus, if it was told (`Node::focus` otherwise).
    pub focus: Option<Focus>,
    /// The pointer's look over it (and what is under it that says none).
    pub cursor: Option<crate::input::Cursor>,
    /// The pointer goes through it to what is behind (its children still take it).
    pub through: bool,
    /// It and all under it take neither the pointer nor keys (`disabled`).
    pub disabled: bool,
    /// Its other handlers, which most nodes have none of.
    pub more: Option<Box<Handlers>>,
}

/// A node: where it is, what it is (`kind`, with what only that kind
/// has), how it is drawn and what it does with input, each a part of its
/// own as each is read by different passes; and what the frame made of it.
pub(crate) struct Node {
    pub link: Link,
    pub kind: Kind,
    pub paint: Paint,
    pub interact: Interact,
    pub restyle: Restyle,
    pub placed: Placed,
}

impl Node {
    pub fn input(&self) -> Option<&InputNode> {
        match &self.kind {
            Kind::Input(i) => Some(i),
            _ => None,
        }
    }

    pub fn input_mut(&mut self) -> Option<&mut InputNode> {
        match &mut self.kind {
            Kind::Input(i) => Some(i),
            _ => None,
        }
    }

    /// How it takes the focus: as it was told, or else by what it is.
    pub fn focus(&self) -> Focus {
        self.interact.focus.unwrap_or_else(|| {
            if self.clickable() || self.written_into() {
                Focus::Tab
            } else if self.selectable() {
                Focus::Press
            } else {
                Focus::Never
            }
        })
    }

    /// A press is for it, and the pointer over it is a hand: clickable, an
    /// input, or asked to be a stop for Tab.
    pub fn pressable(&self) -> bool {
        self.clickable() || self.input().is_some() || self.interact.focus == Some(Focus::Tab)
    }

    pub fn list(&self) -> Option<&ListNode> {
        match &self.kind {
            Kind::List(l) => Some(l),
            _ => None,
        }
    }

    /// What input methods write into it by, if it was given one.
    pub fn text_client(&self) -> Option<&Rc<dyn TextClient>> {
        self.handlers().and_then(|h| h.text_client.as_ref())
    }

    /// Input methods write into it: an input, or what was given a client.
    pub fn written_into(&self) -> bool {
        self.input().is_some() || self.text_client().is_some()
    }

    /// What it keeps as a group the arrows go through, if it is one.
    pub fn group(&self) -> Option<&Group> {
        self.handlers().and_then(|h| h.group.as_ref())
    }

    /// Tab stays in it (`focus_trap`).
    pub fn traps(&self) -> bool {
        self.handlers().is_some_and(|h| h.trap)
    }

    pub fn clickable(&self) -> bool {
        !self.interact.on_click.is_empty()
    }

    /// Asks anything of the pointer: a handler, a look while hovered or
    /// pressed, or the pointer's own look.
    pub fn takes_pointer(&self) -> bool {
        self.clickable()
            || self.interact.more.is_some()
            || self.paint.states.is_some()
            || self.interact.cursor.is_some()
            || self.selectable()
    }

    /// A text the user can select.
    pub fn selectable(&self) -> bool {
        matches!(&self.kind, Kind::Text(tn) if tn.select.is_some())
    }

    pub fn handlers(&self) -> Option<&Handlers> {
        self.interact.more.as_deref()
    }

    /// The font it has, given the one it inherits.
    pub fn font(&self, inherited: &Font) -> Font {
        match &self.paint.font {
            Some(patch) => inherited.patched(patch),
            None => inherited.clone(),
        }
    }

    pub fn handlers_mut(&mut self) -> &mut Handlers {
        self.interact.more.get_or_insert_default()
    }

    /// Some of its handlers, picked by `f`: copies, to call with the tree let go of.
    pub fn handlers_of<H: Clone>(&self, f: impl FnOnce(&Handlers) -> &Vec<H>) -> Vec<H> {
        self.handlers().map(|h| f(h).clone()).unwrap_or_default()
    }

    /// Whether it has any of the handlers `f` picks.
    pub fn handles<H>(&self, f: impl FnOnce(&Handlers) -> &Vec<H>) -> bool {
        self.handlers().is_some_and(|h| !f(h).is_empty())
    }

    /// What it keeps as a box whose children scroll, if it is one.
    pub fn scroller(&self) -> Option<&ScrollNode> {
        match &self.kind {
            Kind::Scroll(s) => Some(s),
            Kind::List(l) => Some(&l.scroll),
            _ => None,
        }
    }

    pub fn scroller_mut(&mut self) -> Option<&mut ScrollNode> {
        match &mut self.kind {
            Kind::Scroll(s) => Some(s),
            Kind::List(l) => Some(&mut l.scroll),
            _ => None,
        }
    }

    /// Which way its children scroll, if they do.
    pub fn scroll_axis(&self) -> Option<Axis> {
        self.scroller().map(|s| s.axis)
    }

    pub fn scrolls(&self) -> bool {
        self.scroll_axis().is_some()
    }

    /// What its background and border may draw in: its box, and what its
    /// shape adds to it.
    pub fn outline(&self) -> Rect {
        let rect = self.placed.rect;
        match &self.paint.shape {
            Some(s) => rect.union(&s.bounds.moved(rect.origin())),
            None => rect,
        }
    }

    /// Whether a point of the window is in its box, or in its outline if
    /// it has a shape.
    pub fn holds(&self, x: f32, y: f32) -> bool {
        let rect = self.placed.rect;
        match &self.paint.shape {
            Some(s) if !s.parts.is_empty() => {
                let (p, size) = (Vec2::new(x, y) - rect.origin(), Vec2::new(rect.w, rect.h));
                self.outline().contains(x, y) && s.contains(p, size, self.paint.radius)
            }
            _ => rect.contains(x, y),
        }
    }

    /// How far out of its box its shadow may reach, whichever look it has.
    pub fn shadow_reach(&self) -> f32 {
        let states = self.paint.states.as_deref();
        let state = |f: fn(&StateLooks) -> &Option<Look>| states.and_then(|s| f(s).as_ref());
        [
            Some(&self.paint.look),
            state(|s| &s.hover),
            state(|s| &s.active),
            state(|s| &s.focused),
        ]
        .into_iter()
        .flatten()
        .filter_map(|l| l.shadows.as_ref())
        .map(Shadows::reach)
        .fold(0.0, f32::max)
    }

    /// What its own box, its shadow and, for an image not cut off at its
    /// own edge, its scaled or turned picture may draw in.
    pub fn drawn(&self) -> Rect {
        let own = self.outline().grown(self.shadow_reach());
        let Kind::Image(img) = &self.kind else {
            return own;
        };
        if self.paint.clips {
            return own;
        }
        let angle = if img.angle.radians().is_finite() {
            img.angle.radians()
        } else {
            0.0
        };
        if img.scale == 1.0 && angle == 0.0 {
            return own;
        }
        let Some((dest, _)) = img.place(&self.placed, false) else {
            return own;
        };
        let (sin, cos) = angle.sin_cos();
        let (hx, hy) = (dest.w * 0.5 * img.scale, dest.h * 0.5 * img.scale);
        let (ax, ay) = (
            cos.abs() * hx + sin.abs() * hy,
            sin.abs() * hx + cos.abs() * hy,
        );
        let c = dest.center();
        own.union(&Rect {
            x: c.x - ax,
            y: c.y - ay,
            w: 2.0 * ax,
            h: 2.0 * ay,
        })
    }
}

/// What a popup does with the keyboard and pointer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PopupKind {
    /// It takes them while open (a menu): a press anywhere else closes it,
    /// and is for nothing else.
    Menu,
    /// The keyboard stays where it was (a list of completions under an
    /// input); a press outside it and what it is beside closes it and goes
    /// on to where it was.
    Dropdown,
    /// It takes nothing, not even the pointer, which goes through it.
    Tooltip,
}

/// A popup some node shows while its signal says so, as it is open.
pub(crate) struct OpenPopup {
    /// The popup's own root.
    pub root: NodeId,
    /// The node it is shown beside.
    pub owner: NodeId,
    /// Set to false when the user closes it.
    pub open: Signal<bool>,
    pub kind: PopupKind,
    /// Where it goes against its owner.
    pub placement: Placement,
    /// Called when the user closes it.
    pub on_dismiss: Rc<[Handler]>,
    /// Where the compositor put it, which its content follows.
    pub placed: Signal<crate::view::Placed>,
}

/// Where a program asked a scrolled box to be scrolled.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ScrollTo {
    /// The box itself, this far down.
    Offset(f32),
    /// The boxes the node is in, as little as shows all of it.
    IntoView,
    /// The box itself, as far as it goes: a list to its end even as the
    /// rows there are measured.
    End,
}

pub(crate) struct Tree {
    pub nodes: SlotMap<NodeId, Node>,
    pub taffy: TaffyTree<NodeId>,
    /// Roots something under which changed since they were last laid out:
    /// they are laid out, placed and drawn again.
    dirty: HashSet<NodeId>,
    /// Roots under which only how something looks changed: they are drawn
    /// again as they were placed.
    repaint: HashSet<NodeId>,
    pub popups: Vec<OpenPopup>,
    /// What a program asks of the focus, each of a node, for the surface it
    /// shows in to do at its next frame (the last asked, of those in one
    /// surface).
    pub focus_requests: Vec<(NodeId, Ask)>,
    pub ime_resets: Vec<NodeId>,
    /// Scrolling a program asked for, done at the next frame of the
    /// surface the node shows in (once it is laid out).
    pub scroll_requests: Vec<(NodeId, ScrollTo)>,
    /// The color of text under a root that nothing above it sets: the
    /// theme's, followed (`theme::follow_ink`). Black for a root not told.
    pub ink: HashMap<NodeId, Color>,
    /// The color of the ring under a root round what has the focus and
    /// shows it in no way of its own, followed as `ink` is.
    pub ring: HashMap<NodeId, Color>,
    /// The nodes removed while it was lent, let go of once it is given
    /// back (`with`).
    dead: Vec<Node>,
}

thread_local! {
    static TREE: RefCell<Tree> = RefCell::new(Tree::new());
}

/// Lends the thread's tree to `f`. Never call a program's code from `f`.
pub(crate) fn with<R>(f: impl FnOnce(&mut Tree) -> R) -> R {
    let (r, dead) = TREE.with(|t| {
        let mut t = t
            .try_borrow_mut()
            .expect("the tree is not borrowed while a program's code runs");
        let r = f(&mut t);
        (r, std::mem::take(&mut t.dead))
    });
    bury(dead);
    r
}

/// As `with`, but nothing happens if the tree is borrowed or, as the
/// thread ends, gone: for dropping an `El`, which may happen anywhere.
pub(crate) fn try_with(f: impl FnOnce(&mut Tree)) {
    let dead = TREE.try_with(|t| {
        let Ok(mut t) = t.try_borrow_mut() else {
            return Vec::new();
        };
        f(&mut t);
        std::mem::take(&mut t.dead)
    });
    bury(dead.unwrap_or_default());
}

/// Lets go of removed nodes at the next flush, where a program's code may
/// run, rather than while the tree is lent: dropping what their handlers
/// held may drop an `El` (which removes its node) or dispose of a scope
/// (whose cleanups may change the tree).
fn bury(dead: Vec<Node>) {
    if !dead.is_empty() {
        defer_or_now(move || drop(dead));
    }
}

impl Tree {
    fn new() -> Self {
        let mut taffy = TaffyTree::new();
        // Edges are put on physical pixels when painting instead, which
        // logical pixels rounded would not do at fractional scales.
        taffy.disable_rounding();
        Self {
            nodes: SlotMap::with_key(),
            taffy,
            dirty: HashSet::new(),
            repaint: HashSet::new(),
            popups: Vec::new(),
            focus_requests: Vec::new(),
            ime_resets: Vec::new(),
            scroll_requests: Vec::new(),
            ink: HashMap::new(),
            ring: HashMap::new(),
            dead: Vec::new(),
        }
    }

    /// The images some element shows (their keys), whose textures are kept
    /// however long since they were drawn (`Images::collect`).
    pub fn shown_images(&self) -> HashSet<u64> {
        let mut out = HashSet::new();
        for n in self.nodes.values() {
            match &n.kind {
                Kind::Image(img) => {
                    out.insert(img.image.key());
                }
                Kind::Canvas(cn) => {
                    out.extend(cn.images.iter().copied());
                }
                _ => {}
            }
        }
        out
    }

    pub fn create(&mut self, kind: Kind, style: Style) -> NodeId {
        crate::counts::add(|c| c.nodes += 1);
        let boxless = matches!(kind, Kind::Fragment | Kind::Span(_));
        let id = self.nodes.insert(Node {
            link: Link {
                parent: None,
                children: Vec::new(),
                taffy: None,
                root: false,
            },
            kind,
            paint: Paint::default(),
            interact: Interact::default(),
            restyle: Restyle::Subtree,
            placed: Placed::default(),
        });
        if !boxless {
            // Every box is what those taken out of the flow under it are
            // placed in and measured against (Taffy, as CSS, would have
            // the nearest positioned one), which with no offsets of its
            // own changes nothing of where it is.
            let mut style = style;
            if style.position == Position::Static {
                style.position = Position::Relative;
            }
            let t = self
                .taffy
                .new_leaf_with_context(style, id)
                .expect("taffy node");
            self.nodes[id].link.taffy = Some(t);
        }
        id
    }

    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id)
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id)
    }

    /// The root a node is under, if it is under one.
    pub fn root_of(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let n = self.nodes.get(id)?;
            if n.link.root {
                return Some(id);
            }
            id = n.link.parent?;
        }
    }

    /// Something under `id` changed: its root is to be laid out and drawn again.
    pub fn mark(&mut self, id: NodeId) {
        if let Some(root) = self.root_of(id) {
            self.dirty.insert(root);
        }
    }

    /// How something under `id` looks changed, and nothing of where
    /// anything is: its root is to be drawn again as it was placed.
    pub fn mark_paint(&mut self, id: NodeId) {
        if let Some(root) = self.root_of(id) {
            self.repaint.insert(root);
        }
    }

    /// Whether the root is to be laid out again; asking forgets it.
    pub fn take_dirty(&mut self, root: NodeId) -> bool {
        self.repaint.remove(&root);
        self.dirty.remove(&root)
    }

    /// Whether the root is to be drawn again.
    pub fn is_dirty(&self, root: NodeId) -> bool {
        self.dirty.contains(&root) || self.repaint.contains(&root)
    }

    /// Whether the root is to be laid out again, not only drawn; what was
    /// only to be drawn again is forgotten.
    pub fn take_repaint(&mut self, root: NodeId) -> bool {
        self.repaint.remove(&root);
        self.dirty.contains(&root)
            || self
                .nodes
                .get(root)
                .is_some_and(|n| n.restyle != Restyle::Clean)
    }

    /// Has the style pass look at `id` again (`how` much of it). The nodes
    /// above it are told there is something under them, which is how the
    /// pass finds it without going through the rest of the tree: whenever
    /// a node is to be looked at, so are all those above it.
    pub fn restyle(&mut self, id: NodeId, how: Restyle) {
        let Some(n) = self.nodes.get_mut(id) else {
            return;
        };
        n.restyle = n.restyle.max(how);
        let mut above = n.link.parent;
        while let Some(n) = above.and_then(|p| self.nodes.get_mut(p)) {
            if n.restyle != Restyle::Clean {
                break;
            }
            n.restyle = Restyle::Below;
            above = n.link.parent;
        }
    }

    /// Changes how a node looks, which moves nothing.
    pub fn repaint(&mut self, id: NodeId, f: impl FnOnce(&mut Node)) {
        if let Some(n) = self.nodes.get_mut(id) {
            f(n);
            self.mark_paint(id);
        }
    }

    /// Gives a node the parts its shape closure said. Nothing is laid out
    /// for them, but what they add may draw where nothing of the node did
    /// when it was placed, so what it and those above it may draw in grows
    /// to hold it (up to one that cuts its children off).
    pub fn set_shape(&mut self, id: NodeId, parts: Vec<Part>) {
        let Some(n) = self.nodes.get_mut(id) else {
            return;
        };
        match n.paint.shape.as_deref_mut() {
            Some(s) if s.parts != parts => s.set(parts),
            _ => return,
        }
        let own = n.drawn();
        self.grow_extent(id, own);
        self.mark_paint(id);
    }

    /// Scales or turns an image without laying anything out again; grows
    /// what it and those above it may draw in when it goes past its box.
    pub fn set_image_scale(&mut self, id: NodeId, scale: f32) {
        let Some(n) = self.nodes.get_mut(id) else {
            return;
        };
        match &mut n.kind {
            Kind::Image(img) if img.scale.to_bits() != scale.to_bits() => img.scale = scale,
            _ => return,
        }
        let own = n.drawn();
        self.grow_extent(id, own);
        self.mark_paint(id);
    }

    pub fn set_image_angle(&mut self, id: NodeId, angle: Angle) {
        let Some(n) = self.nodes.get_mut(id) else {
            return;
        };
        match &mut n.kind {
            Kind::Image(img) if img.angle.radians().to_bits() != angle.radians().to_bits() => {
                img.angle = angle;
            }
            _ => return,
        }
        let own = n.drawn();
        self.grow_extent(id, own);
        self.mark_paint(id);
    }

    pub fn set_canvas(&mut self, id: NodeId, recorded: CanvasRecording) {
        let Some(n) = self.nodes.get_mut(id) else {
            return;
        };
        let clips = n.paint.clips;
        let content_origin = n.placed.content.origin();
        let Kind::Canvas(cn) = &mut n.kind else {
            return;
        };
        cn.ops = recorded.ops;
        cn.images = recorded.images;
        cn.bounds = recorded.bounds;
        cn.animating = recorded.animating;
        if !clips && !recorded.bounds.is_empty() {
            self.grow_extent(id, recorded.bounds.moved(content_origin));
        }
        self.mark_paint(id);
    }

    /// Has what `id` and those above it may draw in hold `r` (up to one
    /// that cuts its children off), for what now draws where nothing of
    /// it did when it was placed, without placing anything again.
    fn grow_extent(&mut self, id: NodeId, r: Rect) {
        let mut at = Some(id);
        while let Some(i) = at {
            let n = &mut self.nodes[i];
            if i != id && (n.paint.clips || n.scroll_axis().is_some()) {
                break;
            }
            n.placed.extent = n.placed.extent.union(&r);
            at = self.box_parent(i);
        }
    }

    /// How far the shadows of a text and its spans go out of their glyphs
    /// (0 for anything else).
    pub fn text_shadow_reach(&self, id: NodeId) -> f32 {
        let Some(Kind::Text(tn)) = self.nodes.get(id).map(|n| &n.kind) else {
            return 0.0;
        };
        let spans =
            self.nodes[id]
                .link
                .children
                .iter()
                .filter_map(|&c| match &self.nodes[c].kind {
                    Kind::Span(sp) => sp.shadows.as_ref(),
                    _ => None,
                });
        tn.shadows
            .iter()
            .chain(spans)
            .fold(0.0, |m, s| m.max(s.reach()))
    }

    /// Gives a text (or a span, the text it is in) shadows, or takes them
    /// away. Only painted: what the text may draw in grows by how far the
    /// shadows reach, as placing would have it.
    pub fn set_text_shadows(&mut self, id: NodeId, shadows: Option<TextShadows>) {
        let Some(n) = self.nodes.get_mut(id) else {
            return;
        };
        let parent = n.link.parent;
        let (own, text) = match &mut n.kind {
            Kind::Text(tn) => (&mut tn.shadows, Some(id)),
            Kind::Span(sp) => (&mut sp.shadows, parent),
            _ => return,
        };
        if *own == shadows {
            return;
        }
        let reach = shadows.as_ref().map_or(0.0, TextShadows::reach);
        *own = shadows;
        if let Some(text) = text
            && let Some(n) = self.nodes.get(text)
        {
            let r = n.placed.extent.grown(reach);
            self.grow_extent(text, r);
        }
        self.mark_paint(id);
    }

    pub fn set_root(&mut self, id: NodeId) {
        if let Some(n) = self.nodes.get_mut(id) {
            n.link.root = true;
            self.dirty.insert(id);
        }
    }

    /// Asks `ask` of the focus at `id` (to be focused, and scrolled into
    /// view, or another) at its surface's next frame.
    pub fn request_focus(&mut self, id: NodeId, ask: Ask) {
        self.focus_requests.retain(|r| r.0 != id);
        self.focus_requests.push((id, ask));
        self.mark(id);
    }

    pub fn reset_ime(&mut self, id: NodeId) {
        if !self.ime_resets.contains(&id) {
            self.ime_resets.push(id);
        }
        self.mark_paint(id);
    }

    /// Asks for a node to be scrolled. A node's last request replaces
    /// those before it, and the last `IntoView` every one before it (the
    /// boxes can show one thing in full, and it is laid out where it was
    /// before any of them scrolled).
    pub fn request_scroll(&mut self, id: NodeId, to: ScrollTo) {
        self.scroll_requests
            .retain(|r| r.0 != id && !(to == ScrollTo::IntoView && r.1 == ScrollTo::IntoView));
        self.scroll_requests.push((id, to));
        self.mark(id);
    }

    /// Asks for a box to go on from `by` further on, with what it is doing.
    /// Asked several times it is by all of them, and of a box that was asked
    /// to be somewhere and is not there yet, that is moved.
    pub fn request_shift(&mut self, id: NodeId, by: f32) {
        if by == 0.0 || !by.is_finite() {
            return;
        }
        let to = self.scroll_requests.iter_mut();
        let to = to.filter(|r| r.0 == id).map(|r| &mut r.1);
        match to.last() {
            Some(ScrollTo::Offset(y)) => *y += by,
            Some(ScrollTo::End) => {}
            Some(ScrollTo::IntoView) | None => {
                if let Some(s) = self.get_mut(id).and_then(|n| n.scroller_mut()) {
                    s.shift += by;
                }
            }
        }
        self.mark(id);
    }

    /// Changes a node, and marks it.
    pub fn update(&mut self, id: NodeId, f: impl FnOnce(&mut Node)) {
        if let Some(n) = self.nodes.get_mut(id) {
            f(n);
            self.mark(id);
        }
    }

    /// Changes a node's layout. A fragment has none: it is left alone.
    pub fn set_style(&mut self, id: NodeId, f: impl FnOnce(&mut Style)) {
        let Some(t) = self.nodes.get(id).and_then(|n| n.link.taffy) else {
            return;
        };
        let mut style = self.taffy.style(t).expect("taffy node").clone();
        f(&mut style);
        self.taffy.set_style(t, style).expect("taffy node");
        self.mark(id);
    }

    /// Its size or what it measures changed: the style pass looks at it
    /// again and Taffy lays it out again.
    pub fn relayout(&mut self, id: NodeId) {
        if let Some(t) = self.nodes.get(id).and_then(|n| n.link.taffy) {
            self.taffy.mark_dirty(t).expect("taffy node");
        }
        self.restyle(id, Restyle::Own);
        self.mark(id);
    }

    /// The node itself, or the nearest one above it that has a box: whose
    /// Taffy children change when its children do.
    fn boxed(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            let n = self.nodes.get(id)?;
            if n.link.taffy.is_some() {
                return Some(id);
            }
            id = n.link.parent?;
        }
    }

    /// The Taffy nodes of a node's children, those of fragments in their place.
    fn flat_children(&self, id: NodeId, out: &mut Vec<taffy::NodeId>) {
        for &c in &self.nodes[id].link.children {
            match self.nodes[c].link.taffy {
                Some(t) => out.push(t),
                None => self.flat_children(c, out),
            }
        }
    }

    /// Gives Taffy the children of the box `id`'s children are laid out in.
    fn sync(&mut self, id: NodeId) {
        let Some(b) = self.boxed(id) else { return };
        let mut children = Vec::new();
        self.flat_children(b, &mut children);
        if self.nodes[b].scrolls() {
            // Children of a scrolled box keep their size: the box scrolls instead.
            for &c in &children {
                if self.taffy.style(c).expect("taffy node").flex_shrink != 0.0 {
                    let mut style = self.taffy.style(c).expect("taffy node").clone();
                    style.flex_shrink = 0.0;
                    self.taffy.set_style(c, style).expect("taffy node");
                }
            }
        }
        let t = self.nodes[b].link.taffy.expect("boxed");
        self.taffy.set_children(t, &children).expect("taffy node");
        self.mark(b);
    }

    /// Takes a node out of its parent (it is kept, to be put elsewhere or removed).
    pub fn detach(&mut self, id: NodeId) {
        let Some(parent) = self.nodes.get(id).and_then(|n| n.link.parent) else {
            return;
        };
        self.nodes[id].link.parent = None;
        if let Some(p) = self.nodes.get_mut(parent) {
            p.link.children.retain(|&c| c != id);
            self.sync(parent);
        }
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        self.detach(child);
        self.nodes[child].link.parent = Some(parent);
        self.nodes[parent].link.children.push(child);
        // What it inherits may be other than where it was.
        self.restyle(child, Restyle::Subtree);
        self.sync(parent);
    }

    /// Makes `children` the node's children, in that order. Those it had
    /// that are not among them are left without a parent.
    pub fn set_children(&mut self, parent: NodeId, children: Vec<NodeId>) {
        let new: Vec<NodeId> = children
            .iter()
            .copied()
            .filter(|&c| self.nodes[c].link.parent != Some(parent))
            .collect();
        let old = std::mem::take(&mut self.nodes[parent].link.children);
        for c in old {
            if let Some(n) = self.nodes.get_mut(c) {
                n.link.parent = None;
            }
        }
        for &c in &children {
            if let Some(p) = self.nodes[c].link.parent.filter(|&p| p != parent) {
                if let Some(pn) = self.nodes.get_mut(p) {
                    pn.link.children.retain(|&x| x != c);
                }
                self.sync(p);
            }
            self.nodes[c].link.parent = Some(parent);
        }
        self.nodes[parent].link.children = children;
        for c in new {
            self.restyle(c, Restyle::Subtree);
        }
        self.sync(parent);
    }

    /// Removes a node and everything under it.
    pub fn remove(&mut self, id: NodeId) {
        if !self.nodes.contains_key(id) {
            return;
        }
        if let Some(root) = self.root_of(id) {
            self.dirty.insert(root);
        }
        self.detach(id);
        self.delete(id);
    }

    fn delete(&mut self, id: NodeId) {
        let Some(mut n) = self.nodes.remove(id) else {
            return;
        };
        self.dirty.remove(&id);
        self.ink.remove(&id);
        self.ring.remove(&id);
        self.repaint.remove(&id);
        if let Some(t) = n.link.taffy {
            let _ = self.taffy.remove(t);
        }
        match &n.kind {
            Kind::List(list) => {
                // Their nodes go with the list; their effects and cleanups at
                // the next flush (they are a program's code).
                let scope = list.scope;
                defer(move || scope.dispose());
            }
            Kind::Canvas(cn) => {
                let scope = cn.scope;
                defer(move || scope.dispose());
            }
            _ => {}
        }
        for c in std::mem::take(&mut n.link.children) {
            self.delete(c);
        }
        // Let go of once the tree is given back (`bury`).
        self.dead.push(n);
    }

    /// The node's children with fragments' children in their place, in the
    /// order they are drawn (and, last first, take the pointer): by their
    /// `z`, and of those with the same as they were given, but those taken
    /// out of the flow after those in it. A text's spans are not among
    /// them: they are drawn as part of it.
    pub fn visible_children(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.collect_visible(id, &mut out);
        let key = |&c: &NodeId| {
            let p = &self.nodes[c].paint;
            (p.z, p.absolute)
        };
        if out.iter().any(|c| key(c) != (0, false)) {
            out.sort_by_key(key);
        }
        out
    }

    /// Whether a node is under `root` and has a box, so that a frame of
    /// that root placed it.
    pub fn placed_under(&self, id: NodeId, root: NodeId) -> bool {
        self.nodes.get(id).is_some_and(|n| n.link.taffy.is_some()) && self.root_of(id) == Some(root)
    }

    fn collect_visible(&self, id: NodeId, out: &mut Vec<NodeId>) {
        for &c in &self.nodes[id].link.children {
            match self.nodes[c].kind {
                Kind::Fragment => self.collect_visible(c, out),
                Kind::Span(_) => {}
                _ => out.push(c),
            }
        }
    }

    /// The nearest node above `id` that has a box.
    /// A text's own and its spans', one after another: what its selection's
    /// offsets are into.
    pub fn text_of(&self, id: NodeId) -> String {
        let Some(n) = self.get(id) else {
            return String::new();
        };
        let Kind::Text(tn) = &n.kind else {
            return String::new();
        };
        let mut all = tn.text.clone();
        for &c in &n.link.children {
            if let Kind::Span(sp) = &self.nodes[c].kind {
                all.push_str(&sp.text);
            }
        }
        all
    }

    /// Whether a node is disabled, or is under one that is.
    pub fn disabled(&self, id: NodeId) -> bool {
        std::iter::successors(Some(id), |&i| self.box_parent(i))
            .any(|i| self.nodes.get(i).is_some_and(|n| n.interact.disabled))
    }

    pub fn box_parent(&self, id: NodeId) -> Option<NodeId> {
        let mut p = self.nodes.get(id)?.link.parent?;
        loop {
            let n = self.nodes.get(p)?;
            if !matches!(n.kind, Kind::Fragment) {
                return Some(p);
            }
            p = n.link.parent?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn div(t: &mut Tree) -> NodeId {
        t.create(Kind::Div, Style::default())
    }

    #[test]
    fn fragments_lay_out_as_their_parent() {
        with(|t| {
            let root = div(t);
            t.set_root(root);
            let a = div(t);
            let frag = t.create(Kind::Fragment, Style::default());
            let b = div(t);
            let c = div(t);
            t.append(root, a);
            t.append(root, frag);
            t.append(frag, b);
            t.append(frag, c);
            let kids = t.taffy.children(t.nodes[root].link.taffy.unwrap()).unwrap();
            let want: Vec<_> = [a, b, c]
                .iter()
                .map(|&n| t.nodes[n].link.taffy.unwrap())
                .collect();
            assert_eq!(kids, want);
            assert_eq!(t.visible_children(root), [a, b, c]);
            assert_eq!(t.box_parent(b), Some(root));

            t.take_dirty(root);
            t.remove(b);
            assert!(t.take_dirty(root));
            assert_eq!(
                t.taffy
                    .children(t.nodes[root].link.taffy.unwrap())
                    .unwrap()
                    .len(),
                2
            );
            t.set_children(frag, vec![c, a]);
            assert_eq!(
                t.visible_children(root),
                [c, a],
                "a moved into the fragment"
            );
            assert!(t.nodes[root].link.children == [frag]);
        });
    }

    /// A view in which a handler holds `held`, shown while `on` is.
    fn holding<T: 'static>(on: crate::Signal<bool>, held: impl Fn() -> T + 'static) -> NodeId {
        use crate::view::{col, div, show};
        let root = col()
            .child(show(
                move || on.get(),
                move || {
                    let held = held();
                    div().on_click(move |_| {
                        let _ = &held;
                    })
                },
            ))
            .into_id();
        with(|t| t.set_root(root));
        root
    }

    #[test]
    fn an_el_a_removed_node_held_goes_with_it() {
        use crate::reactive::{flush, signal};
        let on = signal(true);
        let spare = std::rc::Rc::new(std::cell::Cell::new(None));
        let told = spare.clone();
        holding(on, move || {
            let el = crate::view::text("spare").any();
            told.set(Some(el.id()));
            RefCell::new(Some(el))
        });
        let spare = spare.get().unwrap();
        assert!(with(|t| t.get(spare).is_some()));
        on.set(false);
        flush();
        assert!(
            with(|t| t.get(spare).is_none()),
            "it was dropped once the tree was given back, and removed"
        );
    }

    #[test]
    fn a_scope_a_removed_node_held_may_be_disposed_of_as_it_goes() {
        use crate::reactive::{Scope, flush, signal};
        use crate::view::{dynamic, text};
        struct Guard(Scope);
        impl Drop for Guard {
            fn drop(&mut self) {
                self.0.dispose();
            }
        }
        let on = signal(true);
        let n = signal(0);
        let scope = Scope::new();
        // A part of a view made in a scope of its own, which removes what
        // it made when that is disposed of.
        let part = scope.run(|| dynamic(move || text(format!("{}", n.get()))).into_id());
        let made = with(|t| t.nodes[part].link.children[0]);
        holding(on, move || Guard(scope));
        on.set(false);
        flush();
        assert!(!scope.is_alive());
        assert!(with(|t| t.get(made).is_none()));
    }

    #[test]
    fn removing_takes_the_subtree() {
        with(|t| {
            let root = div(t);
            let child = div(t);
            let grandchild = div(t);
            t.append(root, child);
            t.append(child, grandchild);
            t.remove(child);
            assert!(t.get(grandchild).is_none());
            assert!(t.nodes[root].link.children.is_empty());
            assert_eq!(t.taffy.total_node_count(), 1);
        });
    }
}
