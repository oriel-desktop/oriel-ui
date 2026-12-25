//! A small UI library for Wayland, in Rust and for Rust.
//!
//! State is signals: `Copy` handles to values the thread's runtime keeps,
//! which closures capture freely. A view is a function that runs once and
//! makes a tree of elements; what is to change is given as a signal or a
//! closure that reads them, and only what follows a signal changes when it
//! does. The tree is kept, laid out by Taffy (again only where something
//! changed) and drawn by one Vulkan pipeline in one draw.
//!
//! ```no_run
//! use oriel_ui::*;
//!
//! fn counter() -> El<kind::Div> {
//!     let n = signal(0);
//!     col().padding(16.0).gap(8.0)
//!         .child(text(move || format!("{}", n.get())).font_size(24.0))
//!         .child(row().padding(8.0).background(Color::hex(0x3366cc)).radius(6.0)
//!             .on_click(move |_| n.update(|n| *n += 1))
//!             .child(text("+1").color(Color::WHITE)))
//! }
//!
//! App::new().window(Window::new("Counter"), counter).run().unwrap();
//! ```
//!
//! What it does not draw, on purpose: anything that has to be drawn apart and
//! blended in afterwards (background blur, filters, blend modes, masks, group
//! opacity). Opacity is multiplied into each thing drawn, and only the
//! nearest rounded clip is rounded.

mod anim;
mod app;
mod canvas;
mod clipboard;
mod counts;
mod decor;
mod dispatch;
mod dmabuf;
mod dnd;
mod edit;
mod error;
mod focus;
mod geom;
mod gpu;
mod grid;
mod image;
mod input;
mod offscreen;
pub mod reactive;
mod session;
mod shape;
mod style;
mod task;
mod text;
mod theme;
mod time;
mod tree;
mod ui;
mod view;
pub mod wayland;

pub use anim::{Animated, Curve, IntoCurves, animate, animate_by, clock};
pub use app::{App, Window, WindowRef, WindowState, current_window, open_window, outputs, quit};
pub use canvas::{Canvas, ImagePaint, TextPaint};
pub use clipboard::{clipboard, set_clipboard};
pub use dispatch::{Remote, UiDispatcher, background};
pub use dmabuf::{
    ARGB8888, Dmabuf, DmabufFormat, DmabufImage, GpuInfo, Plane, XRGB8888, alloc_dmabuf, gpu,
    import_dmabuf,
};
pub use dnd::{
    Action, Actions, Content, DragEnd, DragOver, DragStart, DropOffer, Give, Mime, Offer, Offered, Read,
    Take, file_paths, uri_list,
};
pub use edit::{Preedit, surrounding};
pub use error::{Error, Result};
pub use focus::{Focus, FocusGroup};
pub use geom::{Corners, Edges, Length, Rect, Vec2};
pub use grid::{Track, Tracks};
pub use image::{ExternalTexture, Image};
pub use input::{Cursor, Edge, ImeContext, ImeEdit, Mods, Surrounding, TextClient};
pub use oriel_ui_palette as palette;
pub use offscreen::{Offscreen, Picture, Shot};
pub use reactive::{
    Memo, Scope, Signal, effect, memo, on_cleanup, provide_context, signal, untrack, use_context,
};
pub use session::Session;
pub use shape::{Angle, Circle, Part, RoundRect, Shape, Triangle};
pub use style::{
    Caret, CaretMotion, Color, Ellipsis, Font, Gradient, Look, Shadow, Shadows, Stop, TextAlign,
    TextShadow, TextShadows,
};
pub use task::{
    Elapsed, Interval, NextFrame, Sleep, Task, TaskError, Timeout, Unblock, Until, interval,
    next_frame, sleep, sleep_until, spawn_local, timeout, unblock, until,
};
pub use text::{
    Affinity, CaretMetrics, InkRect, InlineBox, LineMetrics, Motion, OBJECT_REPLACEMENT,
    PlacedInlineBox, TextBuffer, TextOptions, TextRun, register_font,
};
pub use theme::{Theme, from_theme, theme, with_theme};
pub use ui::{
    Button, Click, Device, Drag, Interaction, Key, LongPress, Phase, Pinch, Pointer, PointerButton,
    Scrollbar, Scrolled, Wheel,
};
pub use view::spacing;
pub use view::{
    El, ForEach, IntoChildren, IntoLength, IntoValue, Items, NodeRef, PartOf, Placed, Placement,
    Popup, Presence, Show, Shown, Side, Value, View, canvas, choose, col, div, dynamic, for_each,
    grid, image, input, kind, list, part, popup_placed, presence, row, scroll, scroll_x, show,
    span, text, transition,
};
pub use wayland::Output;
pub use xkbcommon::xkb::Keysym;
