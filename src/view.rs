//! What views are made of: `El`, a node of the tree already made, and the
//! builder methods that set it up.
//!
//! A view is a function that runs once and returns the root of what it
//! made. Whatever is to change afterwards is given as something to follow
//! rather than as a value: a `Signal`, a `Memo` or a closure (`move ||
//! format!("{}", n.get())`). Each of those becomes an effect that sets the
//! node in place whenever what it read changes; a plain value is set once.
//!
//! Parts of a view that come and go are made by `dynamic`, `choose`, `show`
//! and `for_each`, each a fragment whose children are made again (in a
//! scope of their own, disposed of with them) when what they follow
//! changes; `presence` is a `show` whose element stays while it moves out.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::Hash;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use taffy::prelude::*;

use crate::anim::{IntoCurves, animate_with};
use crate::canvas::{Canvas, CanvasEnv, CanvasNode};
use crate::focus::{Ask, Focus, FocusGroup, Group};
use crate::geom::{Corners, Edges, Length, Rect, Vec2};
use crate::grid::{Track, Tracks};
use crate::image::Image;
use crate::input::Cursor;
use crate::reactive::{
    Memo, Scope, Signal, effect, memo, on_cleanup, provide_context, signal, untrack, use_context,
};
use crate::shape::{Angle, Outline, Shape};
use crate::style::{
    Caret, Color, Ellipsis, Fill, Gradient, Look, Shadow, Shadows, TextAlign, TextShadow,
    TextShadows,
};
use crate::text::TextOptions;
use crate::theme::from_theme;
use crate::tree::{
    self, Axis, ImageFit, ImageNode, InputNode, Kind, ListNode, NodeId, OpenPopup, PopupKind,
    Restyle, RowNamer, ScrollNode, ScrollTo, Showing, TextNode, Tint, Tree,
};
use crate::ui::list::{self, RowId};
use rustc_hash::FxHashMap;
use crate::ui::{
    Click, Drag, Key, LongPress, Pinch, Pointer, PointerButton, Scrollbar, Scrolled, Wheel,
};
use kind::{Boxed, Container};

pub mod spacing;

/// How long the pointer rests on an element before its tooltip shows.
const TOOLTIP_DELAY: std::time::Duration = std::time::Duration::from_millis(600);

/// Where a popup goes against the element it belongs to. When it does not
/// fit there, the compositor flips it to the other side or slides it along.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Placement {
    /// Below, its left edge on the element's (a menu or a dropdown).
    #[default]
    Below,
    /// Above, its left edge on the element's.
    Above,
    /// Above, its middle over the element's (a dock's labels and menus).
    AboveCentered,
    /// To the right, its middle beside the element's (the labels and
    /// menus of a dock along the left or right edge of the screen).
    RightCentered,
    /// To the right, its top on the element's (a submenu).
    Right,
    /// To the left, its top on the element's.
    Left,
}

impl Placement {
    /// The side of its element it is asked to go on.
    pub fn side(self) -> Side {
        match self {
            Placement::Below => Side::Below,
            Placement::Above | Placement::AboveCentered => Side::Above,
            Placement::RightCentered | Placement::Right => Side::Right,
            Placement::Left => Side::Left,
        }
    }
}

/// A side of the element a popup belongs to, which it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    #[default]
    Below,
    Above,
    Right,
    Left,
}

impl Side {
    /// The side across the element from this one.
    pub fn opposite(self) -> Side {
        match self {
            Side::Below => Side::Above,
            Side::Above => Side::Below,
            Side::Right => Side::Left,
            Side::Left => Side::Right,
        }
    }
}

/// Where the compositor put a popup, against where it was asked to go: a
/// popup that would not fit is slid along the screen's edge, or put on
/// the other side of its element, and what it draws towards its element
/// (the point of a bubble) has to go with that.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Placed {
    /// How far it was slid from where it would have been (logical
    /// pixels): its element's middle is this far from where it was asked
    /// to be against it, the other way.
    pub moved: Vec2,
    /// It is on the other side of its element from the one asked for:
    /// below for `Above`, to the left for `Right`.
    pub flipped: bool,
    /// The side of its element it is on, flipped or not: what it draws
    /// towards its element points the other way.
    pub side: Side,
}

impl Placed {
    /// Where a popup asked to go as `placement` is until the compositor
    /// says: there, not moved.
    pub fn asked(placement: Placement) -> Placed {
        Placed {
            side: placement.side(),
            ..Placed::default()
        }
    }
}

/// What the content of a popup finds in its context.
#[derive(Clone, Copy)]
struct PopupPlaced(Signal<Placed>);

/// Where the popup being made was put (`Placed`), followed: nothing moved
/// until the compositor says, and always outside a popup's content. Read
/// in a shape's closure, a point follows it without anything being laid
/// out again.
pub fn popup_placed() -> Signal<Placed> {
    use_context::<PopupPlaced>().map_or_else(|| signal(Placed::default()), |p| p.0)
}

/// A value given to a builder: set once, or followed.
pub enum Value<T> {
    Static(T),
    Dynamic(Box<dyn Fn() -> T>),
}

/// What a builder method takes: a plain value, or a `Signal`, `Memo` or
/// closure to follow.
pub trait IntoValue<T> {
    fn into_value(self) -> Value<T>;
}

impl<T: Clone + 'static> IntoValue<T> for Signal<T> {
    fn into_value(self) -> Value<T> {
        Value::Dynamic(Box::new(move || self.get()))
    }
}

impl<T: Clone + 'static> IntoValue<T> for Memo<T> {
    fn into_value(self) -> Value<T> {
        Value::Dynamic(Box::new(move || self.get()))
    }
}

impl<T, F: Fn() -> T + 'static> IntoValue<T> for F {
    fn into_value(self) -> Value<T> {
        Value::Dynamic(Box::new(self))
    }
}

impl<T> IntoValue<T> for Value<T> {
    fn into_value(self) -> Value<T> {
        self
    }
}

/// What a length (`.w`, `.min_h`, `.left`…) takes: pixels as any number
/// is given (a plain `f32`, or a signal, memo or closure of one), a part
/// of the parent as `part(…)` (given the same ways), or a `Length`, plain
/// or followed by a signal or memo, for one that is sometimes pixels and
/// sometimes a part.
///
/// A closure cannot give a `Length` (Rust could not then tell a closure of
/// pixels from it); a memo can.
pub trait IntoLength {
    fn into_length(self) -> Value<Length>;
}

impl<V: IntoValue<f32>> IntoLength for V {
    fn into_length(self) -> Value<Length> {
        match self.into_value() {
            Value::Static(px) => Value::Static(Length::Px(px)),
            Value::Dynamic(f) => Value::Dynamic(Box::new(move || Length::Px(f()))),
        }
    }
}

impl IntoLength for Length {
    fn into_length(self) -> Value<Length> {
        Value::Static(self)
    }
}

impl IntoLength for Signal<Length> {
    fn into_length(self) -> Value<Length> {
        self.into_value()
    }
}

impl IntoLength for Memo<Length> {
    fn into_length(self) -> Value<Length> {
        self.into_value()
    }
}

/// A part of the parent (0 to 1, though more or less is taken as given),
/// set once or followed: `part(0.4)`, `part(done)`, `part(move || …)`.
pub struct PartOf<V>(V);

/// `v` of what the element is in: `.w(part(0.4))` is four tenths of the
/// parent's width (`Length::Part`).
pub fn part<V: IntoValue<f32>>(v: V) -> PartOf<V> {
    PartOf(v)
}

impl<V: IntoValue<f32>> IntoLength for PartOf<V> {
    fn into_length(self) -> Value<Length> {
        match self.0.into_value() {
            Value::Static(p) => Value::Static(Length::Part(p)),
            Value::Dynamic(f) => Value::Dynamic(Box::new(move || Length::Part(f()))),
        }
    }
}

macro_rules! plain_values {
    ($($t:ty),*) => {$(
        impl IntoValue<$t> for $t {
            fn into_value(self) -> Value<$t> {
                Value::Static(self)
            }
        }
    )*};
}

plain_values!(
    f32, i32, bool, usize, u16, String, Color, Gradient, Shadow, Shadows, TextShadow, Image,
    Scrollbar, Corners, Edges, Caret, Angle, Cursor
);
plain_values!(TextShadows);

macro_rules! converted_values {
    ($target:ty: $($t:ty),*) => {$(
        impl IntoValue<$target> for $t {
            fn into_value(self) -> Value<$target> {
                Value::Static(self.into())
            }
        }
    )*};
}

converted_values!(String: &str, &String);
converted_values!(Image: &str, &Path, PathBuf);
converted_values!(Shadows: Shadow, Vec<Shadow>);
converted_values!(TextShadows: TextShadow, Vec<TextShadow>);
converted_values!(Edges: f32, (f32, f32), (f32, f32, f32, f32));

impl<const N: usize> IntoValue<Shadows> for [Shadow; N] {
    fn into_value(self) -> Value<Shadows> {
        Value::Static(self.into())
    }
}

impl<const N: usize> IntoValue<TextShadows> for [TextShadow; N] {
    fn into_value(self) -> Value<TextShadows> {
        Value::Static(self.into())
    }
}

impl IntoValue<Image> for &Image {
    fn into_value(self) -> Value<Image> {
        Value::Static(self.clone())
    }
}

/// Sets something of node `id` from `v`: now, or whenever what it follows
/// changes.
fn bind<T: 'static>(
    id: NodeId,
    v: impl IntoValue<T>,
    apply: impl Fn(&mut Tree, NodeId, T) + 'static,
) {
    match v.into_value() {
        Value::Static(v) => tree::with(|t| apply(t, id, v)),
        Value::Dynamic(f) => effect(move || {
            let v = f();
            tree::with(|t| apply(t, id, v));
        }),
    }
}

/// What kind of element an `El` (or a `NodeRef`) is, which says what can
/// be asked of it besides what can be asked of any. The kinds are only
/// these; what each can be told is said by the traits it has:
///
/// - `Styled`: it takes a font and a color of text, which what is under it
///   inherits. Every kind but `Fragment`.
/// - `Interactive`: it takes clicks and the pointer coming over it, and
///   has looks while hovered and pressed. Every kind but `Fragment`.
/// - `Boxed`: it has a box of its own, so it has a size and a look, takes
///   the pointer and keys, and can be named by a `NodeRef`. Every kind but
///   `Fragment` and `Span`.
/// - `Container`: a program can give it children, and say how they are
///   laid out (`Div`, `Scroll`).
/// - `Scrolls`: its children scroll inside it (`Scroll`, `List`).
///
/// `El` alone is `El<kind::Any>`, which any becomes with `any()`: an element
/// no longer told apart, for a function that returns one kind here and
/// another there. It is told only what any box is, and as it may be a
/// fragment, what a fragment cannot take is then ignored.
///
/// ```compile_fail
/// // Only an input is edited.
/// oriel_ui::col().on_change(|_| {});
/// ```
///
/// ```compile_fail
/// // Text has no children.
/// oriel_ui::text("a").child(oriel_ui::text("b"));
/// ```
///
/// ```compile_fail
/// // A fragment has no box to size.
/// oriel_ui::show(|| true, || oriel_ui::text("a")).w(10.0);
/// ```
///
/// A span is not an element: it is only ever a part of a text, and an `El`
/// of one goes nowhere else (`Piece` is what an `El` can be, `Kind` what
/// an element can).
///
/// ```compile_fail
/// oriel_ui::col().child(oriel_ui::span("a"));
/// ```
///
/// ```compile_fail
/// oriel_ui::span("a").w(10.0);
/// ```
pub mod kind {
    mod sealed {
        pub trait Sealed {}
    }

    /// What an `El` can be: an element, or a span of a text.
    pub trait Piece: sealed::Sealed + 'static {}
    /// Any kind of element.
    pub trait Kind: Piece {}
    /// What takes a font and a color of text.
    pub trait Styled: Piece {}
    /// What takes clicks and the pointer coming over it.
    pub trait Interactive: Piece {}
    /// An element with a box of its own.
    pub trait Boxed: Kind + Styled + Interactive {}
    /// An element a program gives children.
    pub trait Container: Boxed {}
    /// An element whose children scroll inside it.
    pub trait Scrolls: Boxed {}
    /// An element that can be given what input methods write into it by:
    /// not an input, which has its own text for that, nor one no longer
    /// told apart, which may be an input.
    pub trait Written: Boxed {}

    macro_rules! kinds {
        ($($(#[$doc:meta])* $k:ident: $($t:ident),*;)*) => {$(
            $(#[$doc])*
            #[derive(Debug)]
            pub struct $k;
            impl sealed::Sealed for $k {}
            impl Piece for $k {}
            $(impl $t for $k {})*
        )*};
    }

    kinds! {
        /// Made by `col`, `row` or `div`.
        Div: Kind, Styled, Interactive, Boxed, Container, Written;
        /// Made by `scroll` or `scroll_x`.
        Scroll: Kind, Styled, Interactive, Boxed, Container, Scrolls, Written;
        /// Made by `list`, whose rows it makes itself.
        List: Kind, Styled, Interactive, Boxed, Scrolls, Written;
        /// Made by `text`.
        Text: Kind, Styled, Interactive, Boxed, Written;
        /// Made by `input`.
        Input: Kind, Styled, Interactive, Boxed;
        /// Made by `image`.
        Image: Kind, Styled, Interactive, Boxed, Written;
        /// Made by `canvas`: custom 2D drawing inside its content box.
        Canvas: Kind, Styled, Interactive, Boxed, Written;
        /// Made by `dynamic`, `show` or `for_each`: children with no box
        /// of their own, laid out as their parent's.
        Fragment: Kind;
        /// Made by `span`, and given to a text (`El::span`).
        Span: Styled, Interactive;
        /// An element no longer told apart (`El::any`).
        Any: Kind, Styled, Interactive, Boxed;
    }
}

/// A node of the tree, made and waiting for a place: given to a parent with
/// `child`, or returned from a view. One that is dropped without one is
/// removed. `K` is its kind (`kind`).
pub struct El<K: kind::Piece = kind::Any> {
    id: NodeId,
    _kind: PhantomData<fn() -> K>,
    /// Nodes belong to their thread's tree.
    _thread: PhantomData<*const ()>,
}

impl<K: kind::Piece> Drop for El<K> {
    fn drop(&mut self) {
        let id = self.id;
        tree::try_with(|t| {
            if t.get(id)
                .is_some_and(|n| n.link.parent.is_none() && !n.link.root)
            {
                t.remove(id);
            }
        });
    }
}

impl<K: kind::Piece> std::fmt::Debug for El<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "El({:?})", self.id)
    }
}

macro_rules! any_from {
    ($($k:ident),*) => {$(
        impl From<El<kind::$k>> for El {
            fn from(el: El<kind::$k>) -> El {
                el.any()
            }
        }
    )*};
}

any_from!(Div, Scroll, List, Text, Input, Image, Canvas, Fragment);

