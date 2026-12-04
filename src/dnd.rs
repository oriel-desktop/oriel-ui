//! What another program drags over the app and drops, as the program sees
//! it: the types it is offered as (`Mime`), what may become of it
//! (`Action`), what an element answers while it is over it (`Take`, from
//! `El::on_drag_over`), and what was dropped (`DropOffer`, given to
//! `El::on_drop`), read as any of its types when the program wants.
//!
//! The other way, what the user drags out of the app: an element says what
//! it gives when a drag begins on it (`Give`, from `El::on_drag_out`, which
//! is asked with a `DragStart`), and is told what became of it (`DragEnd`).
//!
//! What is dragged from the app back into it may carry values as they are
//! (`Content::value`), which what it is over sees at once
//! (`Offered::value`) with nothing written or read: the drag still goes
//! by the compositor, so that it may cross the app's windows and popups
//! and show its picture anywhere, but it is offered as a type of this
//! process's own (`Mime::here`), and an offer of that type that comes
//! while this process is giving one is that one, since a seat drags one
//! thing at a time.
//!
//! Nothing here knows of Wayland: what was offered comes from a `Source`,
//! which `wayland/dnd.rs` makes of a `wl_data_offer` and tests make up, and
//! a `Give` is handed to whatever shows the surface, which asks it for its
//! types and their bytes and ends it. What it offers (`Content`) and what
//! is read (`Offer`) are the clipboard's too (`clipboard.rs`).

use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::future::Future;
use std::ops::Deref;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::sync::{Arc, OnceLock};
use std::task::{Context, Poll, Waker};

use crate::geom::{Rect, Vec2};
use crate::reactive::Scope;
use crate::tree::NodeId;
use crate::ui::Device;
use crate::view::View;

/// A type what is dragged is offered as, such as `text/uri-list` or
/// `image/png`, as the programs name them to each other.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Mime(Cow<'static, str>);

/// The names text is offered as, the best first: the usual one, and what
/// older programs and X11's offer.
pub(crate) const TEXT_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "text/plain",
    "UTF8_STRING",
    "STRING",
    "TEXT",
];

impl Mime {
    /// Files and folders, as a file manager drags them: their addresses,
    /// one a line (`DropOffer::files` reads them as paths).
    pub const URI_LIST: Mime = Mime(Cow::Borrowed("text/uri-list"));
    /// Text in UTF-8. What offers text may name it otherwise too
    /// (`Offered::text_mime` finds the best one there is).
    pub const TEXT: Mime = Mime(Cow::Borrowed("text/plain;charset=utf-8"));
    pub const HTML: Mime = Mime(Cow::Borrowed("text/html"));
    pub const PNG: Mime = Mime(Cow::Borrowed("image/png"));

    pub fn new(name: impl Into<String>) -> Self {
        Mime(Cow::Owned(name.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The type what is dragged within this process is offered as when it
    /// carries values (`Content::value`): one of the process's own, which no
    /// other program reads anything from, and which another program's
    /// offer never has. `Take::value` takes it.
    pub fn here() -> Mime {
        static HERE: OnceLock<Mime> = OnceLock::new();
        HERE.get_or_init(|| {
            Mime::new(format!(
                "application/x-oriel-ui-value;pid={}",
                std::process::id()
            ))
        })
        .clone()
    }

    /// Whether it is one of the names plain text goes by.
    pub fn is_text(&self) -> bool {
        TEXT_TYPES.contains(&self.as_str())
    }

    /// Whether it is a picture's (`image/…`).
    pub fn is_image(&self) -> bool {
        self.0.starts_with("image/")
    }
}

impl From<&str> for Mime {
    fn from(s: &str) -> Self {
        Mime::new(s)
    }
}

impl From<String> for Mime {
    fn from(s: String) -> Self {
        Mime::new(s)
    }
}

impl std::fmt::Display for Mime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// What becomes of what is dropped: copied, moved (the program it comes
/// from deletes it once it has been taken), or the user asked which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Copy,
    Move,
    Ask,
}

/// Some of the actions, joined with `|`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Actions(u8);

impl Actions {
    pub const NONE: Actions = Actions(0);
    pub const COPY: Actions = Actions(1);
    pub const MOVE: Actions = Actions(2);
    pub const ASK: Actions = Actions(4);

    pub fn has(self, a: Action) -> bool {
        self.0 & Actions::from(a).0 != 0
    }
}

impl From<Action> for Actions {
    fn from(a: Action) -> Self {
        match a {
            Action::Copy => Actions::COPY,
            Action::Move => Actions::MOVE,
            Action::Ask => Actions::ASK,
        }
    }
}

impl std::ops::BitOr for Actions {
    type Output = Actions;
    fn bitor(self, o: Actions) -> Actions {
        Actions(self.0 | o.0)
    }
}

/// What an element would take of a drag where it is (`El::on_drag_over`):
/// one type of those offered, and the actions it allows, one of them
/// preferred. The compositor shows by it whether it can be let go of
/// there and as what, and the program it comes from is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Take {
    pub mime: Mime,
    pub actions: Actions,
    pub preferred: Action,
}

impl Take {
    /// Taken as `mime`, copied, or moved if the program it comes from lets
    /// it only be moved.
    pub fn new(mime: impl Into<Mime>) -> Self {
        Take {
            mime: mime.into(),
            actions: Actions::COPY | Actions::MOVE,
            preferred: Action::Copy,
        }
    }

    /// `a` rather than copying, where the program it comes from allows it;
    /// copying is still allowed.
    pub fn prefer(mut self, a: Action) -> Self {
        self.actions = self.actions | a.into();
        self.preferred = a;
        self
    }

    /// Taken as the values it carries (`Mime::here`), when it comes from
    /// this process; copied, as `new` is.
    pub fn value() -> Self {
        Take::new(Mime::here())
    }

    /// Only `a`: what does not allow it cannot be let go of here.
    pub fn only(mut self, a: Action) -> Self {
        self.actions = a.into();
        self.preferred = a;
        self
    }
}

/// A drag over an element, as `El::on_drag_over` is asked about it each
/// time it moves.
#[derive(Debug, Clone)]
pub struct DragOver {
    pub(crate) offered: Offered,
    /// What the program it comes from allows to become of it.
    pub actions: Actions,
    /// Where it is in the window, and in the element.
    pub pos: Vec2,
    pub local: Vec2,
    /// Where the element is in the window.
    pub bounds: Rect,
}

/// It is looked at as what it is offered as, and read only once dropped.
impl Deref for DragOver {
    type Target = Offered;
    fn deref(&self) -> &Offered {
        &self.offered
    }
}

pub(crate) fn best_text(types: &[Mime]) -> Option<Mime> {
    TEXT_TYPES
        .iter()
        .find(|t| types.iter().any(|m| m.as_str() == **t))
        .map(|t| Mime::new(*t))
}

/// A drag beginning on an element, as `El::on_drag_out` is asked about it:
/// the pointer went down at `start` and has moved far enough to drag (or a
/// finger was held there).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DragStart {
    /// Where it was pressed, and where it is now, in the window.
    pub start: Vec2,
    pub pos: Vec2,
    /// Where it is in the element.
    pub local: Vec2,
    /// Where the element is in the window.
    pub bounds: Rect,
    pub device: Device,
}

/// What became of what was dragged out of the app (`Give::on_end`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DragEnd {
    /// It was let go of over something that took it and has read it, as
    /// this (`Copy` or `Move`, never `Ask`: the user has chosen by then).
    /// Moved, it is for the program to take away where it was.
    Dropped(Action),
    /// Nothing took it, the user gave it up, or it could not be dragged.
    Cancelled,
}

/// The values what this process gives carries (`Content::value`), at most one
/// of each type, shared by the `Content` and what it is offered to.
#[derive(Clone, Default)]
pub(crate) struct Values(Rc<[Rc<dyn Any>]>);

impl Values {
    fn get<T: 'static>(&self) -> Option<Rc<T>> {
        self.0.iter().find_map(|v| v.clone().downcast::<T>().ok())
    }
}

impl std::fmt::Debug for Values {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Values({})", self.0.len())
    }
}

/// What a type of a `Content` is: bytes there already, or made when asked for.
#[derive(Clone)]
enum Given {
    Ready(Arc<[u8]>),
    Made(Rc<dyn Fn() -> Vec<u8>>),
}

/// What the program gives others, put on the clipboard (`set_clipboard`) or
/// dragged out (`Give`): the types it is offered as, the best first, each
/// with its bytes or with what makes them when a program asks for that
/// type. A type given again replaces what it was. It may carry values for
/// the app itself, which are not bytes (`value`).
#[derive(Default)]
pub struct Content {
    items: Vec<(Mime, Given)>,
    values: Vec<Rc<dyn Any>>,
}

impl Content {
    /// Nothing yet.
    pub fn new() -> Self {
        Content::default()
    }