/// A leaf element that paints custom layered 2D primitives, rich [`crate::TextBuffer`]s,
/// and cropped [`Image`]s inside its content box via `paint`.
///
/// Signals read inside `paint` subscribe the canvas to repaint automatically
/// without re-running layout; calling [`Canvas::request_frame`] steps animations
/// frame by frame.
pub fn canvas(paint: impl Fn(&mut Canvas) + 'static) -> El<kind::Canvas> {
    let scope = Scope::new();
    let env: Signal<Option<CanvasEnv>> = scope.run(|| signal(None));
    let el: El<kind::Canvas> = make(
        Kind::Canvas(Box::new(CanvasNode::new(scope, env))),
        Style::default(),
    );
    let id = el.id;
    scope.run(move || {
        effect(move || {
            let Some(e) = env.get() else {
                return;
            };
            let mut cx = Canvas::new(e, crate::time::now());
            paint(&mut cx);
            let recorded = cx.finish();
            tree::with(|t| t.set_canvas(id, recorded));
        });
    });
    el
}

fn make<K: kind::Piece>(kind: Kind, style: Style) -> El<K> {
    El::from_id(tree::with(|t| t.create(kind, style)))
}

/// A box laying its children out from top to bottom.
pub fn col() -> El<kind::Div> {
    make(
        Kind::Div,
        Style {
            flex_direction: FlexDirection::Column,
            ..Style::default()
        },
    )
}

/// A box laying its children out from left to right.
pub fn row() -> El<kind::Div> {
    make(Kind::Div, Style::default())
}

/// The same as `col`: boxes stack, as blocks do.
pub fn div() -> El<kind::Div> {
    col()
}

/// A box laying its children out in columns and rows, said by `columns`
/// and `rows`. Children go into the cells in order, left to right and then
/// down, each taking one unless it says otherwise (`in_col`, `in_row`,
/// `col_span`, `row_span`); rows that no `rows` says are made as they are
/// needed, as high as what is in them (`auto_rows`). A child is as big as
/// its cell, unless it has a size or `items_*` / `justify_items_*` say
/// otherwise.
pub fn grid() -> El<kind::Div> {
    make(
        Kind::Div,
        Style {
            display: Display::Grid,
            ..Style::default()
        },
    )
}

/// A run of text, wrapped to the width it is given. Its font and color are
/// its parent's unless set on it.
pub fn text(text: impl IntoValue<String>) -> El<kind::Text> {
    let el = make(
        Kind::Text(Box::new(TextNode {
            text: String::new(),
            layout: TextOptions::default(),
            shaped: None,
            select: None,
            selection_color: Color::TRANSPARENT,
            selection_told: false,
            shadows: None,
        })),
        Style::default(),
    );
    bind(el.id, text, |t, id, v| {
        if let Some(n) = t.get_mut(id)
            && let Kind::Text(tn) = &mut n.kind
            && tn.text != v
        {
            tn.text = v;
            tn.shaped = None;
            t.relayout(id);
        }
    });
    el
}

/// A run of text in a font or color of its own, given to a text with
/// `span`: it goes on from the text's own and those of its spans before it,
/// on the same lines. What it does not set is its text's.
///
/// ```no_run
/// # use oriel_ui::*;
/// text("Saved to ")
///     .span(span("~/Pictures").bold())
///     .span(span(" just now").color(Color::hex(0x8e8e93)));
/// ```
pub fn span(text: impl IntoValue<String>) -> El<kind::Span> {
    let el = make(
        Kind::Span(Box::new(tree::SpanNode {
            text: String::new(),
            boxes: Vec::new(),
            shadows: None,
        })),
        Style::default(),
    );
    bind(el.id, text, |t, id, v| {
        if let Some(n) = t.get_mut(id)
            && let Kind::Span(sp) = &mut n.kind
            && sp.text != v
        {
            sp.text = v;
            // Its text is shaped again for it.
            t.restyle(id, Restyle::Own);
            t.mark(id);
        }
    });
    el
}

fn scroll_style(axis: Axis) -> Style {
    let (along, across) = (taffy::Overflow::Scroll, taffy::Overflow::Hidden);
    Style {
        flex_direction: match axis {
            Axis::Y => FlexDirection::Column,
            Axis::X => FlexDirection::Row,
        },
        overflow: match axis {
            Axis::Y => taffy::Point {
                x: across,
                y: along,
            },
            Axis::X => taffy::Point {
                x: along,
                y: across,
            },
        },
        scrollbar_width: 0.0,
        ..Style::default()
    }
}

/// A box whose children (laid out from top to bottom) scroll inside it.
/// Its children keep their size rather than shrinking to fit. It takes no
/// room of its own content, so it needs a size, or to be stretched or grown
/// by its parent.
pub fn scroll() -> El<kind::Scroll> {
    themed_bar(make(
        Kind::Scroll(Box::new(ScrollNode::new(Axis::Y))),
        scroll_style(Axis::Y),
    ))
}

/// As `scroll`, but its children are laid out from left to right and
/// scroll sideways: by a wheel or touchpad that goes sideways, by the
/// wheel with Shift held, or by a finger.
pub fn scroll_x() -> El<kind::Scroll> {
    themed_bar(make(
        Kind::Scroll(Box::new(ScrollNode::new(Axis::X))),
        scroll_style(Axis::X),
    ))
}

/// Has a scrolled box's bar follow the theme until told a color of its own.
fn themed_bar<K: kind::Piece>(el: El<K>) -> El<K> {
    bind(el.id, from_theme(|t| t.scrollbar()), |t, id, c| {
        t.repaint(id, |n| {
            if let Some(s) = n.scroller_mut() {
                s.bar.themed = c;
            }
        })
    });
    el
}

/// Text the user edits: one line unless `multiline`. It shows `value`;
/// an edit calls `on_change` with the text as edited, and it is up to the
/// handler to keep it (`input(name).on_change(move |t| name.set(t))`).
/// Without `on_change` the text can be selected, copied and dragged out,
/// but not changed; with it, what is selected can be dragged out to be
/// copied or moved, and text dragged over the input is put where it is let
/// go of. Where the cursor is, what is selected and what can be undone are
/// the library's.
///
/// It has no look of its own; it takes the room its text needs (a line,
/// when empty), so it usually wants a width or to grow.
pub fn input(value: impl IntoValue<String>) -> El<kind::Input> {
    let el = make(
        Kind::Input(Box::new(InputNode {
            value: String::new(),
            multiline: false,
            placeholder: String::new(),
            password: false,
            read_only: false,
            max_length: None,
            align: TextAlign::Start,
            selection: Color::TRANSPARENT,
            selection_told: false,
            caret: Caret::default(),
            caret_told: false,
            drawn: Default::default(),
            edit: Default::default(),
            font: Default::default(),
            shown: None,
            shown_text: String::new(),
            showing: Showing::Value,
            value_shaped: None,
            dragged: None,
            scope: Scope::current(),
            on_change: Vec::new(),
            on_submit: Vec::new(),
        })),
        Style::default(),
    );
    bind(el.id, value, |t, id, v| {
        if let Some(inp) = t.get_mut(id).and_then(|n| n.input_mut())
            && inp.value != v
        {
            inp.edit.value_changed(&v);
            inp.value = v;
            inp.shown = None;
            inp.value_shaped = None;
            inp.dragged = None;
            t.relayout(id);
        }
    });
    bind(el.id, from_theme(|t| t.selection()), |t, id, c| {
        t.repaint(id, |n| {
            if let Some(inp) = n.input_mut()
                && !inp.selection_told
            {
                inp.selection = c;
            }
        })
    });
    bind(el.id, from_theme(|t| t.caret), |t, id, c| {
        set_caret(t, id, c, false)
    });
    el
}

/// Gives an input's cursor its look: the theme's (`told` false), unless the
/// program said its own, or the program's. Only a new width has it laid
/// out again, for the room after its last character.
fn set_caret(t: &mut tree::Tree, id: NodeId, c: Caret, told: bool) {
    let Some(inp) = t.get_mut(id).and_then(|n| n.input_mut()) else {
        return;
    };
    if inp.caret_told && !told {
        return;
    }
    inp.caret_told |= told;
    let wider = inp.caret.width != c.width;
    inp.caret = c;
    if wider {
        inp.shown = None;
        inp.value_shaped = None;
        t.relayout(id);
    } else {
        t.mark_paint(id);
    }
}

/// An image: a file's path, or an `Image`. Without a size it is as many
/// logical pixels as it has pixels; with only a width or a height, the other
/// keeps its proportions. Until it is loaded it shows nothing (but takes
/// its room). It fills its box unless `contain` or `cover` say otherwise;
/// a radius rounds its corners.
pub fn image(image: impl IntoValue<Image>) -> El<kind::Image> {
    let el = make(
        Kind::Image(Box::new(ImageNode {
            image: Image::rgba(0, 0, Vec::new()),
            fit: ImageFit::Fill,
            tint: None,
            natural: None,
            scale: 1.0,
            angle: Angle::default(),
        })),
        Style::default(),
    );
    bind(el.id, image, |t, id, v| {
        if let Some(n) = t.get_mut(id)
            && let Kind::Image(img) = &mut n.kind
        {
            // An external texture given new pixels of the size it had is
            // only painted again; anything else may take other room.
            if img.image == v && img.natural.is_some() && img.natural == v.given_size() {
                t.mark_paint(id);
                return;
            }
            img.image = v;
            img.natural = None;
            t.relayout(id);
        }
    });
    el
}

/// What a list's items are read from: a `Signal` or a `Memo` of a `Vec`,
/// borrowed rather than copied, however many there are.
pub trait Items<T>: Copy + 'static {
    /// Lends `f` the items, following them.
    fn with_items<R>(self, f: impl FnOnce(&[T]) -> R) -> R;
    /// Lends `f` the items, not following them.
    fn with_items_untracked<R>(self, f: impl FnOnce(&[T]) -> R) -> R;
}

impl<T: 'static> Items<T> for Signal<Vec<T>> {
    fn with_items<R>(self, f: impl FnOnce(&[T]) -> R) -> R {
        self.with(|v| f(v))
    }

    fn with_items_untracked<R>(self, f: impl FnOnce(&[T]) -> R) -> R {
        self.with_untracked(|v| f(v))
    }
}

impl<T: 'static> Items<T> for Memo<Vec<T>> {
    fn with_items<R>(self, f: impl FnOnce(&[T]) -> R) -> R {
        self.with(|v| f(v))
    }

    fn with_items_untracked<R>(self, f: impl FnOnce(&[T]) -> R) -> R {
        self.with_untracked(|v| f(v))
    }
}

/// A row for each item, that scroll; only the rows that show (and a couple
/// either side) are made, by `row`. Each item is known by its key, as with
/// `for_each`: when the items change, the rows whose key is still there are
/// kept as they are (with what is focused or typed in them), wherever they
/// go, and those that show are made for new keys; a row is not made again
/// when its item changes but keeps its key, so put what changes in signals.
/// What the items changing costs is the key of each, looked up among the
/// rows made: nothing is kept for the many that are not.
///
/// Keys are to be different: of two items with one key, the second's row is
/// not kept by it, but made again whenever the items change (and a warning
/// says so when it is made).
///
/// A row is as high as it comes out, taken to be `estimate` high (40 unless
/// told) until it has been made; or `row_height` says how high every row is,
/// which is quicker. When rows above those that show change height, or come
/// or go, what shows stays where it is; with `stick_to_end`, a list scrolled
/// to (or near) its end goes to its end, and stays there, as rows come. Like `scroll`, it takes no room of
/// its own content: give it a size, or let its parent stretch or grow it.
pub fn list<T, K, E>(
    items: impl Items<T>,
    key: impl Fn(&T) -> K + 'static,
    row: impl Fn(&T) -> El<E> + 'static,
) -> El<kind::List>
where
    T: 'static,
    K: Eq + Hash + 'static,
    E: kind::Kind,
{
    // The rows' scopes are in this one, which the effect below decides on,
    // so that a row whose item is gone is taken away before its effects
    // run, not when the list is next laid out.
    let scope = Scope::new();
    let el = tree::with(|t| {
        let above = t.create(Kind::Div, Style::default());
        let below = t.create(Kind::Div, Style::default());
        let id = t.create(
            Kind::List(Box::new(ListNode {
                ids: Vec::new(),
                index: FxHashMap::default(),
                build: Rc::new(move |i| items.with_items_untracked(|v| row(&v[i]).any())),
                // Given its namer once there is one to name with.
                name: Rc::new(|_| list::UNNAMED),
                scope,
                heights: Default::default(),
                rows: FxHashMap::default(),
                above,
                below,
                spaced: (-1.0, -1.0),
                anchor: None,
                settled: false,
                stick_to_end: 0.0,
                viewport: 0.0,
                focus_row: None,
                focus_to: None,
                scroll: ScrollNode::new(Axis::Y),
            })),
            scroll_style(Axis::Y),
        );
        t.set_children(id, vec![above, below]);
        El::from_id(id)
    });
    let el = themed_bar(el);
    let id = el.id;
    let names: Rc<RefCell<Names<K>>> = Rc::default();
    let key = Rc::new(key);
    // Names the row of the item at a place that has none: a key that has a
    // name has it at its first place, so this is a second item of the key.
    let namer: RowNamer = {
        let (names, key) = (names.clone(), key.clone());
        Rc::new(move |i| {
            let k = untrack(|| items.with_items_untracked(|v| key(&v[i])));
            names.borrow_mut().name(k)
        })
    };
    tree::with(|t| {
        if let Some(Kind::List(l)) = t.get_mut(id).map(|n| &mut n.kind) {
            l.name = namer;
        }
    });
    effect(move || {
        scope.decided_here();
        items.with_items(|v| {
            untrack(|| {
                // The names rows will still want; then each found at its
                // item's place, which stops once all are found.
                let mut kept = std::mem::take(&mut names.borrow_mut().by_key);
                tree::with(|t| match t.get(id).map(|n| &n.kind) {
                    Some(Kind::List(l)) => kept.retain(|_, r| list::wants_name(l, *r)),
                    _ => kept.clear(),
                });
                let mut ids = vec![list::UNNAMED; v.len()];
                let mut index = FxHashMap::default();
                let mut by_key = FxHashMap::default();
                for (i, item) in v.iter().enumerate() {
                    if kept.is_empty() {
                        break;
                    }
                    let k = key(item);
                    if let Some(r) = kept.remove(&k) {
                        ids[i] = r;
                        index.insert(r, i);
                        by_key.insert(k, r);
                    }
                }
                names.borrow_mut().by_key = by_key;
                let gone = tree::with(|t| {
                    let mut gone = Vec::new();
                    if let Some(Kind::List(l)) = t.get_mut(id).map(|n| &mut n.kind) {
                        l.heights.keep(|r| index.contains_key(&r));
                        l.heights.changed();
                        l.ids = ids;
                        gone = l
                            .rows
                            .extract_if(|r, _| !index.contains_key(r))
                            .map(|(_, row)| row)
                            .collect();
                        l.index = index;
                    }
                    for &(_, node) in &gone {
                        t.remove(node);
                    }
                    if let Some(n) = t.get_mut(id) {
                        crate::ui::list::items_changed(n);
                        t.mark(id);
                    }
                    gone
                });
                for (scope, _) in gone {
                    scope.dispose();
                }
            })
        })
    });
    el
}

/// The names a list's keys have, of the rows that need one, and the last
/// name given.
struct Names<K> {
    by_key: FxHashMap<K, RowId>,
    last: RowId,
}

impl<K> Default for Names<K> {
    fn default() -> Self {
        Names {
            by_key: FxHashMap::default(),
            last: list::UNNAMED,
        }
    }
}