    fn put(mut self, mime: Mime, data: Given) -> Self {
        match self.items.iter_mut().find(|(m, _)| *m == mime) {
            Some(item) => item.1 = data,
            None => self.items.push((mime, data)),
        }
        self
    }

    /// Offered as `mime` too, with these bytes.
    pub fn bytes(self, mime: impl Into<Mime>, data: impl Into<Arc<[u8]>>) -> Self {
        self.put(mime.into(), Given::Ready(data.into()))
    }

    /// Offered as `mime` too, with what `make` returns when a program asks
    /// for it: for what costs something to make (a picture encoded), which
    /// most never need. It is called on the UI thread, in the scope
    /// this was said in, each time it is asked for, and gives nothing once
    /// that is gone.
    pub fn with(self, mime: impl Into<Mime>, make: impl Fn() -> Vec<u8> + 'static) -> Self {
        let scope = Scope::current();
        let make = move || {
            if scope.is_alive() {
                scope.run(&make)
            } else {
                Vec::new()
            }
        };
        self.put(mime.into(), Given::Made(Rc::new(make)))
    }

    /// Offered as text, by every name text goes by.
    pub fn text(mut self, text: impl Into<String>) -> Self {
        let data: Arc<[u8]> = text.into().into_bytes().into();
        for t in TEXT_TYPES {
            self = self.put(Mime::new(*t), Given::Ready(data.clone()));
        }
        self
    }

    /// Offered as files (`Mime::URI_LIST`), as a file manager drags them,
    /// and as their paths as text, one a line, for what takes only text (a
    /// terminal); `text` after this gives another text.
    pub fn files<P: AsRef<Path>>(self, paths: impl IntoIterator<Item = P>) -> Self {
        let paths: Vec<P> = paths.into_iter().collect();
        let mut plain = Vec::new();
        for p in &paths {
            if !plain.is_empty() {
                plain.push(b'\n');
            }
            plain.extend_from_slice(p.as_ref().as_os_str().as_bytes());
        }
        self.bytes(Mime::URI_LIST, uri_list(&paths))
            .text(String::from_utf8_lossy(&plain))
    }

    /// Carries `value` as it is, for where it is pasted or let go of in this
    /// process (`Offered::value`, `Take::value`): nothing is written or
    /// read, and it is there to look at at once. Other programs do not see
    /// it; give it as bytes too (`text`, `files`…) for them. A value of a
    /// type given again replaces the one before.
    pub fn value<T: 'static>(mut self, value: T) -> Self {
        self.values.retain(|v| !v.is::<T>());
        self.values.push(Rc::new(value));
        self
    }

    /// The types it is offered as, the best first, and last the type of
    /// this process's own when it carries values (`Mime::here`).
    pub(crate) fn types(&self) -> Vec<Mime> {
        let mut types: Vec<Mime> = self.items.iter().map(|(m, _)| m.clone()).collect();
        if !self.values.is_empty() {
            types.push(Mime::here());
        }
        types
    }

    /// The values it carries, if any, for an offer of it that comes back.
    pub(crate) fn values(&self) -> Option<Values> {
        (!self.values.is_empty()).then(|| Values(self.values.iter().cloned().collect()))
    }

    /// The text it is offered as, if it is.
    pub(crate) fn as_text(&self) -> Option<String> {
        let data = self.data(&best_text(&self.types())?)?;
        Some(String::from_utf8_lossy(&data).into_owned())
    }

    /// Its bytes as `mime`, made now if they are made when asked for;
    /// `None` if it is not offered so.
    pub(crate) fn data(&self, mime: &Mime) -> Option<Arc<[u8]>> {
        let (_, given) = self.items.iter().find(|(m, _)| m == mime)?;
        Some(match given {
            Given::Ready(d) => d.clone(),
            Given::Made(make) => make().into(),
        })
    }
}

/// What is only text.
impl From<&str> for Content {
    fn from(text: &str) -> Self {
        Content::new().text(text)
    }
}

impl From<String> for Content {
    fn from(text: String) -> Self {
        Content::new().text(text)
    }
}

impl std::fmt::Debug for Content {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Content").field(&self.types()).finish()
    }
}

type Ended = Box<dyn FnOnce(DragEnd)>;

/// Makes the picture a drag is shown by: its root, in a scope of its own.
type Icon = Box<dyn FnOnce() -> Option<(Scope, NodeId)>>;