impl<K: Eq + Hash> Names<K> {
    /// A name for the row of an item of key `k` that has none. A key that
    /// has one is another item's: this one's row gets a name of its own,
    /// which the key does not keep.
    fn name(&mut self, k: K) -> RowId {
        self.last += 1;
        if self.by_key.contains_key(&k) {
            log::warn!("list: two items have the same key; the second's row is not kept by it");
        } else {
            self.by_key.insert(k, self.last);
        }
        self.last
    }
}

/// What makes an element: an element itself, or a component that is told
/// what it is to be (a button of a library's, with its label, kind and
/// handlers) and makes its element only when given to a parent. `el()`
/// makes it then and there, for what takes only an element (`show`, a
/// list's row) or to go on telling it what any element is told
/// (`button("Save").el().w(120.0)`).
pub trait View {
    type Kind: kind::Kind;
    fn el(self) -> El<Self::Kind>;
}

impl<K: kind::Kind> View for El<K> {
    type Kind = K;
    fn el(self) -> El<K> {
        self
    }
}

/// What `dynamic` can be given: no element, one, or several.
pub trait IntoChildren {
    fn into_children(self) -> Vec<El>;
}

impl<K: kind::Kind> IntoChildren for El<K> {
    fn into_children(self) -> Vec<El> {
        vec![self.any()]
    }
}

impl<K: kind::Kind> IntoChildren for Option<El<K>> {
    fn into_children(self) -> Vec<El> {
        self.map(El::any).into_iter().collect()
    }
}

impl<K: kind::Kind> IntoChildren for Vec<El<K>> {
    fn into_children(self) -> Vec<El> {
        self.into_iter().map(El::any).collect()
    }
}

/// What `view` makes, made again (and what it made before removed)
/// whenever what it read changes. Its elements are laid out as its
/// parent's children.
pub fn dynamic<V: IntoChildren>(view: impl Fn() -> V + 'static) -> El<kind::Fragment> {
    let frag: El<kind::Fragment> = make(Kind::Fragment, Style::default());
    let id = frag.id;
    effect(move || {
        let kids: Vec<NodeId> = view()
            .into_children()
            .into_iter()
            .map(El::into_id)
            .collect();
        tree::with(|t| {
            if t.get(id).is_some() {
                t.set_children(id, kids.clone());
            } else {
                kids.iter().for_each(|&k| t.remove(k));
            }
        });
        on_cleanup(move || {
            tree::with(|t| kids.into_iter().for_each(|k| t.remove(k)));
        });
    });
    frag
}

/// What `view` makes for what `key` says, made again (and what it made
/// before removed) only when that comes out different: `view` is given it
/// and what `view` reads as it makes its elements is not followed, so
/// what in them changes should be given to them as signals. An `if` or a
/// `match` that stays where it is while nothing it goes by changes:
/// `choose(move || mode.get(), |m| match m { … })`, or a part of a bigger
/// state (`choose(move || win.state().maximized, …)`) that is not made
/// again whenever the rest of it changes.
pub fn choose<T, V>(
    key: impl Fn() -> T + 'static,
    view: impl Fn(T) -> V + 'static,
) -> El<kind::Fragment>
where
    T: PartialEq + Clone + 'static,
    V: IntoChildren,
{
    let key = memo(key);
    dynamic(move || {
        let k = key.get();
        untrack(|| view(k))
    })
}

/// What `view` makes while `when` is true, and with `otherwise` what that
/// makes while it is false. Only `when` is followed: neither is made
/// again when what it reads changes.
pub fn show<K: kind::Kind>(
    when: impl Fn() -> bool + 'static,
    view: impl Fn() -> El<K> + 'static,
) -> Show {
    Show {
        when: Box::new(when),
        view: Box::new(move || view().any()),
        otherwise: None,
    }
}

/// What `show` gives, made into its element when given to a parent (or
/// with `el()`).
pub struct Show {
    when: Box<dyn Fn() -> bool>,
    view: Box<dyn Fn() -> El>,
    otherwise: Option<Box<dyn Fn() -> El>>,
}

impl Show {
    /// What is shown while `when` is false, in place of nothing: the
    /// `else` of the `if`.
    pub fn otherwise<K: kind::Kind>(mut self, view: impl Fn() -> El<K> + 'static) -> Self {
        self.otherwise = Some(Box::new(move || view().any()));
        self
    }
}

impl View for Show {
    type Kind = kind::Fragment;
    fn el(self) -> El<kind::Fragment> {
        let Show {
            when,
            view,
            otherwise,
        } = self;
        choose(when, move |on| match on {
            true => Some(view()),
            false => otherwise.as_ref().map(|v| v()),
        })
    }
}

/// How far an element of `presence` has come in and gone out, for its view
/// to make looks of: each is a signal from 0 to 1 that moves on its own, so
/// coming and going need not look alike, and what follows both (an opacity
/// of `enter * (1 - exit)`) never jumps when one is cut short by the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Presence {
    /// From 0 to 1 once, from when the element is made. 1 from the start
    /// for an element that was there when `presence` itself was made.
    pub enter: Signal<f32>,
    /// 0 while the element is wanted, and on its way to 1 from when it no
    /// longer is; the element is removed when it gets there. Wanted again
    /// before that, it goes back to 0 from where it is.
    pub exit: Signal<f32>,
}

/// `show`, for an element that comes in one way and goes out another: what
/// `view` makes while `when` is true stays, once `when` is false, until
/// `Presence::exit` has gone to 1, and `view` is given both signals to make
/// its looks follow them. `curves` is one `Curve` for both, or `(enter,
/// exit)`. Nothing here changes how the element looks.
///
/// While it goes out the element is as alive as before: it is laid out, and
/// takes the pointer and keys unless the view says otherwise.
pub fn presence<K: kind::Kind>(
    when: impl Fn() -> bool + 'static,
    curves: impl IntoCurves,
    view: impl Fn(Presence) -> El<K> + 'static,
) -> El<kind::Fragment> {
    let when = memo(when);
    let (enter, exit) = curves.into_curves();
    staying(
        when,
        move |from| Presence {
            enter: animate_with(from, || 1.0, move |_| enter),
            exit: animate_with(
                0.0,
                move || if when.get() { 0.0 } else { 1.0 },
                move |_| exit,
            ),
        },
        |p| p.exit.get() == 1.0,
        view,
    )
}

/// `show`, for an element that goes out the way it came in: `view` is given
/// one signal that goes to 1 while `when` is true and back to 0 once it is
/// false, and what it made stays until that is 0 again. It is one animation
/// going both ways, so turned round on the way it goes back from where it
/// is, a spring with the speed it had. `curves` is one `Curve` for both
/// ways, or `(to 1, to 0)`. An element that was there when `transition`
/// itself was made is at 1 from the start.
///
/// A spring that bounces takes the signal past 1 and below 0 for a moment.
/// Like `presence`, it changes no looks itself and keeps the element alive
/// to the last.
pub fn transition<K: kind::Kind>(
    when: impl Fn() -> bool + 'static,
    curves: impl IntoCurves,
    view: impl Fn(Signal<f32>) -> El<K> + 'static,
) -> El<kind::Fragment> {
    let when = memo(when);
    let (enter, exit) = curves.into_curves();
    staying(
        when,
        move |from| {
            animate_with(
                from,
                move || if when.get() { 1.0 } else { 0.0 },
                move |&to| if to > 0.5 { enter } else { exit },
            )
        },
        |t| t.get() == 0.0,
        view,
    )
}

/// What `presence` and `transition` are: what `view` makes while `when` is
/// true, kept once it is false until `gone` says so of what `moving` made
/// for it (given 0 for an element that comes in, 1 for one that was there
/// from the start).
fn staying<K: kind::Kind, S: Copy + 'static>(
    when: Memo<bool>,
    moving: impl Fn(f32) -> S + 'static,
    gone: impl Fn(S) -> bool + 'static,
    view: impl Fn(S) -> El<K> + 'static,
) -> El<kind::Fragment> {
    // Whether the element is there: wanted, or not yet all the way out.
    let mounted = signal(when.get_untracked());
    effect(move || {
        if when.get() {
            mounted.set_if_changed(true);
        }
    });
    // Only what is made after this was comes in.
    let later = Cell::new(false);
    let gone = Rc::new(gone);
    dynamic(move || {
        let from = if later.replace(true) { 0.0 } else { 1.0 };
        mounted.get().then(|| {
            untrack(|| {
                let s = moving(from);
                let gone = gone.clone();
                effect(move || {
                    if !when.get() && gone(s) {
                        mounted.set_if_changed(false);
                    }
                });
                view(s)
            })
        })
    })
}

/// An element for each item, known by its key: when the items change, those
/// whose key is new are made by `view`, those whose key is gone removed, and
/// the others kept as they are and put in the new order. An item's element
/// is not made again when the item changes but keeps its key; put what
/// changes in signals.
pub fn for_each<T, K, I, E: kind::Kind>(
    items: impl Fn() -> I + 'static,
    key: impl Fn(&T) -> K + 'static,
    view: impl Fn(T) -> El<E> + 'static,
) -> ForEach
where
    T: 'static,
    K: Eq + Hash + 'static,
    I: IntoIterator<Item = T>,
{
    ForEach {
        make: Box::new(move |fallback| keyed(items, key, view, fallback)),
        fallback: None,
    }
}

/// What `for_each` gives, made into its element when given to a parent
/// (or with `el()`).
pub struct ForEach {
    make: Box<dyn FnOnce(Option<Box<dyn Fn() -> El>>) -> El<kind::Fragment>>,
    fallback: Option<Box<dyn Fn() -> El>>,
}

impl ForEach {
    /// What is shown while there are no items ("Nothing here yet"): made
    /// when the last goes, kept while there are none, and removed when one
    /// comes.
    pub fn fallback<K: kind::Kind>(mut self, view: impl Fn() -> El<K> + 'static) -> Self {
        self.fallback = Some(Box::new(move || view().any()));
        self
    }
}

impl View for ForEach {
    type Kind = kind::Fragment;
    fn el(self) -> El<kind::Fragment> {
        (self.make)(self.fallback)
    }
}

/// What `for_each` is, with what shows while there are no items.
fn keyed<T, K, I, E: kind::Kind>(
    items: impl Fn() -> I + 'static,
    key: impl Fn(&T) -> K + 'static,
    view: impl Fn(T) -> El<E> + 'static,
    fallback: Option<Box<dyn Fn() -> El>>,
) -> El<kind::Fragment>
where
    T: 'static,
    K: Eq + Hash + 'static,
    I: IntoIterator<Item = T>,
{
    let frag: El<kind::Fragment> = make(Kind::Fragment, Style::default());
    let id = frag.id;
    // The rows' scopes are in this one, which the effect decides on, so
    // that a row whose item is gone is taken away before its effects run.
    let outer = Scope::new();
    let rows: Rc<RefCell<HashMap<K, (Scope, NodeId)>>> = Rc::default();
    // The fallback while it shows, in a scope of its own.
    let spare: Rc<Cell<Option<(Scope, NodeId)>>> = Rc::default();
    let kept = rows.clone();
    let kept_spare = spare.clone();
    effect(move || {
        outer.decided_here();
        let items = items();
        untrack(|| {
            let mut old = std::mem::take(&mut *kept.borrow_mut());
            let mut new = HashMap::with_capacity(old.len());
            let mut order = Vec::new();
            for item in items {
                let k = key(&item);
                if new.contains_key(&k) {
                    log::warn!("for_each: two items have the same key; the second is left out");
                    continue;
                }
                let row = match old.remove(&k) {
                    Some(row) => row,
                    None => {
                        let scope = outer.run(Scope::new);
                        (scope, scope.run(|| view(item)).into_id())
                    }
                };
                order.push(row.1);
                new.insert(k, row);
            }
            let mut gone_spare = None;
            match (&fallback, order.is_empty()) {
                (Some(make), true) => {
                    let (scope, node) = kept_spare.take().unwrap_or_else(|| {
                        let scope = outer.run(Scope::new);
                        (scope, scope.run(make).into_id())
                    });
                    kept_spare.set(Some((scope, node)));
                    order.push(node);
                }
                _ => gone_spare = kept_spare.take(),
            }
            tree::with(|t| {
                for (_, node) in old.values().chain(&gone_spare) {
                    t.remove(*node);
                }
                if t.get(id).is_some() {
                    t.set_children(id, order);
                }
            });
            for (scope, _) in old.into_values().chain(gone_spare) {
                scope.dispose();
            }
            *kept.borrow_mut() = new;
        });
    });
    on_cleanup(move || {
        let rows = std::mem::take(&mut *rows.borrow_mut());
        tree::with(|t| {
            rows.values()
                .chain(&spare.take())
                .for_each(|&(_, n)| t.remove(n))
        });
    });
    frag
}

/// A popup an element shows while `open` is true, given to it with
/// `.popup(..)`: what `content` makes is made each time it opens and
/// removed when it closes.
pub struct Popup {
    kind: PopupKind,
    open: Signal<bool>,
    content: Rc<dyn Fn() -> El>,
    placement: Placement,
    on_dismiss: Vec<tree::Handler>,
}

impl Popup {
    fn new<C: kind::Kind>(
        kind: PopupKind,
        open: Signal<bool>,
        content: impl Fn() -> El<C> + 'static,
    ) -> Self {
        Popup {
            kind,
            open,
            content: Rc::new(move || content().any()),
            placement: Placement::Below,
            on_dismiss: Vec::new(),
        }
    }

    /// A popup that takes the pointer and keyboard while it is open (a
    /// menu): a click outside it, or Escape, closes it by setting `open`
    /// to false (and calls `on_dismiss`).
    pub fn menu<C: kind::Kind>(open: Signal<bool>, content: impl Fn() -> El<C> + 'static) -> Self {
        Self::new(PopupKind::Menu, open, content)
    }

    /// A popup that leaves the keyboard where it is: a list of completions
    /// under an input that is still typed in. A press outside it and its
    /// element closes it (setting `open` to false and calling `on_dismiss`)
    /// and goes on to what it was on; Escape closes it if nothing focused
    /// takes it in `on_key` first.
    pub fn dropdown<C: kind::Kind>(
        open: Signal<bool>,
        content: impl Fn() -> El<C> + 'static,
    ) -> Self {
        Self::new(PopupKind::Dropdown, open, content)
    }

    /// A popup that takes nothing, not even the pointer, which goes
    /// through it to what is under it: a label shown while `open` is
    /// true, as a tooltip is, but when and with what the program says (a
    /// dock's names over its icons).
    pub fn label<C: kind::Kind>(open: Signal<bool>, content: impl Fn() -> El<C> + 'static) -> Self {
        Self::new(PopupKind::Tooltip, open, content)
    }

    /// Where it goes against its element; below by default.
    pub fn placement(mut self, p: Placement) -> Self {
        self.placement = p;
        self
    }

    /// Called when the user closes it without choosing anything in it.
    pub fn on_dismiss(mut self, f: impl Fn() + 'static) -> Self {
        self.on_dismiss.push(Rc::new(f));
        self
    }
}

/// Names an element so that it can be asked where it is, and told what
/// its kind can be told after it is made: `NodeRef::new()`, given to an
/// element with `.node_ref(r)`, then `r.bounds()`. It is of the element's
/// kind, so that only a scrolled box's is asked to scroll; `NodeRef<Any>`
/// (`any()`, or one given to an element of whatever kind) is asked only
/// what any element is. `Copy`, like a signal.
pub struct NodeRef<K: Boxed = kind::Any> {
    cell: Signal<Option<NodeId>>,
    /// Where its element showed in the last frame, for `shown`.
    shown: Signal<Option<Shown>>,
    _kind: PhantomData<fn() -> K>,
}

/// Where an element showed in the last frame of the surface it is in,
/// as `NodeRef::shown` follows it: what is drawn in its place by other
/// means (a picture another program draws, a surface of its own) goes
/// by this.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shown {
    /// Its border box, in logical pixels of the surface, moved as far as
    /// what it is in is scrolled and by its `offset`.
    pub rect: Rect,
    /// What of `rect` shows, once what it is in has cut it off (scrolled
    /// boxes, those that clip); empty when none of it does.
    pub clip: Rect,
    /// How many physical pixels the surface has to a logical one.
    pub scale: f32,
    /// Whether any of it shows. Only what the surface itself cuts off
    /// counts: a window covered by others, or on a workspace not shown,
    /// is not drawn at all, which is how one finds that out.
    pub visible: bool,
}

/// A ref followed, by its two signals: its element, and where it showed.
type Followed = (Signal<Option<NodeId>>, Signal<Option<Shown>>);

thread_local! {
    /// The elements whose place is followed (`NodeRef::shown`); told after
    /// each frame of their surface.
    static FOLLOWED: RefCell<Vec<Followed>> = const { RefCell::new(Vec::new()) };
}

/// Tells the refs followed whose elements are under `root` where they
/// showed in the frame just placed, and those whose element is gone that
/// it is. It is called with the tree let go of, and what it sets is seen
/// by effects at the next flush, so a change they make is the next
/// frame's.
pub(crate) fn tell_shown(root: NodeId, scale: f32) {
    let told: Vec<_> = FOLLOWED.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|(cell, shown)| cell.is_alive() && shown.is_alive());
        if f.is_empty() {
            return Vec::new();
        }
        tree::with(|t| {
            f.iter()
                .filter_map(|&(cell, shown)| {
                    let gone = Some((shown, None));
                    let Some(id) = cell.get_untracked() else {
                        return gone;
                    };
                    match t.root_of(id) {
                        None => return gone,
                        Some(r) if r != root => return None,
                        Some(_) => {}
                    }
                    let p = &t.get(id)?.placed;
                    let clip = p.rect.intersect(&p.clip);
                    let visible = !clip.is_empty();
                    let rect = p.rect;
                    Some((
                        shown,
                        Some(Shown {
                            rect,
                            clip,
                            scale,
                            visible,
                        }),
                    ))
                })
                .collect()
        })
    });
    for (shown, now) in told {
        shown.set_if_changed(now);
    }
}

impl<K: Boxed> Clone for NodeRef<K> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<K: Boxed> Copy for NodeRef<K> {}

impl<K: Boxed> PartialEq for NodeRef<K> {
    fn eq(&self, other: &Self) -> bool {
        self.cell == other.cell
    }
}

impl<K: Boxed> Eq for NodeRef<K> {}

impl<K: Boxed> std::fmt::Debug for NodeRef<K> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "NodeRef({:?})", self.id())
    }
}

/// What any element named can be asked.
impl<K: Boxed> NodeRef<K> {
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        NodeRef {
            cell: signal(None),
            shown: signal(None),
            _kind: PhantomData,
        }
    }

    /// The same element, no longer told apart from any other.
    pub fn any(self) -> NodeRef {
        NodeRef {
            cell: self.cell,
            shown: self.shown,
            _kind: PhantomData,
        }
    }

    /// Where its element shows, followed: told after each frame of the
    /// surface it is in, and `None` before it is first placed and once it
    /// is gone. Only the refs asked this are told, so following costs
    /// nothing until something does. Asking has its surface drawn again,
    /// so that the answer comes though nothing else changes.
    pub fn shown(self) -> Memo<Option<Shown>> {
        let new = FOLLOWED.with(|f| {
            let mut f = f.borrow_mut();
            let new = !f.iter().any(|(cell, _)| *cell == self.cell);
            if new {
                f.push((self.cell, self.shown));
            }
            new
        });
        if new && let Some(id) = self.id() {
            tree::with(|t| t.mark(id));
        }
        let shown = self.shown;
        memo(move || shown.get())
    }

    /// Where its element is in its window, in logical pixels, as the last
    /// frame laid it out; `None` before it is given to one, after that is
    /// removed, or before it is first laid out.
    pub fn bounds(self) -> Option<tree::Rect> {
        let id = self.id()?;
        tree::with(|t| t.get(id).map(|n| n.placed.rect))
    }

    /// Focuses its element, at the next frame of the window it shows in, and
    /// scrolls it into view. A text input then takes typing; anything else
    /// gets keys through `on_key` and Enter or Space as a click.
    pub fn focus(self) {
        self.ask(Ask::Take);
    }

    /// Takes the focus from its element, or from what in it has it, at the
    /// next frame: nothing is focused then, and keys go to the window's
    /// `on_key`. Nothing happens if the focus is elsewhere.
    pub fn blur(self) {
        self.ask(Ask::Drop);
    }

    /// Moves the focus to where Tab would take it from its element, at the
    /// next frame, scrolled into view: the stop after it, which for a box
    /// that is none itself is the first one in it. Whether the focus shows
    /// stays as it was.
    pub fn focus_next(self) {
        self.ask(Ask::Next);
    }

    /// Moves the focus to where Shift+Tab would take it from its element.
    pub fn focus_prev(self) {
        self.ask(Ask::Prev);
    }

    fn ask(self, ask: Ask) {
        if let Some(id) = self.id() {
            tree::with(|t| t.request_focus(id, ask));
        }
    }

    /// Scrolls the boxes its element is in, as little as shows all of it, at the next frame.
    pub fn scroll_into_view(self) {
        self.request_scroll(ScrollTo::IntoView);
    }

    /// Ends any active input-method composition on this element and starts a
    /// fresh IME stretch (for example when a click or shortcut moves the caret
    /// inside the same editing slot).
    pub fn reset_ime(self) {
        if let Some(id) = self.id() {
            tree::with(|t| t.reset_ime(id));
        }
    }

    pub(crate) fn id(self) -> Option<NodeId> {
        self.cell.try_with_untracked(|id| *id).flatten()
    }

    /// Whether it has been given to an element (followed, as a signal is).
    pub fn is_set(self) -> bool {
        self.cell.try_with(|id| id.is_some()).unwrap_or(false)
    }

    fn request_scroll(self, to: ScrollTo) {
        if let Some(id) = self.id() {
            tree::with(|t| t.request_scroll(id, to));
        }
    }
}

/// What a box whose children scroll can be told.
impl<K: kind::Scrolls> NodeRef<K> {
    /// Scrolls its children `offset` logical pixels along the way they
    /// scroll (down, or to the left), at the next frame.
    pub fn scroll_to(self, offset: f32) {
        self.request_scroll(ScrollTo::Offset(offset));
    }

    /// Scrolls its children as far as they go, at the next frame. A list
    /// goes on to its end as the rows there are made and measured, and one
    /// that sticks to its end then stays there as rows come (a chat, after
    /// sending).
    pub fn scroll_to_end(self) {
        self.request_scroll(ScrollTo::End);
    }
}

impl NodeRef<kind::Scroll> {
    /// Has its children go on from `by` further along the way they scroll,
    /// for what shows to stay where it is when what is above it is `by`
    /// higher (or lower, `by` negative) than it was: what a program that
    /// draws a long document itself, and knows how high a part of it is only
    /// once that is in view, does as it finds out. Ask it when you change
    /// how high they are, and both are in one frame: the next, or, asked in
    /// `on_scroll` or while a canvas is drawn, the one being made.
    ///
    /// Whatever scrolls it goes on as it was, which `scroll_to` ends: it
    /// coasts on, glides as far, or follows the finger. Only a bar that is
    /// dragged puts it where the bar is at its next move. It is not taken
    /// past its ends. Asked several times, it is by all of them; and where
    /// `scroll_to` was to take it and has not yet is moved as well.
    ///
    /// A list does as much by itself, and cannot be asked:
    ///
    /// ```compile_fail,E0599
    /// # use oriel_ui::*;
    /// NodeRef::<kind::List>::new().shift_scroll(10.0);
    /// ```
    ///
    /// ```
    /// # use oriel_ui::*;
    /// NodeRef::<kind::Scroll>::new().shift_scroll(10.0);
    /// ```
    pub fn shift_scroll(self, by: f32) {
        if let Some(id) = self.id() {
            tree::with(|t| t.request_shift(id, by));
        }
    }
}

impl NodeRef<kind::Input> {
    /// Selects part of its value, by byte offsets taken back to where
    /// characters begin, as though the user had: the name of a file without
    /// its extension, when it is being renamed. The value must already be
    /// given (the element made); a value given later puts the cursor at its
    /// end again.
    pub fn select(self, range: std::ops::Range<usize>) {
        let Some(id) = self.id() else {
            return;
        };
        tree::with(|t| {
            let Some(input) = t.get_mut(id).and_then(|n| n.input_mut()) else {
                return;
            };
            let end = crate::edit::floor_boundary(&input.value, range.end.min(input.value.len()));
            let start = crate::edit::floor_boundary(&input.value, range.start.min(end));
            input.edit.select(start..end);
            t.mark_paint(id);
        });
    }
}

impl NodeRef<kind::List> {
    /// Scrolls the list so that the row of item `i` is at its top (or as
    /// near as it can be), at the next frame. Where it is is known only as
    /// well as the rows above it are: those not yet made are taken to be
    /// `estimate` high, and the list stays on that row as they are measured.
    pub fn scroll_to_row(self, i: usize) {
        let Some(id) = self.id() else { return };
        if let Some(y) = tree::with(|t| crate::ui::list::row_top(t, id, i)) {
            self.scroll_to(y);
        }
    }

    /// Moves the focus into the row at place `i` of the list, to the first
    /// thing in it Tab stops at, at the next frame: a row that is not
    /// made is scrolled to first, and focused once it is there.
    pub fn focus_row(self, i: usize) {
        if let Some(id) = self.id() {
            tree::with(|t| t.request_focus(id, Ask::Row(i)));
        }
    }
}

fn len(v: f32) -> Dimension {
    Dimension::length(v)
}

fn lp(v: f32) -> LengthPercentage {
    LengthPercentage::length(v)
}

fn lpa(v: f32) -> LengthPercentageAuto {
    LengthPercentageAuto::length(v)
}

fn dim(v: Length) -> Dimension {
    match v {
        Length::Px(v) => Dimension::length(v),
        Length::Part(v) => Dimension::percent(v),
    }
}

fn dim_auto(v: Length) -> LengthPercentageAuto {
    match v {
        Length::Px(v) => LengthPercentageAuto::length(v),
        Length::Part(v) => LengthPercentageAuto::percent(v),
    }
}

/// The line a grid's child starts at, for its column or row counted from 0
/// (Taffy counts lines from 1).
fn grid_line(i: u16) -> GridPlacement {
    GridPlacement::from_line_index(i.min(i16::MAX as u16 - 1) as i16 + 1)
}

/// What the builders below are made of.
impl<K: kind::Piece> El<K> {
    pub(crate) fn from_id(id: NodeId) -> Self {
        El {
            id,
            _kind: PhantomData,
            _thread: PhantomData,
        }
    }

    pub(crate) fn id(&self) -> NodeId {
        self.id
    }

    /// The node, no longer removed when this is dropped.
    pub(crate) fn into_id(self) -> NodeId {
        let id = self.id;
        std::mem::forget(self);
        id
    }

    fn style(self, f: impl FnOnce(&mut Style)) -> Self {
        tree::with(|t| t.set_style(self.id, f));
        self
    }

    fn style_value<T: 'static>(
        self,
        v: impl IntoValue<T>,
        f: impl Fn(&mut Style, T) + 'static,
    ) -> Self {
        bind(self.id, v, move |t, id, v| t.set_style(id, |s| f(s, v)));
        self
    }

    fn node(self, f: impl FnOnce(&mut tree::Node)) -> Self {
        tree::with(|t| t.update(self.id, f));
        self
    }

    /// How it looks moves nothing, so a change of it is only drawn.
    fn look_value<T: 'static>(
        self,
        v: impl IntoValue<T>,
        f: impl Fn(&mut Look, T) + 'static,
    ) -> Self {
        bind(self.id, v, move |t, id, v| {
            t.repaint(id, |n| f(&mut n.paint.look, v))
        });
        self
    }

    /// A font property, set or followed: the text under it is shaped again
    /// when it changes.
    fn font_value<T: 'static>(
        self,
        v: impl IntoValue<T>,
        f: impl Fn(&mut crate::style::FontPatch, T) + 'static,
    ) -> Self {
        bind(self.id, v, move |t, id, v| {
            t.update(id, |n| f(n.paint.font.get_or_insert_default(), v));
            t.restyle(id, Restyle::Subtree);
        });
        self
    }

    fn handler(self, f: impl FnOnce(&mut tree::Handlers)) -> Self {
        self.node(|n| f(n.handlers_mut()))
    }

    /// A look for one of its states, made by `f` from nothing set, and
    /// made again (and only painted) when what `f` reads changes.
    fn state_look(
        self,
        f: impl Fn(Look) -> Look + 'static,
        put: impl Fn(&mut tree::StateLooks, Look) + 'static,
    ) -> Self {
        bind(
            self.id,
            move || f(Look::default()),
            move |t, id, look| t.repaint(id, |n| put(n.paint.states.get_or_insert_default(), look)),
        );
        self
    }
}

/// What any element can be asked.
impl<K: kind::Kind> El<K> {
    /// The element, no longer told apart from any other: for a function
    /// that returns one kind here and another there.
    pub fn any(self) -> El {
        El::from_id(self.into_id())
    }
}

/// What an element whose text is the program's own can be told.
impl<K: kind::Written> El<K> {
    /// Attaches a custom [`crate::TextClient`] so input methods can compose
    /// into this element while focused. Also makes the element focusable via
    /// Tab unless `.focus(...)` overrides it.
    ///
    /// ```
    /// # use oriel_ui::*;
    /// # struct Client;
    /// # impl TextClient for Client {
    /// #     fn context(&self) -> Option<ImeContext> { None }
    /// #     fn apply(&self, _: u64, _: &ImeEdit) {}
    /// # }
    /// let editor = canvas(|_| {}).text_client(Client);
    /// ```
    ///
    /// An input takes none, as what is composed in it goes into its own
    /// text:
    ///
    /// ```compile_fail,E0599
    /// # use oriel_ui::*;
    /// # struct Client;
    /// # impl TextClient for Client {
    /// #     fn context(&self) -> Option<ImeContext> { None }
    /// #     fn apply(&self, _: u64, _: &ImeEdit) {}
    /// # }
    /// let field = input("").text_client(Client);
    /// ```
    ///
    /// Nor does one that may be an input:
    ///
    /// ```compile_fail,E0599
    /// # use oriel_ui::*;
    /// # struct Client;
    /// # impl TextClient for Client {
    /// #     fn context(&self) -> Option<ImeContext> { None }
    /// #     fn apply(&self, _: u64, _: &ImeEdit) {}
    /// # }
    /// let field = input("").any().text_client(Client);
    /// ```
    pub fn text_client(self, client: impl crate::TextClient + 'static) -> Self {
        self.handler(|h| h.text_client = Some(Rc::new(client)))
    }
}