/// What an element gives when it is dragged out of the app
/// (`El::on_drag_out`): a `Content`, what may become of it (copied, unless
/// told otherwise), and what to do when it is over. It may have a picture
/// that follows the pointer while it is dragged (`icon`).
pub struct Give {
    pub(crate) content: Content,
    actions: Actions,
    ended: Vec<Ended>,
    icon: Option<Icon>,
    icon_at: Vec2,
}

impl Give {
    /// `content`, text or a `Content`, to be copied. What it carries
    /// (`Content::value`) is there to look at while it is dragged, not only
    /// once dropped, and what is let go of is the receiver's to do: told
    /// `Dropped(Move)` after the receiver's `on_drop`, the giver only puts
    /// away what it showed for the drag; and since `on_end` is not called
    /// once the scope it was said in is gone (a row the drop moved, made
    /// again elsewhere), what both can reach is best put away by the
    /// receiver too.
    pub fn new(content: impl Into<Content>) -> Self {
        Give {
            content: content.into(),
            actions: Actions::COPY,
            ended: Vec::new(),
            icon: None,
            icon_at: Vec2::ZERO,
        }
    }

    /// What may become of it: `Actions::COPY | Actions::MOVE` lets what
    /// takes it (or the user, with a key held) have it moved, which
    /// `on_end` then tells.
    pub fn actions(mut self, actions: Actions) -> Self {
        self.actions = actions;
        self
    }

    /// Called once when the drag is over, with what became of it, in the
    /// scope this was said in (and not at all once that is gone).
    pub fn on_end(mut self, f: impl FnOnce(DragEnd) + 'static) -> Self {
        let scope = Scope::current();
        self.ended.push(Box::new(move |end| {
            if scope.is_alive() {
                scope.run(|| f(end))
            }
        }));
        self
    }

    /// A picture that follows the pointer while it is dragged: a view,
    /// made when the drag begins in a scope of its own inside the one this
    /// was said in, shown by the compositor in a surface as big as it comes
    /// out (with the room its shadows need), and gone with the drag. It
    /// may follow signals, but stays the size it began at. Without one the
    /// compositor shows only its pointer.
    pub fn icon<V: View>(mut self, view: impl FnOnce() -> V + 'static) -> Self {
        let outer = Scope::current();
        self.icon = Some(Box::new(move || {
            outer.is_alive().then(|| {
                outer.run(|| {
                    let scope = Scope::new();
                    let root = scope.run(|| {
                        let root = view().el().into_id();
                        crate::theme::follow_ink(root);
                        root
                    });
                    (scope, root)
                })
            })
        }));
        self
    }

    /// Where in its picture the pointer holds it, from the picture's top
    /// left corner (which is where it holds it untold): where in the
    /// element it was pressed, `start - bounds.origin()` of the
    /// `DragStart`, for a picture of the element itself.
    pub fn icon_at(mut self, x: f32, y: f32) -> Self {
        self.icon_at = Vec2::new(x, y);
        self
    }

    /// Makes its picture, if it has one: the scope it is in, its root, and
    /// where the pointer holds it. Whoever takes it disposes of them.
    pub(crate) fn take_icon(&mut self) -> Option<(Scope, NodeId, Vec2)> {
        let (scope, root) = self.icon.take()?()?;
        Some((scope, root, self.icon_at))
    }

    /// What it lets become of it.
    pub(crate) fn allowed(&self) -> Actions {
        self.actions
    }

    /// The drag is over: tells what `on_end` gave, the first time only.
    pub(crate) fn end(&mut self, end: DragEnd) {
        for f in std::mem::take(&mut self.ended) {
            f(end);
        }
    }
}

impl Drop for Give {
    /// One that nothing dragged, or whose drag nothing told the end of,
    /// was given up.
    fn drop(&mut self) {
        self.end(DragEnd::Cancelled);
    }
}

impl std::fmt::Debug for Give {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Give")
            .field("types", &self.content.types())
            .field("actions", &self.actions)
            .finish()
    }
}

/// A path's bytes as an address has them: all but letters, digits and
/// `-._~/` as `%XX`.
fn escape(path: &[u8], out: &mut Vec<u8>) {
    for &b in path {
        if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) {
            out.push(b);
        } else {
            out.extend_from_slice(format!("%{b:02X}").as_bytes());
        }
    }
}

/// What waits for something to be read (`Read`), as whoever reads it has
/// it. What is being read keeps the offer from being done with.
pub(crate) struct Done {
    slot: Weak<RefCell<ReadSlot>>,
    keep: Rc<dyn Source>,
}