/// What any element with a box of its own can be told.
impl<K: Boxed> El<K> {
    /// Lets `r` tell where this element is, and tell it what its kind
    /// can be told; `r.any()` is then a `NodeRef` to it that any other
    /// element's could be.
    pub fn node_ref(self, r: NodeRef<K>) -> Self {
        r.cell.set(Some(self.id));
        self
    }

    // --- Handlers. Each `on_…` adds a handler: an element may have
    // several for one event (its own and one a wrapper gave it), and all
    // are called, in the order they were added. Only a drag and a pinch
    // are one each, the last given.

    /// Called with each key pressed (and each repeat of one held) while the
    /// element or one under it has the keyboard focus, or, while nothing
    /// in its window has it, when it is the window's root. Handlers are
    /// asked from the focused element up, before the element does anything
    /// with the key itself (an input typing it, Tab moving the focus), and
    /// the first that returns true takes it.
    pub fn on_key(self, f: impl Fn(&Key) -> bool + 'static) -> Self {
        self.node(|n| n.interact.on_key.push(Rc::new(f)))
    }

    /// Called with each key let go, as `on_key` is with each pressed: from
    /// the focused element up until one returns true.
    pub fn on_key_up(self, f: impl Fn(&Key) -> bool + 'static) -> Self {
        self.handler(|h| h.key_up.push(Rc::new(f)))
    }

    /// Called with true when the keyboard focus comes to the element or to
    /// something in it, and with false when it leaves. A window losing the
    /// keyboard does not take the focus from what has it.
    pub fn on_focus(self, f: impl Fn(bool) + 'static) -> Self {
        self.handler(|h| h.focus.push(Rc::new(move |on: &bool| f(*on))))
    }

    /// While true, the element and all in it take neither the pointer nor
    /// keys: the pointer over it goes to what it is in as though it took
    /// nothing (so it shows no `hover` or `active` look and no hand), Tab
    /// passes it by, and if the focus is in it the focus goes to what it
    /// is in, or if that takes none is nowhere until it is enabled again,
    /// which gives it back (unless something else has had it), Tab going
    /// on from where it was meanwhile. It still scrolls, if it is a scrolled box. It looks no
    /// different: a program dims it as it likes.
    pub fn disabled(self, on: impl IntoValue<bool>) -> Self {
        bind(self.id, on, |t, id, on| {
            if t.get(id).is_some_and(|n| n.interact.disabled != on) {
                t.update(id, |n| n.interact.disabled = on);
                // Laid out again, so that the frame lets go of the focus
                // and pointer in it and tells what changed.
                t.mark(id);
            }
        });
        self
    }

    /// Keeps `i` telling whether the pointer is over the element, it is
    /// pressed, and the focus is in it and shows, for what is in it to
    /// follow (`Interaction`).
    pub fn interaction(self, i: crate::ui::Interaction) -> Self {
        self.handler(|h| h.watch = Some(i))
    }

    /// Makes what is in the element one stop for Tab, which the arrows go
    /// through (`FocusGroup`).
    pub fn focus_group(self, group: FocusGroup) -> Self {
        self.handler(|h| {
            h.group = Some(Group {
                kind: group,
                last: None,
            })
        })
    }

    /// While true, the element is the one Tab comes to in the group it is
    /// in (the chosen one of a group of radio buttons, the tab that
    /// shows), rather than the one the focus last left.
    pub fn focus_default(self, on: impl IntoValue<bool>) -> Self {
        bind(self.id, on, |t, id, on| {
            if let Some(n) = t.nodes.get_mut(id) {
                n.handlers_mut().focus_default = on;
            }
        });
        self
    }

    /// Keeps Tab in the element while it is there, going round what is in
    /// it: for something drawn over the rest of a window that is to be
    /// answered first (a sheet, a drawer). Where the focus was before it
    /// came in is where it goes back to when the element is gone or
    /// disabled, unless it went somewhere else meanwhile. The pointer is
    /// not kept out of the rest: that is for what the element is drawn on.
    /// A popup or a modal window needs none, being a surface of its own.
    pub fn focus_trap(self) -> Self {
        self.handler(|h| h.trap = true)
    }

    /// The pointer goes through the element to what is behind it, as if it
    /// were not there (what is in it still takes the pointer): for something
    /// drawn over what the user works with, a highlight or a badge.
    pub fn pass_through(self) -> Self {
        self.node(|n| n.interact.through = true)
    }

    /// Takes the keyboard focus when it is first shown.
    pub fn autofocus(self) -> Self {
        tree::with(|t| t.request_focus(self.id, Ask::Take));
        self
    }

    /// Called the moment a button of the mouse goes down on the element,
    /// before any gesture. Returning true takes the mouse: no gesture hears
    /// of the press, the element's `on_pointer_move` follows the mouse
    /// wherever it goes, the other buttons do nothing, and it is over with
    /// `on_pointer_up` or `on_pointer_cancel`, whichever comes. Returning
    /// false leaves the press to the rest, and neither is called.
    ///
    /// Elements are asked from the nearest up, as far as the first that
    /// does something with that button itself (a click, a drag, selecting
    /// text), which is asked too: what is in an element is not kept from
    /// its clicks by it, nor are its presses told to it. None is asked of
    /// the right or middle button while the left is doing something, nor
    /// of a finger, whose gestures are `on_click`, `on_long_press` and
    /// `on_drag`.
    pub fn on_pointer_down(self, f: impl Fn(&PointerButton) -> bool + 'static) -> Self {
        self.handler(|h| h.pointer_down.push(Rc::new(f)))
    }

    /// Called when the button whose press `on_pointer_down` took comes up.
    pub fn on_pointer_up(self, f: impl Fn(&PointerButton) + 'static) -> Self {
        self.handler(|h| h.pointer_up.push(Rc::new(f)))
    }

    /// Called instead of `on_pointer_up` when the mouse is taken away from
    /// what `on_pointer_down` began: the element was disabled, a modal
    /// dialog came up, or the compositor moves the window with it.
    pub fn on_pointer_cancel(self, f: impl Fn() + 'static) -> Self {
        self.handler(|h| h.pointer_cancel.push(Rc::new(f)))
    }

    /// Called when the wheel turns (or two fingers move on the touchpad)
    /// over the element, before anything scrolls: handlers are asked from
    /// the nearest element under the pointer up, and one that returns true
    /// takes it, so that nothing above scrolls (zooming with Ctrl held). The
    /// one that took a touchpad's moves is called once more when the fingers
    /// are lifted, with `stopped` and no way gone.
    pub fn on_wheel(self, f: impl Fn(&Wheel) -> bool + 'static) -> Self {
        self.handler(|h| h.wheel.push(Rc::new(f)))
    }

    /// Called when a finger is held on the element without moving for half
    /// a second; the touch is then not a tap. The mouse's left button held
    /// is not one (its right button is `on_right_click`).
    pub fn on_long_press(self, f: impl Fn(&LongPress) + 'static) -> Self {
        self.handler(|h| h.long_press.push(Rc::new(f)))
    }

    /// Called as the element is dragged (by the mouse, or a finger), from
    /// when the pointer moved far enough to be a drag until it is let go.
    /// The drag keeps the pointer wherever it goes. A mouse press on an
    /// element that does nothing but drag starts the drag at once.
    pub fn on_drag(self, f: impl Fn(&Drag) + 'static) -> Self {
        self.handler(|h| h.drag = Some((None, Rc::new(f))))
    }

    /// A drag that starts only if the pointer went sideways: a swipe in a
    /// list that scrolls up and down.
    pub fn on_drag_x(self, f: impl Fn(&Drag) + 'static) -> Self {
        self.handler(|h| h.drag = Some((Some(Axis::X), Rc::new(f))))
    }

    /// A drag that starts only if the pointer went up or down.
    pub fn on_drag_y(self, f: impl Fn(&Drag) + 'static) -> Self {
        self.handler(|h| h.drag = Some((Some(Axis::Y), Rc::new(f))))
    }

    /// Lets the element be dragged out of it, into other programs and
    /// other windows of this one: asked, when the mouse has moved far
    /// enough from where it pressed the element (or a finger has been held
    /// on it for half a second), what it gives (`Give`: the types it is
    /// offered as and their bytes, what may become of it, and what to do
    /// when it is over). From then on the compositor has the pointer and
    /// shows where it can go, and nothing more of it comes here until
    /// `Give::on_end`. `None` leaves the move to whatever else would take
    /// it (a drag or a text's selecting further out). A press that does not
    /// move still clicks. An `on_drag` of the same element goes first where
    /// it would start. It is asked in the scope the element was made in.
    pub fn on_drag_out(
        self,
        f: impl Fn(&crate::DragStart) -> Option<crate::Give> + 'static,
    ) -> Self {
        let scope = Scope::current();
        self.handler(|h| {
            h.drag_out = Some(Rc::new(move |s: &crate::DragStart| {
                scope.is_alive().then(|| scope.run(|| f(s))).flatten()
            }))
        })
    }

    /// Called as two fingers on the element scale, turn or move it, or a
    /// pinch on the touchpad does while the pointer is over it.
    pub fn on_pinch(self, f: impl Fn(&Pinch) + 'static) -> Self {
        self.handler(|h| h.pinch = Some(Rc::new(f)))
    }

    /// Called when something another program drags comes to the element:
    /// when it is asked about it (`on_drag_over`, which this comes just
    /// before) and was not at the move before, because the drag came over
    /// it or what is nearer and took it no longer does. Once a time, for
    /// what is begun on coming (a folder opened if it stays) and ended by
    /// `on_drag_leave`; an element with only these is asked too, and takes
    /// nothing. Whether it is where the drag would go is what
    /// `on_drag_over` answers.
    pub fn on_drag_enter(self, f: impl Fn(&crate::DragOver) + 'static) -> Self {
        self.handler(|h| h.drag_enter.push(Rc::new(f)))
    }

    /// Asked, each time something another program drags moves over the
    /// element, what it would take of it there: a type it is offered as
    /// and what may become of it (`Take`), or `None` to leave it to what
    /// the element is in. The nearest element under it, not disabled, that
    /// says is where it would go; the compositor shows the pointer by the
    /// answer and the program it comes from is told. It is asked often, so
    /// it only looks at what it is given. Several may be given, asked in
    /// order until one says.
    pub fn on_drag_over(
        self,
        f: impl Fn(&crate::DragOver) -> Option<crate::Take> + 'static,
    ) -> Self {
        self.handler(|h| h.drag_over.push(Rc::new(f)))
    }

    /// Called when a drag the element was asked about (`on_drag_over`) is
    /// no longer: it moved off it, something nearer took it, it left the
    /// window or was given up, or it was let go of (after `on_drop`), so
    /// that what `on_drag_enter` and `on_drag_over` showed (a highlight, a
    /// line where it would go) is put away, whether the element took it or
    /// not. It comes after `on_drag_enter` of what the drag came to.
    pub fn on_drag_leave(self, f: impl Fn() + 'static) -> Self {
        self.handler(|h| h.drag_leave.push(Rc::new(move |_: &()| f())))
    }

    /// Called with what was let go of over the element, where it said it
    /// would take it (`on_drag_over`): the type it took it as and the
    /// others it is offered as, read as wanted (`Offer::read`,
    /// `files`, `text`). It runs in the scope the element was made in, so
    /// a task it spawns to read goes when the element does.
    pub fn on_drop(self, f: impl Fn(&crate::DropOffer) + 'static) -> Self {
        let scope = Scope::current();
        self.handler(|h| {
            h.drop.push(Rc::new(move |d: &crate::DropOffer| {
                if scope.is_alive() {
                    scope.run(|| f(d))
                }
            }))
        })
    }

    /// Takes files dropped on the element and calls `f` with their paths
    /// once they are read: `on_drag_over` and `on_drop` for
    /// `Mime::URI_LIST`. Where this and `on_drop_text` are both given, the
    /// one given first is taken when both are offered. A highlight while it
    /// is over the element is `on_drag_enter` (where `Offered::has` it)
    /// and `on_drag_leave`.
    pub fn on_drop_files(
        self,
        f: impl Fn(&[std::path::PathBuf], &crate::DropOffer) + 'static,
    ) -> Self {
        let f = Rc::new(f);
        self.on_drag_over(|d| {
            d.has(&crate::Mime::URI_LIST)
                .then(|| crate::Take::new(crate::Mime::URI_LIST))
        })
        .on_drop(move |d| {
            if *d.mime() != crate::Mime::URI_LIST {
                return;
            }
            let (f, d) = (f.clone(), d.clone());
            crate::spawn_local(async move { f(&d.files().await, &d) }).detach();
        })
    }

    /// Takes text dropped on the element and calls `f` with it once it is
    /// read, by whichever name text is offered as (`Offered::text_mime`).
    pub fn on_drop_text(self, f: impl Fn(&str, &crate::DropOffer) + 'static) -> Self {
        let f = Rc::new(f);
        self.on_drag_over(|d| d.text_mime().map(crate::Take::new))
            .on_drop(move |d| {
                if !d.mime().is_text() {
                    return;
                }
                let (f, d) = (f.clone(), d.clone());
                crate::spawn_local(async move {
                    if let Some(s) = d.text().await {
                        f(&s, &d)
                    }
                })
                .detach();
            })
    }

    /// Shows `popup` next to this element while its signal is true
    /// (`Popup::menu`, `Popup::dropdown`).
    pub fn popup(self, popup: Popup) -> Self {
        self.show_popup(popup)
    }

    /// Text shown under the element when the mouse pointer has rested on
    /// it a moment, until it leaves or presses. It takes no input: the
    /// pointer goes through it. While the text is empty nothing shows, so
    /// that one element can have a tooltip only at times (a list that
    /// shows its names only when it is too narrow for them).
    pub fn tooltip(self, text: impl IntoValue<String>) -> Self {
        let text: Rc<dyn Fn() -> String> = match text.into_value() {
            Value::Static(s) => Rc::new(move || s.clone()),
            Value::Dynamic(f) => Rc::from(f),
        };
        // Whether the pointer has rested on it, and whether that shows.
        let rested = signal(false);
        let open = signal(false);
        {
            let text = text.clone();
            effect(move || {
                open.set_if_changed(rested.get() && !text().is_empty());
            });
        }
        let waiting: Rc<std::cell::RefCell<Option<crate::task::Task<()>>>> = Rc::default();
        self.on_hover(move |over| {
            if let Some(t) = waiting.borrow_mut().take() {
                t.cancel();
            }
            if over {
                *waiting.borrow_mut() = Some(crate::task::spawn_local(async move {
                    crate::task::sleep(TOOLTIP_DELAY).await;
                    rested.set(true);
                }));
            } else {
                rested.set(false);
            }
        })
        .show_popup(Popup::new(PopupKind::Tooltip, open, move || {
            let text = text.clone();
            crate::view::text(move || text())
                .padding(Edges::xy(8.0, 4.0))
                .max_w(360.0)
                .radius(from_theme(|t| t.radius_small))
                .font_size(from_theme(|t| t.text_small))
                .background(from_theme(|t| t.surface))
                .border(1.0, from_theme(|t| t.outline()))
                .color(from_theme(|t| t.text))
        }))
    }

    fn show_popup(self, popup: Popup) -> Self {
        let owner = self.id;
        let Popup {
            kind,
            open,
            content,
            placement,
            on_dismiss,
        } = popup;
        let on_dismiss: Rc<[tree::Handler]> = on_dismiss.into();
        // Made again only when `open` comes out otherwise, so that one set
        // to what it already is (true again by a click that asks for what
        // shows already) leaves the popup open rather than closing it and
        // opening another.
        let shown = memo(move || open.get());
        effect(move || {
            if !shown.get() {
                return;
            }
            let placed = signal(Placed::asked(placement));
            provide_context(PopupPlaced(placed));
            let root = untrack(&*content).into_id();
            crate::theme::follow_ink(root);
            let on_dismiss = on_dismiss.clone();
            tree::with(|t| {
                t.set_root(root);
                t.popups.push(OpenPopup {
                    root,
                    owner,
                    open,
                    kind,
                    placement,
                    on_dismiss,
                    placed,
                });
                t.mark(owner);
            });
            on_cleanup(move || {
                tree::with(|t| {
                    t.popups.retain(|p| p.root != root);
                    t.remove(root);
                    t.mark(owner);
                })
            });
        });
        self
    }

    // --- Size.

    /// Its width: pixels (a number), or a part of its parent's
    /// (`Length::Part`).
    pub fn w(self, w: impl IntoLength) -> Self {
        self.style_value(w.into_length(), |s, w| s.size.width = dim(w))
    }

    pub fn h(self, h: impl IntoLength) -> Self {
        self.style_value(h.into_length(), |s, h| s.size.height = dim(h))
    }

    pub fn size(self, w: impl IntoLength, h: impl IntoLength) -> Self {
        self.w(w).h(h)
    }

    /// As wide as its parent: `.w(part(1.0))`.
    pub fn w_full(self) -> Self {
        self.w(Length::Part(1.0))
    }

    pub fn h_full(self) -> Self {
        self.h(Length::Part(1.0))
    }

    pub fn min_w(self, w: impl IntoLength) -> Self {
        self.style_value(w.into_length(), |s, w| s.min_size.width = dim_auto(w))
    }

    pub fn min_h(self, h: impl IntoLength) -> Self {
        self.style_value(h.into_length(), |s, h| s.min_size.height = dim_auto(h))
    }

    pub fn max_w(self, w: impl IntoLength) -> Self {
        self.style_value(w.into_length(), |s, w| s.max_size.width = dim_auto(w))
    }

    pub fn max_h(self, h: impl IntoLength) -> Self {
        self.style_value(h.into_length(), |s, h| s.max_size.height = dim_auto(h))
    }

    /// Takes a share of the room left in its parent's direction, and no
    /// more: what it holds does not make it bigger (a list in it scrolls
    /// rather than pushing what is beside it out of the window).
    pub fn grow(self) -> Self {
        self.style(|s| {
            s.flex_grow = 1.0;
            s.flex_basis = len(0.0);
            s.min_size = Size {
                width: lpa(0.0),
                height: lpa(0.0),
            };
        })
    }

    /// Keeps its size rather than shrinking when its parent runs out of room.
    pub fn no_shrink(self) -> Self {
        self.style(|s| s.flex_shrink = 0.0)
    }

    // --- In a grid. Only a grid's children are placed by these; anywhere
    // else they do nothing.

    /// The column it starts in, counting from 0, rather than the next free
    /// cell.
    pub fn in_col(self, c: impl IntoValue<u16>) -> Self {
        self.style_value(c, |s, c| s.grid_column.start = grid_line(c))
    }

    /// The row it starts in, counting from 0.
    pub fn in_row(self, r: impl IntoValue<u16>) -> Self {
        self.style_value(r, |s, r| s.grid_row.start = grid_line(r))
    }

    /// The cell it starts in: `in_col` and `in_row` at once.
    pub fn cell(self, c: impl IntoValue<u16>, r: impl IntoValue<u16>) -> Self {
        self.in_col(c).in_row(r)
    }

    /// How many columns it takes, from where it starts.
    pub fn col_span(self, n: impl IntoValue<u16>) -> Self {
        self.style_value(n, |s, n| s.grid_column.end = GridPlacement::Span(n.max(1)))
    }

    /// How many rows it takes, from where it starts.
    pub fn row_span(self, n: impl IntoValue<u16>) -> Self {
        self.style_value(n, |s, n| s.grid_row.end = GridPlacement::Span(n.max(1)))
    }

    // --- Spacing.

    /// The room it keeps inside its border, on each side (`Edges`, or one
    /// number for all four): its children and its text are laid out within
    /// it. It sets all four sides whenever what it follows changes.
    pub fn padding(self, e: impl IntoValue<Edges>) -> Self {
        self.style_value(e, |s, e| {
            s.padding = taffy::Rect {
                left: lp(e.left),
                right: lp(e.right),
                top: lp(e.top),
                bottom: lp(e.bottom),
            }
        })
    }

    /// The room it keeps outside its border, between it and its siblings
    /// or its parent's padding, on each side; all four, as `padding`.
    pub fn margin(self, e: impl IntoValue<Edges>) -> Self {
        self.style_value(e, |s, e| {
            s.margin = taffy::Rect {
                left: lpa(e.left),
                right: lpa(e.right),
                top: lpa(e.top),
                bottom: lpa(e.bottom),
            }
        })
    }

    // --- Taken out of the flow.

    /// Placed by `top`, `right`, `bottom` and `left` against its parent
    /// rather than among its siblings, and drawn over them (and taking the
    /// pointer before them) wherever among them it was given; those taken
    /// out of the flow are over one another in the order they were given.
    pub fn absolute(self) -> Self {
        self.node(|n| n.paint.absolute = true)
            .style(|s| s.position = Position::Absolute)
    }

    /// How far its top is below its parent's, inside the parent's border,
    /// for one taken out of the flow: pixels, or a part of the parent's
    /// height. On one in the flow it moves it that far from where it is
    /// laid out, as `offset` does but laid out again.
    pub fn top(self, v: impl IntoLength) -> Self {
        self.style_value(v.into_length(), |s, v| s.inset.top = dim_auto(v))
    }

    pub fn right(self, v: impl IntoLength) -> Self {
        self.style_value(v.into_length(), |s, v| s.inset.right = dim_auto(v))
    }

    pub fn bottom(self, v: impl IntoLength) -> Self {
        self.style_value(v.into_length(), |s, v| s.inset.bottom = dim_auto(v))
    }

    pub fn left(self, v: impl IntoLength) -> Self {
        self.style_value(v.into_length(), |s, v| s.inset.left = dim_auto(v))
    }

    // --- Look.

    pub fn background(self, c: impl IntoValue<Color>) -> Self {
        self.look_value(c, |l, c| l.background = Some(Fill::Color(c)))
    }

    /// A gradient in place of the background color (`Gradient::linear`,
    /// `Gradient::radial`); whichever of the two is given last is the one.
    pub fn gradient(self, g: impl IntoValue<Gradient>) -> Self {
        self.look_value(g, |l, g| l.background = Some(Fill::Gradient(g)))
    }

    /// A border of `width` on every side, in `color`.
    pub fn border(self, width: impl IntoValue<f32>, color: impl IntoValue<Color>) -> Self {
        self.border_width(width)
            .look_value(color, |l, c| l.border_color = Some(Fill::Color(c)))
    }

    /// How wide the border is on every side, its color (or gradient) given
    /// apart: nothing is drawn until one is.
    pub fn border_width(self, width: impl IntoValue<f32>) -> Self {
        self.style_value(width, |s, width| {
            s.border = taffy::Rect {
                left: lp(width),
                right: lp(width),
                top: lp(width),
                bottom: lp(width),
            }
        })
    }

    /// A gradient in place of the border's color; whichever of the two is
    /// given last is the one. It lies over the whole box, as `gradient`
    /// does, so the same one given to both lines up.
    pub fn border_gradient(self, g: impl IntoValue<Gradient>) -> Self {
        self.look_value(g, |l, g| l.border_color = Some(Fill::Gradient(g)))
    }

    /// How round its corners are, all four the same.
    pub fn radius(self, r: impl IntoValue<f32>) -> Self {
        bind(self.id, r, |t, id, r| {
            t.update(id, |n| n.paint.radius = Corners::all(r))
        });
        self
    }

    /// How round each of its corners is (`Corners::top(12.0)`, or one
    /// given by name); it and `radius` set the same, so whichever is given
    /// last is the one.
    pub fn corners(self, c: impl IntoValue<Corners>) -> Self {
        bind(self.id, c, |t, id, c| t.update(id, |n| n.paint.radius = c));
        self
    }

    /// One shadow, outside the element or (`Shadow::inset`) inside it.
    pub fn shadow(self, s: impl IntoValue<Shadow>) -> Self {
        self.look_value(s, |l, s| l.shadows = Some(s.into()))
    }

    /// Several shadows (an array, a `Vec`, or a closure giving `Shadows`),
    /// the first drawn over the others, as CSS has it: outside ones under
    /// the background, inset ones over it and under the children. It and
    /// `shadow` set the same thing, so whichever is given last is the one.
    pub fn shadows(self, s: impl IntoValue<Shadows>) -> Self {
        self.look_value(s, |l, s| l.shadows = Some(s))
    }

    /// Makes its outline other than its rounded box: `f` is given the box
    /// (its corner at 0, 0, in logical pixels) and adds parts to it or
    /// cuts them out of it (`Shape::add`, `Shape::cut`, of a `Circle`,
    /// `RoundRect` or `Triangle`), in the order they are joined. Its
    /// background, border and shadow are those of the whole outline, and
    /// the pointer is over it only inside that.
    ///
    /// Layout knows nothing of it: what is added is drawn outside the box
    /// as a shadow is, taking no room, and what cuts the element off cuts
    /// that off too. Its children are still cut off (`clip`) by the
    /// rounded box alone, and an image is not shaped.
    ///
    /// `f` is run again when the box is another size and when a signal it
    /// read changes, after which the element is only painted again: a
    /// shape is animated by reading what `animate` gives.
    pub fn shape(self, f: impl Fn(Rect, &mut Shape) + 'static) -> Self {
        let id = self.id;
        let size = signal(None);
        tree::with(|t| t.update(id, |n| n.paint.shape = Some(Box::new(Outline::new(size)))));
        effect(move || {
            // Until it is laid out there is no box to shape.
            let Some((w, h)) = size.get() else {
                return;
            };
            let mut s = Shape::default();
            f(
                Rect {
                    x: 0.0,
                    y: 0.0,
                    w,
                    h,
                },
                &mut s,
            );
            tree::with(|t| t.set_shape(id, s.finish()));
        });
        self
    }

    /// Puts the element, and all in it, that far (to the right and down)
    /// from where it was laid out. Nothing is laid out again for it: what
    /// is beside it stays where it is and its parent is no bigger, so it
    /// may come over its siblings, and what it goes out of may cut it off.
    /// The pointer finds it where it shows.
    pub fn offset(self, x: impl IntoValue<f32>, y: impl IntoValue<f32>) -> Self {
        self.offset_x(x).offset_y(y)
    }

    pub fn offset_x(self, x: impl IntoValue<f32>) -> Self {
        bind(self.id, x, |t, id, x| {
            t.update(id, |n| n.paint.offset.0 = x)
        });
        self
    }

    pub fn offset_y(self, y: impl IntoValue<f32>) -> Self {
        bind(self.id, y, |t, id, y| {
            t.update(id, |n| n.paint.offset.1 = y)
        });
        self
    }

    /// Where it is, back to front, among its parent's children (those of
    /// fragments counted as the parent's): one with more is drawn over
    /// those with less, and takes the pointer before them, wherever among
    /// them it was given; 0 unless said, and those with the same are in
    /// the order they were given, those out of the flow (`absolute`) last.
    /// It is over nothing its parent is under. Tab goes on in the order
    /// they were given.
    pub fn z(self, z: impl IntoValue<i32>) -> Self {
        bind(self.id, z, |t, id, z| t.update(id, |n| n.paint.z = z));
        self
    }

    /// Multiplies the alpha of everything the element and its children
    /// draw. Children that overlap show through each other, since nothing
    /// is drawn apart and then blended as a whole.
    pub fn opacity(self, o: impl IntoValue<f32>) -> Self {
        self.look_value(o, |l, o| l.opacity = Some(o))
    }
}

/// What an element or a span that takes the pointer can be told: what a
/// click or the pointer coming over it does, and how it and the pointer
/// look meanwhile, and how it takes the focus. Over a span, the pointer is
/// over its text too, which takes what the span does not; a clickable span
/// is a stop for Tab as any element is (unless it is cut off altogether),
/// and of a look its color, lines, opacity, background and shadows show
/// on it, the last two on each stretch of a line its glyphs cover (a ring
/// while focused is an outside shadow with a spread).
impl<K: kind::Interactive> El<K> {
    /// Called when the element is clicked or tapped, or activated with
    /// Enter or Space while focused. Clickable elements can be focused with
    /// Tab. A press that moves too far, or is held long enough to be a long
    /// press, is not a click.
    pub fn on_click(self, f: impl Fn(&Click) + 'static) -> Self {
        self.node(|n| n.interact.on_click.push(Rc::new(f)))
    }

    /// Called when the element (or something in it that does not take it
    /// itself) is clicked with the right button, or the Menu key or
    /// Shift+F10 is pressed while it or something in it is focused: what
    /// opens a menu of its own.
    pub fn on_right_click(self, f: impl Fn(&Click) + 'static) -> Self {
        self.handler(|h| h.right_click.push(Rc::new(f)))
    }

    /// Called when the element is clicked with the middle button.
    pub fn on_middle_click(self, f: impl Fn(&Click) + 'static) -> Self {
        self.handler(|h| h.middle_click.push(Rc::new(f)))
    }

    /// Called as the mouse pointer moves over the element (or one of its
    /// children), pressed or not.
    pub fn on_pointer_move(self, f: impl Fn(&Pointer) + 'static) -> Self {
        self.handler(|h| h.pointer_move.push(Rc::new(f)))
    }

    /// Called with true when the mouse pointer comes over the element (or
    /// one of its children), and false when it leaves.
    pub fn on_hover(self, f: impl Fn(bool) + 'static) -> Self {
        self.handler(|h| h.hover.push(Rc::new(move |over: &bool| f(*over))))
    }

    /// The pointer's look over the element and what is under it (unless
    /// that says otherwise), and wherever the pointer goes while it drags
    /// the element (`on_drag`) or selects its text. Clickable elements show
    /// a hand, and inputs and selectable texts a text cursor, without being
    /// told.
    pub fn cursor(self, c: impl IntoValue<Cursor>) -> Self {
        // It moves nothing, but it is with a frame that the pointer is
        // given the look of what it is over.
        bind(self.id, c, |t, id, c| {
            t.repaint(id, |n| n.interact.cursor = Some(c))
        });
        self
    }

    /// How the element looks while the pointer is over it (or over one of
    /// its children). `f` is run again when a signal it reads changes.
    pub fn hover(self, f: impl Fn(Look) -> Look + 'static) -> Self {
        self.state_look(f, |s, look| s.hover = Some(look))
    }

    /// How the element looks while pressed. `f` is run again when a signal
    /// it reads changes.
    pub fn active(self, f: impl Fn(Look) -> Look + 'static) -> Self {
        self.state_look(f, |s, look| s.active = Some(look))
    }