impl Done {
    /// Whether it still waits: once its `Read` was dropped nothing does,
    /// and what reads it can stop.
    pub fn wanted(&self) -> bool {
        self.slot.strong_count() > 0
    }

    /// Gives it all of what was read, or tells it that it could not be.
    pub fn give(self, data: Option<Vec<u8>>) {
        let waker = self.slot.upgrade().and_then(|slot| {
            let mut s = slot.borrow_mut();
            s.data = Some(data);
            s.waker.take()
        });
        // The offer is done with before anything is told of it.
        drop(self.keep);
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// Where what is offered comes from: a `wl_data_offer`, or one a test
/// made up. `read` starts reading a type and calls `done` with all of it
/// (`None` if it could not be read) on the UI thread, inside the call where
/// it is there already; `done` only wakes what waits for it, and dropped
/// once it is not `wanted`, stops the reading. `finish` says
/// the drop is done with, `chosen` being what the user chose where the
/// action was `Ask`; it is called once, when the last `DropOffer` goes,
/// and what is still being read keeps one. What is on the clipboard is
/// only ever copied, and only says how it is read.
pub(crate) trait Source {
    fn read(&self, mime: &Mime, done: Done);
    /// What the program it comes from allows now.
    fn actions(&self) -> Actions {
        Actions::COPY
    }
    /// The action the compositor chose, as it said last.
    fn action(&self) -> Action {
        Action::Copy
    }
    fn finish(&self, _chosen: Option<Action>) {}
}

/// What something is offered as, a drag or what is on the clipboard: its
/// types and, when it comes from this process, the values it carries.
#[derive(Debug, Clone)]
pub struct Offered {
    types: Rc<[Mime]>,
    /// What it carries, when it is what this process gives.
    here: Option<Values>,
}

impl Offered {
    /// Every type it is offered as, as the program it comes from listed them.
    pub fn types(&self) -> &[Mime] {
        &self.types
    }

    pub fn has(&self, mime: &Mime) -> bool {
        self.types.contains(mime)
    }

    /// The best of the names text is offered as here, if it is.
    pub fn text_mime(&self) -> Option<Mime> {
        best_text(&self.types)
    }

    /// The first picture type offered (`image/…`).
    pub fn image_mime(&self) -> Option<Mime> {
        self.types.iter().find(|m| m.is_image()).cloned()
    }

    /// Whether it comes from this process and carries values
    /// (`Content::value`); what this process gives as bytes alone comes as
    /// another program's would.
    pub fn from_here(&self) -> bool {
        self.here.is_some()
    }

    /// The value of type `T` it carries, if it comes from this process and
    /// was given one (`Content::value`), at once.
    pub fn value<T: 'static>(&self) -> Option<Rc<T>> {
        self.here.as_ref()?.get()
    }
}

/// What is offered (`Offered`) and can be read, as any of its types, for
/// as long as it is kept: what was dropped (`DropOffer`) or what is on the
/// clipboard (`clipboard`).
#[derive(Clone)]
pub struct Offer {
    offered: Offered,
    pub(crate) source: Rc<dyn Source>,
}

impl Offer {
    pub(crate) fn new(types: Vec<Mime>, source: Rc<dyn Source>) -> Self {
        Offer {
            offered: Offered {
                types: types.into(),
                here: None,
            },
            source,
        }
    }

    /// It is what this process gives, carrying `values`.
    pub(crate) fn here(mut self, values: Option<Values>) -> Self {
        self.offered.here = values;
        self
    }

    /// Starts reading it as `mime` (any type it is offered as), and comes
    /// with all of it, or `None` if it could not be read. Reading starts
    /// now, not when first awaited, and stops when what it comes by is
    /// dropped.
    pub fn read(&self, mime: impl Into<Mime>) -> Read {
        let slot = Rc::new(RefCell::new(ReadSlot::default()));
        let done = Done {
            slot: Rc::downgrade(&slot),
            keep: self.source.clone(),
        };
        self.source.read(&mime.into(), done);
        Read { slot }
    }

    /// Reads the files it is offered as (`Mime::URI_LIST`): their paths,
    /// in the order they were given; addresses that are not of local
    /// files are left out, and nothing comes if it is not offered so.
    pub fn files(&self) -> impl Future<Output = Vec<PathBuf>> + 'static {
        let read = self.has(&Mime::URI_LIST).then(|| self.read(Mime::URI_LIST));
        async move {
            match read {
                Some(r) => r.await.map(|d| file_paths(&d)).unwrap_or_default(),
                None => Vec::new(),
            }
        }
    }