    /// How the element looks while focused from the keyboard. `f` is run
    /// again when a signal it reads changes (a color `from_theme`). A
    /// clickable element not told has a ring round it then, in the theme's
    /// accent, unless it is an input or has an `interaction` to draw its
    /// states by; `.focused(|l| l)` has none.
    pub fn focused(self, f: impl Fn(Look) -> Look + 'static) -> Self {
        self.state_look(f, |s, look| s.focused = Some(look))
    }

    /// Tab stops at the element and a press on it focuses it, though it is
    /// not clickable: for something that only takes keys (a list moved
    /// through with the arrows). The same as `.focus(Focus::Tab)`.
    pub fn focusable(self) -> Self {
        self.focus(Focus::Tab)
    }

    /// How the element takes the keyboard's focus, where that is not what
    /// it would be by itself (`Focus`): `Focus::Press` for one Tab is to
    /// pass by, `Focus::Never` for one a press on which leaves the focus
    /// where it is.
    pub fn focus(self, how: Focus) -> Self {
        self.node(|n| n.interact.focus = Some(how))
    }
}

/// What an element or span can be told of the text in it, which what is
/// under it inherits.
impl<K: kind::Styled> El<K> {
    /// The color of text, inherited by children.
    pub fn color(self, c: impl IntoValue<Color>) -> Self {
        self.look_value(c, |l, c| l.color = Some(c))
    }

    /// A line under the text, in its color, inherited by children (false
    /// takes away one they would). Only painted when it changes.
    pub fn underline(self, on: impl IntoValue<bool>) -> Self {
        self.look_value(on, |l, on| l.underline = Some(on))
    }

    /// A line through the text, inherited as `underline` is.
    pub fn strikethrough(self, on: impl IntoValue<bool>) -> Self {
        self.look_value(on, |l, on| l.strikethrough = Some(on))
    }

    pub fn font_size(self, size: impl IntoValue<f32>) -> Self {
        self.font_value(size, |f, size| f.size = Some(size))
    }

    pub fn font_weight(self, weight: impl IntoValue<u16>) -> Self {
        self.font_value(weight, |f, weight| f.weight = Some(weight))
    }

    pub fn bold(self) -> Self {
        self.font_weight(700)
    }

    /// Set in the family's italic faces (or, if it has none, oblique ones).
    pub fn italic(self, on: impl IntoValue<bool>) -> Self {
        self.font_value(on, |f, on| f.italic = Some(on))
    }

    pub fn font_family(self, family: impl IntoValue<String>) -> Self {
        self.font_value(family, |f, family: String| f.family = Some(family.into()))
    }

    pub fn line_height(self, h: impl IntoValue<f32>) -> Self {
        self.font_value(h, |f, h| f.line_height = Some(h))
    }
}

/// What an element a program gives children can be told: the children,
/// and how they are laid out.
impl<K: Container> El<K> {
    /// Adds a child: an element, or anything that makes one (`View`).
    pub fn child(self, child: impl View) -> Self {
        let c = child.el().into_id();
        tree::with(|t| t.append(self.id, c));
        self
    }

    pub fn children<V: View>(self, children: impl IntoIterator<Item = V>) -> Self {
        children.into_iter().fold(self, El::child)
    }

    /// Room between children, both ways.
    pub fn gap(self, g: impl IntoValue<f32>) -> Self {
        self.style_value(g, |s, g| {
            s.gap = Size {
                width: lp(g),
                height: lp(g),
            }
        })
    }

    /// Room between children side by side (a grid's columns).
    pub fn gap_x(self, g: impl IntoValue<f32>) -> Self {
        self.style_value(g, |s, g| s.gap.width = lp(g))
    }

    /// Room between children one above another (a grid's rows).
    pub fn gap_y(self, g: impl IntoValue<f32>) -> Self {
        self.style_value(g, |s, g| s.gap.height = lp(g))
    }

    // --- A grid's columns and rows.

    /// How wide a grid's columns are, in order, and so how many there are.
    pub fn columns(self, tracks: impl IntoValue<Tracks>) -> Self {
        self.style_value(tracks, |s, t: Tracks| {
            s.grid_template_columns = t.components()
        })
    }

    /// How high a grid's first rows are, in order. Rows past them are as
    /// `auto_rows` says.
    pub fn rows(self, tracks: impl IntoValue<Tracks>) -> Self {
        self.style_value(tracks, |s, t: Tracks| s.grid_template_rows = t.components())
    }

    /// How high the rows of a grid are that `rows` does not say, those made
    /// as children need them; as high as what is in them unless told.
    pub fn auto_rows(self, track: impl IntoValue<Track>) -> Self {
        self.style_value(track, |s, t: Track| s.grid_auto_rows = vec![t.sizing()])
    }

    // --- Arranging children.

    /// Children that run out of room go on a new line.
    pub fn wrap(self) -> Self {
        self.style(|s| s.flex_wrap = FlexWrap::Wrap)
    }

    /// Children are centered across the element's direction.
    pub fn items_center(self) -> Self {
        self.style(|s| s.align_items = AlignItems::CENTER)
    }

    pub fn items_start(self) -> Self {
        self.style(|s| s.align_items = AlignItems::FLEX_START)
    }

    pub fn items_end(self) -> Self {
        self.style(|s| s.align_items = AlignItems::FLEX_END)
    }

    /// Children are centered along the element's direction.
    pub fn justify_center(self) -> Self {
        self.style(|s| s.justify_content = JustifyContent::CENTER)
    }

    pub fn justify_end(self) -> Self {
        self.style(|s| s.justify_content = JustifyContent::FLEX_END)
    }

    /// The room left goes between children.
    pub fn justify_between(self) -> Self {
        self.style(|s| s.justify_content = JustifyContent::SPACE_BETWEEN)
    }

    /// In a grid, children are centered across the width of their cells
    /// rather than as wide as them (`items_*` says the same of their height).
    pub fn justify_items_center(self) -> Self {
        self.style(|s| s.justify_items = AlignItems::CENTER)
    }

    pub fn justify_items_start(self) -> Self {
        self.style(|s| s.justify_items = AlignItems::START)
    }

    pub fn justify_items_end(self) -> Self {
        self.style(|s| s.justify_items = AlignItems::END)
    }

    /// Both ways centered; in a grid, each child in its cell.
    pub fn center(self) -> Self {
        self.items_center().justify_center().justify_items_center()
    }

    /// Children are cut off at the element's inner edge (rounded, if it has
    /// a radius). Only the nearest rounded clip is rounded: a rounded clip
    /// inside another cuts with its own corners alone.
    pub fn clip(self) -> Self {
        self.node(|n| n.paint.clips = true)
    }
}

impl El<kind::List> {
    /// Every row is this high, rather than as high as it comes out: rows
    /// are then not measured, and where one is is known without making
    /// those above it.
    pub fn row_height(self, h: f32) -> Self {
        self.list(|l| {
            l.heights.fixed = Some(h.max(1.0));
            l.heights.changed();
        })
    }

    /// How high a row not yet made is taken to be: the nearer it is to how
    /// high rows come out, the less the bar jumps as they are made.
    pub fn estimate(self, h: f32) -> Self {
        self.list(|l| {
            l.heights.estimate = h.max(1.0);
            l.heights.changed();
        })
    }

    /// At its end, the list stays there as rows come or grow; scrolled to
    /// within `within` logical pixels of its end, it goes to its end when
    /// rows come (a chat: one who scrolled up a little still sees what
    /// comes); scrolled further up, it stays where it is, for reading what
    /// came before. It begins at its
    /// end. 0 is not to stick (as a list is unless told).
    pub fn stick_to_end(self, within: f32) -> Self {
        let within = within.max(0.0);
        self.list(|l| {
            l.stick_to_end = within;
            l.anchor = (within > 0.0).then_some(crate::ui::list::Anchor::End);
        })
    }

    fn list(self, f: impl FnOnce(&mut ListNode)) -> Self {
        self.node(|n| {
            if let Kind::List(l) = &mut n.kind {
                f(l);
                l.settled = false;
            }
        })
    }
}

impl El<kind::Text> {
    /// Lets the user select the text, its spans' with it, with the mouse,
    /// copy what is selected with Ctrl+C, and drag it out: a press puts the
    /// selection's start there (with Shift, takes it to there), a drag
    /// selects up to where the pointer goes, a double press selects a word
    /// and a triple press all of it; Ctrl+A selects all of it, and dragging
    /// what is already selected drags it out. A press that does not move is
    /// still a click of what is under it (a span made a link, a row the
    /// text is in). A press focuses the text, though Tab passes it by, and
    /// the selection shows only while it is focused. A finger scrolls over
    /// it rather than selecting. When the text changes, what was selected
    /// is let go of.
    pub fn selectable(self) -> Self {
        bind(self.id, from_theme(|t| t.selection()), |t, id, c| {
            t.repaint(id, |n| {
                if let Kind::Text(tn) = &mut n.kind
                    && !tn.selection_told
                {
                    tn.selection_color = c;
                }
            })
        });
        self.node(|n| {
            if let Kind::Text(tn) = &mut n.kind {
                tn.select.get_or_insert_default();
            }
        })
    }

    /// What its selection is painted with (translucent, as it goes under
    /// the text): the theme's (`Theme::selection`) unless told.
    pub fn selection_color(self, c: impl IntoValue<Color>) -> Self {
        bind(self.id, c, |t, id, c| {
            t.repaint(id, |n| {
                if let Kind::Text(tn) = &mut n.kind {
                    tn.selection_color = c;
                    tn.selection_told = true;
                }
            })
        });
        self
    }

    /// A shadow under its glyphs: they again, moved, maybe blurred, and in
    /// a color of their own (`TextShadow`). Its spans have it too unless
    /// they say otherwise. A change of it is only painted.
    pub fn text_shadow(self, s: impl IntoValue<TextShadow>) -> Self {
        bind(self.id, s, |t, id, s| {
            t.set_text_shadows(id, Some(s.into()))
        });
        self
    }

    /// Several shadows under its glyphs (an array, a `Vec`, or a closure
    /// giving `TextShadows`), the first drawn over the others, as CSS has
    /// it. It and `text_shadow` set the same thing, so whichever is given
    /// last is the one.
    pub fn text_shadows(self, s: impl IntoValue<TextShadows>) -> Self {
        bind(self.id, s, |t, id, s| t.set_text_shadows(id, Some(s)));
        self
    }

    /// Puts a span after the text's own and its other spans.
    pub fn span(self, span: El<kind::Span>) -> Self {
        let c = span.into_id();
        tree::with(|t| t.append(self.id, c));
        self
    }

    pub fn spans(self, spans: impl IntoIterator<Item = El<kind::Span>>) -> Self {
        spans.into_iter().fold(self, Self::span)
    }

    fn text_layout(self, f: impl FnOnce(&mut TextOptions)) -> Self {
        tree::with(|t| {
            if let Some(n) = t.get_mut(self.id)
                && let Kind::Text(tn) = &mut n.kind
            {
                f(&mut tn.layout);
                tn.shaped = None;
            }
            t.relayout(self.id);
        });
        self
    }

    /// Text that stays on one line a paragraph, however long: wider than
    /// its box, it goes out of it (unless cut off with `ellipsis`).
    pub fn nowrap(self) -> Self {
        self.text_layout(|l| l.wrap = false)
    }

    /// Where its lines go across its box: the start of their writing (the
    /// default), the center, the end, or both sides. Its box is as wide as
    /// its widest line unless it is given more (`w_full`, `grow`, or as a
    /// child of a `col`, which stretches its children across).
    pub fn align(self, align: TextAlign) -> Self {
        self.text_layout(|l| l.align = align)
    }

    /// Cut off where it does not fit its box, with "…" at the start, in the
    /// middle or at the end of what shows; one line, unless `max_lines` says
    /// more. Its box may then be narrower than the text, down to the "…": in
    /// a `row` it gives way to what is beside it.
    pub fn ellipsis(self, at: Ellipsis) -> Self {
        self.text_layout(|l| l.ellipsis = Some(at))
    }

    /// At most `n` lines: what does not fit in them is cut off, with "…"
    /// at the end of the last unless `ellipsis` says where.
    pub fn max_lines(self, n: usize) -> Self {
        self.text_layout(|l| l.max_lines = Some(n.max(1)))
    }
}

impl El<kind::Span> {
    /// A shadow of its own under its glyphs, in place of its text's
    /// (`TextShadow::NONE` for none).
    pub fn text_shadow(self, s: impl IntoValue<TextShadow>) -> Self {
        bind(self.id, s, |t, id, s| {
            t.set_text_shadows(id, Some(s.into()))
        });
        self
    }

    /// Shadows of its own under its glyphs, in place of its text's
    /// (`TextShadows::NONE` for none), the first drawn over the others.
    pub fn text_shadows(self, s: impl IntoValue<TextShadows>) -> Self {
        bind(self.id, s, |t, id, s| t.set_text_shadows(id, Some(s)));
        self
    }
}

impl El<kind::Input> {
    /// Called with the edited text when an input is edited.
    pub fn on_change(self, f: impl Fn(String) + 'static) -> Self {
        self.input_node(|i| i.on_change.push(Rc::new(f)))
    }

    /// Called when Enter is pressed in a one-line input (Ctrl+Enter in a
    /// multiline one).
    pub fn on_submit(self, f: impl Fn() + 'static) -> Self {
        self.input_node(|i| i.on_submit.push(Rc::new(f)))
    }

    fn input_node(self, f: impl FnOnce(&mut InputNode)) -> Self {
        self.node(|n| f(n.input_mut().expect("an input")))
    }

    /// An input of several lines: Enter starts a new one, and long lines
    /// wrap. It grows with its text; put it in a `scroll` to bound it.
    pub fn multiline(self) -> Self {
        tree::with(|t| {
            if let Some(inp) = t.get_mut(self.id).and_then(|n| n.input_mut()) {
                inp.multiline = true;
                inp.shown = None;
                inp.value_shaped = None;
            }
            t.relayout(self.id);
        });
        self
    }

    /// A password: each character shown as a dot (the placeholder as it
    /// is), none of it copied or cut, a double click selecting all of it
    /// rather than a word, and the input method told it is one and given
    /// none of its text. It may follow a signal, for a button that shows
    /// the password.
    pub fn password(self, on: impl IntoValue<bool>) -> Self {
        bind(self.id, on, |t, id, on| {
            if let Some(inp) = t.get_mut(id).and_then(|n| n.input_mut())
                && inp.password != on
            {
                inp.password = on;
                inp.shown = None;
                inp.value_shaped = None;
                t.relayout(id);
            }
        });
        self
    }

    /// An input that can be focused, selected and copied from, but not
    /// edited (typing, pasting, cutting, undoing, the input method); it
    /// shows no cursor. It may follow a signal.
    pub fn read_only(self, on: impl IntoValue<bool>) -> Self {
        bind(self.id, on, |t, id, on| {
            t.repaint(id, |n| {
                if let Some(inp) = n.input_mut() {
                    inp.read_only = on;
                }
            })
        });
        self
    }

    /// At most `n` characters, as a person counts them (an emoji or a
    /// letter with its accents is one): what is typed, pasted or committed
    /// past that is left out. A value the program gives is shown whole,
    /// however long; it can be made shorter but not longer.
    pub fn max_length(self, n: usize) -> Self {
        self.input_node(|i| i.max_length = Some(n))
    }

    /// Where its lines go across its box, as `text`'s do.
    pub fn align(self, align: TextAlign) -> Self {
        tree::with(|t| {
            if let Some(inp) = t.get_mut(self.id).and_then(|n| n.input_mut()) {
                inp.align = align;
                inp.shown = None;
                inp.value_shaped = None;
            }
            t.relayout(self.id);
        });
        self
    }

    /// What its selection is painted with (translucent, as it goes under
    /// the text): the theme's (`Theme::selection`) unless told.
    pub fn selection_color(self, c: impl IntoValue<Color>) -> Self {
        bind(self.id, c, |t, id, c| {
            t.repaint(id, |n| {
                if let Some(inp) = n.input_mut() {
                    inp.selection = c;
                    inp.selection_told = true;
                }
            })
        });
        self
    }

    /// How its cursor looks — still, blinking or pulsing, its color and
    /// width, and whether it glides — in place of the theme's
    /// (`Theme::caret`). It may follow a signal.
    pub fn caret(self, c: impl IntoValue<Caret>) -> Self {
        bind(self.id, c, |t, id, c| set_caret(t, id, c, true));
        self
    }

    /// What an empty input shows, dimmed.
    pub fn placeholder(self, text: impl IntoValue<String>) -> Self {
        bind(self.id, text, |t, id, v| {
            if let Some(inp) = t.get_mut(id).and_then(|n| n.input_mut()) {
                inp.placeholder = v;
                inp.shown = None;
                t.relayout(id);
            }
        });
        self
    }
}

impl El<kind::Image> {
    /// An image shown whole, as big as fits in its box, centered.
    pub fn contain(self) -> Self {
        self.image_fit(ImageFit::Contain)
    }

    /// An image covering its whole box, centered, what is outside cut off.
    pub fn cover(self) -> Self {
        self.image_fit(ImageFit::Cover)
    }

    /// Scales the picture about its center without changing its box: one
    /// bigger than 1 draws past its edges unless `clip` cuts it off there,
    /// and a change is only painted.
    pub fn scale(self, factor: impl IntoValue<f32>) -> Self {
        bind(self.id, factor, Tree::set_image_scale);
        self
    }

    /// Turns the picture about its center (`Angle::deg`, clockwise) without
    /// changing its box; a change is only painted.
    pub fn rotate(self, angle: impl IntoValue<Angle>) -> Self {
        bind(self.id, angle, Tree::set_image_angle);
        self
    }

    /// Cuts a scaled or turned picture off at the element's inner edge
    /// (rounded, if it has a radius).
    pub fn clip(self) -> Self {
        self.node(|n| n.paint.clips = true)
    }

    /// An image painted in one color, as a symbolic icon is: its own
    /// colors are left out and only where it is opaque, and how much, is
    /// kept, so a white or black SVG (or PNG) shows in whatever color is
    /// given, and a change of that color is only painted, the image not
    /// drawn again.
    pub fn tint(self, color: impl IntoValue<Color>) -> Self {
        bind(self.id, color, |t, id, c| {
            t.repaint(id, |n| {
                if let Kind::Image(img) = &mut n.kind {
                    img.tint = Some(Tint::Color(c));
                }
            })
        });
        self
    }

    /// An image painted, as `tint` paints it, in the color text is
    /// painted in where it is (`color`, its own or what it is in, and
    /// what hover and press looks give), as a symbolic icon beside a
    /// label takes the label's color.
    pub fn symbolic(self) -> Self {
        self.node(|n| {
            if let Kind::Image(img) = &mut n.kind {
                img.tint = Some(Tint::Ink);
            }
        })
    }

    fn image_fit(self, fit: ImageFit) -> Self {
        self.node(|n| {
            if let Kind::Image(img) = &mut n.kind {
                img.fit = fit;
            }
        })
    }
}

impl<K: kind::Scrolls> El<K> {
    /// Called on a `scroll` or `list` when how far it is scrolled, or how
    /// far it can be, changes (and once when first laid out).
    pub fn on_scroll(self, f: impl Fn(&Scrolled) + 'static) -> Self {
        self.node(|n| {
            n.scroller_mut()
                .expect("a scrolled box")
                .on_scroll
                .push(Rc::new(f))
        })
    }

    /// When its bar shows: as it scrolls or the pointer moves over it,
    /// fading out a second after (`Scrollbar::Auto`, unless told), always
    /// while there is more than shows, or never. The mouse takes it while
    /// it shows.
    pub fn scrollbar(self, mode: impl IntoValue<Scrollbar>) -> Self {
        bind(self.id, mode, |t, id, mode| {
            t.repaint(id, |n| {
                if let Some(s) = n.scroller_mut() {
                    s.bar.mode = mode;
                }
            })
        });
        self
    }

    /// What its bar is painted with (its track takes a third or so of
    /// that): the theme's (`Theme::scrollbar`) unless told.
    pub fn scrollbar_color(self, c: impl IntoValue<Color>) -> Self {
        bind(self.id, c, |t, id, c| {
            t.repaint(id, |n| {
                if let Some(s) = n.scroller_mut() {
                    s.bar.color = Some(c);
                }
            })
        });
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::Curve;
    use crate::reactive::flush;

    fn texts(root: NodeId) -> Vec<String> {
        tree::with(|t| {
            let mut out = Vec::new();
            fn walk(t: &Tree, id: NodeId, out: &mut Vec<String>) {
                for c in t.visible_children(id) {
                    if let Kind::Text(tn) = &t.get(c).unwrap().kind {
                        out.push(tn.text.clone());
                    }
                    walk(t, c, out);
                }
            }
            walk(t, root, &mut out);
            out
        })
    }

    #[test]
    fn text_follows_a_signal() {
        let n = signal(1);
        let root = col()
            .child(text(move || format!("n = {}", n.get())))
            .into_id();
        assert_eq!(texts(root), ["n = 1"]);
        n.set(2);
        flush();
        assert_eq!(texts(root), ["n = 2"]);
    }

    #[test]
    fn presence_keeps_what_goes_out_until_it_is_out() {
        use std::time::{Duration, Instant};
        let step = |ms| {
            crate::anim::tick(Instant::now() + Duration::from_millis(ms));
            flush();
        };
        let on = signal(true);
        let seen = signal(None);
        let made = signal(0);
        let root = col()
            .child(presence(
                move || on.get(),
                (Curve::ms(100), Curve::Linear(Duration::from_millis(200))),
                move |p| {
                    seen.set(Some(p));
                    made.update(|n| *n += 1);
                    text("a")
                },
            ))
            .into_id();
        flush();
        let p = seen.get().unwrap();
        assert_eq!(texts(root), ["a"]);
        assert_eq!(
            (p.enter.get(), p.exit.get()),
            (1.0, 0.0),
            "there from the start"
        );

        on.set(false);
        flush();
        step(100);
        assert_eq!(texts(root), ["a"], "still there, going out");
        let half = p.exit.get();
        assert!(half > 0.3 && half < 0.7, "{half}");

        // Wanted again on the way: the same element, going back.
        on.set(true);
        flush();
        step(1000);
        assert_eq!((texts(root), made.get()), (vec!["a".to_string()], 1));
        assert_eq!(p.exit.get(), 0.0);

        on.set(false);
        flush();
        step(1000);
        assert!(texts(root).is_empty(), "out");
        assert!(!p.exit.is_alive(), "and its scope with it");
        assert!(!crate::anim::running());

        // Made anew, it comes in, on the other curve.
        on.set(true);
        flush();
        let p = seen.get().unwrap();
        assert_eq!((texts(root), made.get()), (vec!["a".to_string()], 2));
        assert_eq!((p.enter.get(), p.exit.get()), (0.0, 0.0));
        step(50);
        let mid = p.enter.get();
        assert!(mid > 0.5 && mid < 1.0, "eased out: {mid}");
        // Unwanted while coming in: both go on.
        on.set(false);
        flush();
        step(100);
        assert_eq!(p.enter.get(), 1.0);
        assert!(p.exit.get() > 0.0 && p.exit.get() < 1.0);
        assert_eq!(texts(root), ["a"]);
    }

    #[test]
    fn transition_is_one_animation_both_ways() {
        use std::time::{Duration, Instant};
        let step = |ms| {
            crate::anim::tick(Instant::now() + Duration::from_millis(ms));
            flush();
        };
        let linear = |ms| Curve::Linear(Duration::from_millis(ms));
        let on = signal(false);
        let seen = signal(None);
        let made = signal(0);
        let root = col()
            .child(transition(
                move || on.get(),
                (linear(100), linear(400)),
                move |t| {
                    seen.set(Some(t));
                    made.update(|n| *n += 1);
                    text("a")
                },
            ))
            .into_id();
        assert!(texts(root).is_empty());

        on.set(true);
        flush();
        let t = seen.get().unwrap();
        assert_eq!((texts(root), t.get()), (vec!["a".to_string()], 0.0));
        step(50);
        let up = t.get();
        assert!(up > 0.4 && up < 0.6, "{up}");

        // Turned round on the way: back from where it is, on the other curve.
        on.set(false);
        flush();
        step(100);
        let down = t.get();
        assert!(down > up * 0.6 && down < up, "{up} then {down}");
        assert_eq!(texts(root), ["a"]);

        on.set(true);
        flush();
        step(1000);
        assert_eq!((t.get(), made.get()), (1.0, 1), "the same element");

        on.set(false);
        flush();
        step(1000);
        assert!(texts(root).is_empty(), "out");
        assert!(!t.is_alive() && !crate::anim::running());
    }

    #[test]
    fn transition_at_one_for_what_was_there() {
        let seen = signal(None);
        let root = col()
            .child(transition(
                || true,
                Curve::SPRING,
                move |t| {
                    seen.set(Some(t));
                    text("a")
                },
            ))
            .into_id();
        assert_eq!(texts(root), ["a"]);
        assert_eq!(seen.get().unwrap().get(), 1.0);
        assert!(!crate::anim::running());
    }

    #[test]
    fn show_and_dynamic() {
        let on = signal(false);
        let label = signal("a".to_string());
        let root = col()
            .child(text("first"))
            .child(show(move || on.get(), move || text(label)))
            .child(text("last"))
            .into_id();
        assert_eq!(texts(root), ["first", "last"]);
        on.set(true);
        flush();
        assert_eq!(texts(root), ["first", "a", "last"]);
        label.set("b".into());
        flush();
        assert_eq!(
            texts(root),
            ["first", "b", "last"],
            "the text follows on its own"
        );
        on.set(false);
        flush();
        assert_eq!(texts(root), ["first", "last"]);
        tree::with(|t| {
            // first, last, and the fragment between them: nothing left over.
            assert_eq!(t.nodes.len(), 4);
            assert_eq!(
                t.taffy
                    .children(t.get(root).unwrap().link.taffy.unwrap())
                    .unwrap()
                    .len(),
                2
            );
        });
    }

    #[test]
    fn show_otherwise() {
        let on = signal(true);
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let root = col()
            .child(show(move || on.get(), || text("yes")).otherwise(move || {
                m.set(m.get() + 1);
                text("no")
            }))
            .into_id();
        assert_eq!(texts(root), ["yes"]);
        on.set(false);
        flush();
        assert_eq!(texts(root), ["no"]);
        on.set(false);
        flush();
        assert_eq!(made.get(), 1, "set again to the same, it is not made again");
        on.set(true);
        flush();
        assert_eq!(texts(root), ["yes"]);
    }

    #[test]
    fn choose_follows_only_its_key() {
        #[derive(Clone, Copy, PartialEq)]
        enum Mode {
            A,
            B,
        }
        let mode = signal(Mode::A);
        let other = signal(0);
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let root = col()
            .child(choose(
                move || mode.get(),
                move |mode| {
                    m.set(m.get() + 1);
                    // Read while making: not followed.
                    let n = other.get();
                    match mode {
                        Mode::A => text(format!("a{n}")).any(),
                        Mode::B => row().child(text(format!("b{n}"))).any(),
                    }
                },
            ))
            .into_id();
        assert_eq!(texts(root), ["a0"]);
        other.set(1);
        mode.set(Mode::A);
        flush();
        assert_eq!(made.get(), 1);
        mode.set(Mode::B);
        flush();
        assert_eq!(texts(root), ["b1"]);
        assert_eq!(made.get(), 2);
    }

    #[test]
    fn for_each_fallback() {
        let items = signal(Vec::<u32>::new());
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let root = col()
            .child(
                for_each(move || items.get(), |i| *i, |i| text(format!("{i}"))).fallback(
                    move || {
                        m.set(m.get() + 1);
                        text("none")
                    },
                ),
            )
            .into_id();
        assert_eq!(texts(root), ["none"]);
        items.set(vec![]);
        flush();
        assert_eq!(made.get(), 1, "kept while there are none");
        items.set(vec![1, 2]);
        flush();
        assert_eq!(texts(root), ["1", "2"]);
        items.set(vec![]);
        flush();
        assert_eq!(texts(root), ["none"]);
        assert_eq!(made.get(), 2);
        let before = tree::with(|t| t.nodes.len());
        items.set(vec![3]);
        flush();
        items.set(vec![]);
        flush();
        assert_eq!(tree::with(|t| t.nodes.len()), before, "nothing left over");
    }

    #[test]
    fn for_each_keeps_rows_by_key() {
        let items = signal(vec![1, 2, 3]);
        let made = Rc::new(std::cell::Cell::new(0));
        let m = made.clone();
        let root = col()
            .child(for_each(
                move || items.get(),
                |i| *i,
                move |i| {
                    m.set(m.get() + 1);
                    text(format!("{i}"))
                },
            ))
            .into_id();
        assert_eq!(texts(root), ["1", "2", "3"]);
        items.set(vec![3, 1, 4]);
        flush();
        assert_eq!(texts(root), ["3", "1", "4"]);
        assert_eq!(made.get(), 4, "only 4 was made");
        items.set(vec![]);
        flush();
        assert!(texts(root).is_empty());
    }

    #[test]
    fn a_row_whose_item_is_gone_does_not_run() {
        let items = signal(vec![1, 2]);
        let names = signal(HashMap::from([(1, "a"), (2, "b")]));
        let seen = Rc::new(RefCell::new(Vec::new()));
        let s = seen.clone();
        let root = col()
            .child(for_each(
                move || items.get(),
                |i| *i,
                move |k| {
                    let seen = s.clone();
                    text(move || {
                        let name = names.with(|n| n.get(&k).copied());
                        seen.borrow_mut().push((k, name));
                        name.unwrap_or("?").to_string()
                    })
                },
            ))
            .into_id();
        seen.borrow_mut().clear();
        // The names are told first, but the rows are taken away before.
        names.update(|n| {
            n.remove(&2);
        });
        items.set(vec![1]);
        flush();
        assert_eq!(*seen.borrow(), [(1, Some("a"))]);
        assert_eq!(texts(root), ["a"]);
    }

    #[test]
    fn an_element_dropped_without_a_place_is_removed() {
        let before = tree::with(|t| t.nodes.len());
        drop(col().child(text("x")));
        assert_eq!(tree::with(|t| t.nodes.len()), before);
    }

    #[test]
    fn disposing_the_scope_stops_the_effects() {
        let c = signal(Color::BLACK);
        let scope = Scope::new();
        let id = scope.run(|| row().background(c).into_id());
        scope.dispose();
        c.set(Color::WHITE);
        flush();
        let bg = tree::with(|t| t.get(id).unwrap().paint.look.background.clone());
        assert_eq!(bg, Some(Fill::Color(Color::BLACK)));
    }
}