    /// Reads the text it is offered as, by the best name it has for it.
    pub fn text(&self) -> impl Future<Output = Option<String>> + 'static {
        let read = self.text_mime().map(|m| self.read(m));
        async move {
            let data = read?.await?;
            Some(String::from_utf8_lossy(&data).into_owned())
        }
    }
}

impl Deref for Offer {
    type Target = Offered;
    fn deref(&self) -> &Offered {
        &self.offered
    }
}

impl std::fmt::Debug for Offer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Offer").field(&self.offered).finish()
    }
}

/// What was dropped on an element, as `El::on_drop` is given it: what it
/// was taken as, and what else it is offered as, any of which can be read
/// (`read`, `files`, `text` of `Offer`) for as long as it is kept. It is
/// done with, and the program it came from told so, when the last clone of
/// it goes and what was asked of it has been read; keep it, or what reads
/// it, in a task (`spawn_local`) to read it later.
#[derive(Clone)]
pub struct DropOffer {
    /// Read through `dropped`, which what is being read so keeps.
    offer: Offer,
    dropped: Rc<Dropped>,
    mime: Mime,
    /// Where it was let go of in the window, and in the element.
    pub pos: Vec2,
    pub local: Vec2,
    /// Where the element is in the window.
    pub bounds: Rect,
}

/// The source of what was dropped, finished when the last of it goes.
struct Dropped {
    source: Rc<dyn Source>,
    chosen: Cell<Option<Action>>,
}

impl Source for Dropped {
    fn read(&self, mime: &Mime, done: Done) {
        self.source.read(mime, done);
    }

    fn actions(&self) -> Actions {
        self.source.actions()
    }

    fn action(&self) -> Action {
        self.source.action()
    }

    fn finish(&self, chosen: Option<Action>) {
        self.source.finish(chosen);
    }
}

impl Drop for Dropped {
    fn drop(&mut self) {
        self.finish(self.chosen.get());
    }
}

impl DropOffer {
    pub(crate) fn new(offer: Offer, mime: Mime, bounds: Rect, pos: Vec2) -> Self {
        let dropped = Rc::new(Dropped {
            source: offer.source,
            chosen: Cell::new(None),
        });
        DropOffer {
            offer: Offer {
                offered: offer.offered,
                source: dropped.clone(),
            },
            dropped,
            mime,
            pos,
            local: pos - bounds.origin(),
            bounds,
        }
    }

    /// The type it was taken as (`Take::mime`).
    pub fn mime(&self) -> &Mime {
        &self.mime
    }

    /// What becomes of it, as the compositor settled. Where that is `Ask`,
    /// the program asks the user and says what they chose (`choose`)
    /// before letting it go; if it does not, nothing is done with it.
    pub fn action(&self) -> Action {
        self.dropped.action()
    }

    /// What the user chose where `action` is `Ask`: copying or moving.
    pub fn choose(&self, a: Action) {
        if a != Action::Ask {
            self.dropped.chosen.set(Some(a));
        }
    }
}

impl Deref for DropOffer {
    type Target = Offer;
    fn deref(&self) -> &Offer {
        &self.offer
    }
}

#[derive(Default)]
struct ReadSlot {
    data: Option<Option<Vec<u8>>>,
    waker: Option<Waker>,
}

/// What reading an `Offer` as one type comes with (`Offer::read`).
pub struct Read {
    slot: Rc<RefCell<ReadSlot>>,
}

impl Future for Read {
    type Output = Option<Vec<u8>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut s = self.slot.borrow_mut();
        match s.data.take() {
            Some(data) => Poll::Ready(data),
            None => {
                s.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}

/// Files as a `text/uri-list` names them: a `file://` address a line,
/// each ending in CRLF, every byte of the path but the unreserved ones
/// and `/` written as a `%` escape. For what is put on the clipboard as
/// files as well as what is dragged.
pub fn uri_list<P: AsRef<Path>>(paths: &[P]) -> Vec<u8> {
    let mut list = Vec::new();
    for p in paths {
        list.extend_from_slice(b"file://");
        escape(p.as_ref().as_os_str().as_bytes(), &mut list);
        list.extend_from_slice(b"\r\n");
    }
    list
}

/// The local files a `text/uri-list` names: one address a line, lines
/// that begin with `#` being comments. `file:///a%20b` is `/a b`; a host
/// other than none or `localhost` is another machine's, left out.
pub fn file_paths(list: &[u8]) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    list.split(|&b| b == b'\n')
        .map(|l| l.strip_suffix(b"\r").unwrap_or(l))
        .filter(|l| !l.is_empty() && !l.starts_with(b"#"))
        .filter_map(|l| l.strip_prefix(b"file://"))
        .filter_map(|l| l.strip_prefix(b"localhost").or(Some(l)))
        .filter(|l| l.starts_with(b"/"))
        .map(|l| PathBuf::from(std::ffi::OsString::from_vec(unescape(l))))
        .collect()
}

/// An address's bytes with each `%xx` made the byte it stands for.
fn unescape(s: &[u8]) -> Vec<u8> {
    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'%'
            && let Some((h, l)) = s
                .get(i + 1)
                .and_then(|&h| hex(h))
                .zip(s.get(i + 2).and_then(|&l| hex(l)))
        {
            out.push(h << 4 | l);
            i += 3;
        } else {
            out.push(s[i]);
            i += 1;
        }
    }
    out
}

/// A made-up source for tests: what it has of each type, given at once
/// when read, and what it was finished with.
#[cfg(test)]
pub(crate) mod fake {
    use super::*;

    #[derive(Default)]
    pub struct Fake {
        pub data: Vec<(Mime, Vec<u8>)>,
        pub actions: Cell<Actions>,
        pub action: Cell<Option<Action>>,
        pub finished: Cell<Option<Option<Action>>>,
        pub reads: RefCell<Vec<Mime>>,
    }

    impl Fake {
        pub fn new(data: &[(&Mime, &[u8])]) -> Rc<Fake> {
            Rc::new(Fake {
                data: data
                    .iter()
                    .map(|(m, d)| ((*m).clone(), d.to_vec()))
                    .collect(),
                actions: Cell::new(Actions::COPY | Actions::MOVE),
                ..Fake::default()
            })
        }

        pub fn offer(self: &Rc<Self>) -> Offer {
            let types = self.data.iter().map(|(m, _)| m.clone()).collect();
            Offer::new(types, self.clone())
        }
    }

    impl Source for Fake {
        fn read(&self, mime: &Mime, done: Done) {
            self.reads.borrow_mut().push(mime.clone());
            done.give(
                self.data
                    .iter()
                    .find(|(m, _)| m == mime)
                    .map(|(_, d)| d.clone()),
            );
        }
        fn actions(&self) -> Actions {
            self.actions.get()
        }
        fn action(&self) -> Action {
            self.action.get().unwrap_or(Action::Copy)
        }
        fn finish(&self, chosen: Option<Action>) {
            assert!(self.finished.get().is_none(), "finished twice");
            self.finished.set(Some(chosen));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_lists_are_local_paths() {
        let list = b"# from a file manager\r\nfile:///home/a/b%20c.txt\r\nfile://localhost/tmp/%E4%B8%AD\r\nfile://elsewhere/x\r\nhttps://example.org/\r\nfile:///bad%2\r\n";
        assert_eq!(
            file_paths(list),
            [
                PathBuf::from("/home/a/b c.txt"),
                PathBuf::from("/tmp/中"),
                PathBuf::from("/bad%2"),
            ]
        );
    }

    #[test]
    fn text_goes_by_its_best_name() {
        let types: Rc<[Mime]> =
            vec![Mime::new("STRING"), Mime::new("text/plain"), Mime::PNG].into();
        assert_eq!(best_text(&types), Some(Mime::new("text/plain")));
        assert_eq!(best_text(&[Mime::PNG]), None);
    }

    #[test]
    fn a_take_allows_what_it_prefers() {
        let t = Take::new(Mime::PNG).prefer(Action::Ask);
        assert!(t.actions.has(Action::Copy) && t.actions.has(Action::Ask));
        let t = Take::new(Mime::PNG).only(Action::Move);
        assert!(!t.actions.has(Action::Copy) && t.actions.has(Action::Move));
    }

    #[test]
    fn what_is_given_is_offered_best_first_and_made_when_asked() {
        let made = Rc::new(Cell::new(0));
        let m = made.clone();
        let g = Content::new()
            .files(["/tmp/a b.png", "/tmp/中"])
            .text("a b.png")
            .with(Mime::PNG, move || {
                m.set(m.get() + 1);
                vec![1, 2, 3]
            });
        let types = g.types();
        assert_eq!(types[0], Mime::URI_LIST);
        assert_eq!(types[1], Mime::TEXT);
        assert_eq!(types.last(), Some(&Mime::PNG));
        // What a file manager would read back as the same paths.
        let list = g.data(&Mime::URI_LIST).unwrap();
        assert_eq!(
            &*list,
            b"file:///tmp/a%20b.png\r\nfile:///tmp/%E4%B8%AD\r\n"
        );
        assert_eq!(
            file_paths(&list),
            [PathBuf::from("/tmp/a b.png"), PathBuf::from("/tmp/中")]
        );
        // The text given later is the text, by every name.
        assert_eq!(&*g.data(&Mime::new("STRING")).unwrap(), b"a b.png");
        assert_eq!(made.get(), 0);
        assert_eq!(&*g.data(&Mime::PNG).unwrap(), &[1, 2, 3]);
        assert_eq!(made.get(), 1);
        assert!(g.data(&Mime::HTML).is_none());
        assert_eq!(Give::new(g).allowed(), Actions::COPY);
    }

    #[test]
    fn what_nothing_waits_for_is_not_wanted_and_keeps_nothing() {
        #[derive(Default)]
        struct Slow(RefCell<Option<Done>>, Rc<Cell<bool>>);
        impl Source for Slow {
            fn read(&self, _: &Mime, done: Done) {
                *self.0.borrow_mut() = Some(done);
            }
            fn finish(&self, _: Option<Action>) {
                self.1.set(true);
            }
        }
        let slow = Rc::new(Slow::default());
        let offer = Offer::new(vec![Mime::TEXT], slow.clone());
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        let dropped = DropOffer::new(offer, Mime::TEXT, rect, Vec2::ZERO);
        let read = dropped.read(Mime::TEXT);
        drop(dropped);
        let done = slow.0.take().unwrap();
        assert!(done.wanted() && !slow.1.get(), "it is being read");
        drop(read);
        assert!(!done.wanted() && !slow.1.get());
        drop(done);
        assert!(slow.1.get(), "nothing reads it: it is done with");
    }

    #[test]
    fn the_end_of_a_give_is_told_once() {
        let ends = Rc::new(RefCell::new(Vec::new()));
        let (e1, e2) = (ends.clone(), ends.clone());
        let mut g = Give::new("hi").on_end(move |e| e1.borrow_mut().push(e));
        g.end(DragEnd::Dropped(Action::Move));
        g.end(DragEnd::Cancelled);
        drop(g);
        assert_eq!(*ends.borrow(), [DragEnd::Dropped(Action::Move)]);
        // One nothing ended was given up.
        drop(Give::new("hi").on_end(move |e| e2.borrow_mut().push(e)));
        assert_eq!(ends.borrow().last(), Some(&DragEnd::Cancelled));
    }

    #[test]
    fn a_picture_is_made_only_when_the_drag_takes_it() {
        use crate::view::row;
        let made = Rc::new(Cell::new(0));
        let (m1, m2) = (made.clone(), made.clone());
        // Never dragged: never made.
        drop(Give::new("hi").icon(move || {
            m1.set(m1.get() + 1);
            row()
        }));
        assert_eq!(made.get(), 0);
        let mut g = Give::new("hi")
            .icon(move || {
                m2.set(m2.get() + 1);
                row().size(40.0, 20.0)
            })
            .icon_at(20.0, 10.0);
        let (scope, root, at) = g.take_icon().expect("it has one");
        assert_eq!((made.get(), at), (1, Vec2::new(20.0, 10.0)));
        assert!(crate::tree::with(|t| t.get(root).is_some()));
        assert!(g.take_icon().is_none());
        scope.dispose();
        crate::tree::with(|t| t.remove(root));
    }

    #[test]
    fn an_offer_is_finished_once_what_reads_it_is_done() {
        let src = fake::Fake::new(&[(&Mime::URI_LIST, b"file:///a\n")]);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: 10.0,
            h: 10.0,
        };
        let offer = DropOffer::new(src.offer(), Mime::URI_LIST, rect, Vec2::new(1.0, 1.0));
        let files = offer.files();
        drop(offer);
        // The fake gave it at once, so it is done with already.
        assert_eq!(src.finished.get(), Some(None));
        let waker = Waker::noop();
        let mut files = std::pin::pin!(files);
        assert_eq!(
            files.as_mut().poll(&mut Context::from_waker(waker)),
            Poll::Ready(vec![PathBuf::from("/a")])
        );
    }
}
