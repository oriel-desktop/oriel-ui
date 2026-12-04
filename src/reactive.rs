//! Reactive state: signals, memos and effects, kept by the thread's runtime.
//!
//! Everything lives in one runtime per thread (a `thread_local!`), so that
//! neither views nor handlers pass a context around, and nothing need be
//! `Send`. What a program holds is a handle: `Signal<T>` and `Memo<T>` are
//! an index and nothing else, `Copy`, so that any number of closures can
//! capture one by value. They are not `Send`: an index means nothing to
//! another thread's runtime.
//!
//! Reading a signal or memo inside a memo or effect makes the one depend on
//! the other; what a memo or effect read last time is forgotten each time it
//! runs, so it depends on what it read last. Changing a signal marks what
//! depends on it: a memo directly on it is stale, one further away might be.
//! A memo is worked out again only when read (and only if something it
//! read did change, so a memo whose value came out the same stops it there);
//! an effect runs again at the next `flush`, which the loop calls after
//! each handler, never in the middle of one. Changing a signal several
//! times between two flushes therefore runs what depends on it once.
//!
//! Everything is made in a scope, the current one, and goes when it does: a
//! signal of a disposed scope can no longer be read (reading one panics,
//! `try_with` says `None`), and writing one does nothing, so that a task
//! that finishes after the view it was for has gone does no harm. Memos and
//! effects have a scope of their own for what they make while they run,
//! cleared before they run again.
//!
//! What reads a node is kept in the order it first read it, which is the
//! order effects run in, with where each is so that one can be taken out
//! without looking through the rest (`Subscribers`): a color a thousand
//! elements follow costs each of them the same to stop following.
//!
//! Each signal's value is borrowed on its own, so a handler may read one
//! while changing another. What the runtime itself keeps is only ever
//! borrowed for a moment and never while a program's code runs.

use std::any::{Any, TypeId};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::marker::PhantomData;
use std::rc::Rc;

use rustc_hash::FxHashMap;
use slotmap::{SlotMap, new_key_type};

new_key_type! {
    struct NodeId;
    struct ScopeId;
}

/// How up to date a memo or effect is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Mark {
    Clean,
    /// Something it read might have changed: a memo further up.
    Check,
    /// Something it read did change.
    Dirty,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Signal,
    Memo,
    Effect,
}

type Value = RefCell<Option<Box<dyn Any>>>;

/// Works out a memo's value into the cell, or runs an effect; says whether
/// the value changed.
type Compute = RefCell<Box<dyn FnMut(&Value) -> bool>>;

/// What reads a node, in the order each first did. Adding one that is
/// there does nothing, and taking one out leaves a gap, closed when half
/// of it is gaps, so that neither looks through the rest.
#[derive(Default)]
struct Subscribers {
    order: Vec<Option<NodeId>>,
    at: FxHashMap<NodeId, usize>,
}

impl Subscribers {
    /// Says whether it was not there yet.
    fn insert(&mut self, id: NodeId) -> bool {
        if self.at.contains_key(&id) {
            return false;
        }
        self.at.insert(id, self.order.len());
        self.order.push(Some(id));
        true
    }

    fn remove(&mut self, id: NodeId) {
        let Some(i) = self.at.remove(&id) else { return };
        self.order[i] = None;
        if self.order.len() > 8 && self.at.len() * 2 < self.order.len() {
            self.order.retain(Option::is_some);
            for (i, id) in self.order.iter().enumerate() {
                self.at.insert(id.expect("gaps were closed"), i);
            }
        }
    }

    fn list(&self) -> Vec<NodeId> {
        self.order.iter().flatten().copied().collect()
    }
}

/// A signal, memo or effect.
struct Node {
    kind: Kind,
    value: Value,
    compute: Option<Compute>,
    mark: Cell<Mark>,
    /// What it read the last time it ran, each once: it is among the
    /// subscribers of each (while that lives), and of nothing else.
    sources: RefCell<Vec<NodeId>>,
    /// What read it.
    subscribers: RefCell<Subscribers>,
    /// Memos and effects: the scope of what they make while they run.
    inner: Option<ScopeId>,
    /// The scope it was made in.
    owner: ScopeId,
}

#[derive(Default)]
struct ScopeData {
    parent: Option<ScopeId>,
    children: Vec<ScopeId>,
    nodes: Vec<NodeId>,
    cleanups: Vec<Box<dyn FnOnce()>>,
    /// The memo or effect this is the inner scope of.
    of: Option<NodeId>,
    /// The effect that decides what is in it, though it is not that
    /// effect's own scope (`Scope::decided_here`): the rows of a list.
    decided_by: Option<NodeId>,
    /// What was given to what is made in it (`provide_context`), by type.
    context: Vec<(TypeId, Rc<dyn Any>)>,
}

/// How many effects one flush may run before it decides they keep setting
/// off one another and stops.
const MAX_RUNS: usize = 100_000;

struct Runtime {
    nodes: RefCell<SlotMap<NodeId, Rc<Node>>>,
    scopes: RefCell<SlotMap<ScopeId, ScopeData>>,
    root: ScopeId,
    /// The scope what is made now goes into.
    owner: Cell<ScopeId>,
    /// The memo or effect running now, which what is read is a source of.
    observer: Cell<Option<NodeId>>,
    /// Effects to run at the next flush.
    effects: RefCell<VecDeque<NodeId>>,
    deferred: RefCell<VecDeque<Box<dyn FnOnce()>>>,
    flushing: Cell<bool>,
}

thread_local! {
    static RT: Runtime = Runtime::new();
}

fn rt<R>(f: impl FnOnce(&Runtime) -> R) -> R {
    RT.with(f)
}

/// The scope things are made in and the memo or effect reads are made for,
/// set for a while: what they were is put back when this is dropped, also
/// when a program's code panics and the panic is caught (a task's).
struct Current {
    owner: ScopeId,
    observer: Option<NodeId>,
}

impl Current {
    fn set(owner: ScopeId, observer: Option<NodeId>) -> Current {
        rt(|rt| Current {
            owner: rt.owner.replace(owner),
            observer: rt.observer.replace(observer),
        })
    }
}

impl Drop for Current {
    fn drop(&mut self) {
        let _ = RT.try_with(|rt| {
            rt.owner.set(self.owner);
            rt.observer.set(self.observer);
        });
    }
}

impl Runtime {
    fn new() -> Self {
        let mut scopes = SlotMap::with_key();
        let root = scopes.insert(ScopeData::default());
        Self {
            nodes: RefCell::new(SlotMap::with_key()),
            scopes: RefCell::new(scopes),
            root,
            owner: Cell::new(root),
            observer: Cell::new(None),
            effects: RefCell::new(VecDeque::new()),
            deferred: RefCell::new(VecDeque::new()),
            flushing: Cell::new(false),
        }
    }

    fn node(&self, id: NodeId) -> Option<Rc<Node>> {
        self.nodes.borrow().get(id).cloned()
    }

    /// The current scope, or the root if the current one has been disposed
    /// (a handler that took away its own view and went on making things).
    fn live_owner(&self) -> ScopeId {
        let owner = self.owner.get();
        if self.scopes.borrow().contains_key(owner) {
            owner
        } else {
            log::warn!("made in a scope that was disposed; it is kept until the program ends");
            self.root
        }
    }

    fn new_scope(&self, parent: ScopeId) -> ScopeId {
        let mut scopes = self.scopes.borrow_mut();
        let id = scopes.insert(ScopeData {
            parent: Some(parent),
            ..Default::default()
        });
        scopes[parent].children.push(id);
        id
    }

    fn create(&self, kind: Kind, value: Option<Box<dyn Any>>, compute: Option<Compute>) -> NodeId {
        crate::counts::add(|c| c.reactive += 1);
        let owner = self.live_owner();
        let inner = (kind != Kind::Signal).then(|| self.new_scope(owner));
        let id = self.nodes.borrow_mut().insert(Rc::new(Node {
            kind,
            value: RefCell::new(value),
            compute,
            mark: Cell::new(if kind == Kind::Signal {
                Mark::Clean
            } else {
                Mark::Dirty
            }),
            sources: RefCell::new(Vec::new()),
            subscribers: RefCell::default(),
            inner,
            owner,
        }));
        let mut scopes = self.scopes.borrow_mut();
        scopes[owner].nodes.push(id);
        if let Some(inner) = inner {
            scopes[inner].of = Some(id);
        }
        id
    }

    /// Makes `id` a source of the memo or effect running now.
    fn track(&self, id: NodeId) {
        let Some(observer) = self.observer.get() else {
            return;
        };
        let Some(o) = self.node(observer) else { return };
        let Some(n) = self.node(id) else { return };
        // New among its subscribers is new among the observer's sources.
        if n.subscribers.borrow_mut().insert(observer) {
            o.sources.borrow_mut().push(id);
        }
    }

    fn unsubscribe(&self, source: NodeId, observer: NodeId) {
        if let Some(n) = self.node(source) {
            n.subscribers.borrow_mut().remove(observer);
        }
    }

    /// A signal changed: what read it is stale.
    fn changed(&self, id: NodeId) {
        let Some(n) = self.node(id) else { return };
        let subscribers = n.subscribers.borrow().list();
        for s in subscribers {
            self.mark(s, Mark::Dirty);
        }
    }

    fn mark(&self, id: NodeId, mark: Mark) {
        let Some(n) = self.node(id) else { return };
        let was = n.mark.get();
        if was >= mark {
            return;
        }
        n.mark.set(mark);
        if was != Mark::Clean {
            // Already queued, or already passed on.
            return;
        }
        match n.kind {
            Kind::Effect => self.effects.borrow_mut().push_back(id),
            _ => {
                let subscribers = n.subscribers.borrow().list();
                for s in subscribers {
                    self.mark(s, Mark::Check);
                }
            }
        }
    }

    /// Brings a memo or effect up to date, running it if what it read did
    /// change.
    fn refresh(&self, id: NodeId) {
        let Some(n) = self.node(id) else { return };
        if n.mark.get() == Mark::Check {
            let sources = n.sources.borrow().clone();
            for s in sources {
                self.refresh(s);
                if n.mark.get() == Mark::Dirty {
                    break;
                }
            }
        }
        if n.mark.get() == Mark::Dirty {
            self.run(id, &n);
        } else {
            n.mark.set(Mark::Clean);
        }
    }

    /// The effects that made `id` (or made what made it…), or decide what
    /// is in a scope it is in, and are to run again, outermost first.
    fn stale_owners(&self, id: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let Some(n) = self.node(id) else { return out };
        let scopes = self.scopes.borrow();
        let mut scope = Some(n.owner);
        while let Some(s) = scope.and_then(|s| scopes.get(s)) {
            for owner in [s.of, s.decided_by].into_iter().flatten() {
                if let Some(o) = self.node(owner)
                    && o.kind == Kind::Effect
                    && o.mark.get() != Mark::Clean
                {
                    out.push(owner);
                }
            }
            scope = s.parent;
        }
        out.reverse();
        out
    }

    /// Runs a queued effect if it is still to run. The effects that made it
    /// run first, outermost first: running one again disposes of what it
    /// made, so an effect inside a view that is about to go never runs
    /// with what made it gone stale.
    fn run_effect(&self, id: NodeId) {
        for owner in self.stale_owners(id) {
            self.refresh(owner);
        }
        self.refresh(id);
    }

    fn run(&self, id: NodeId, n: &Rc<Node>) {
        let inner = n.inner.expect("only memos and effects run");
        self.clear_scope(inner);
        for s in std::mem::take(&mut *n.sources.borrow_mut()) {
            self.unsubscribe(s, id);
        }
        // Its own writes to what it read do not run it again (that would
        // never end), so it is clean whatever happened while it ran; and
        // clean if it panicked too, so that what it read before still runs
        // it again (left marked, it would never be queued again). But a
        // memo that has never come out with a value stays dirty, so that
        // the next read works it out again and fails as it did, rather
        // than finding nothing there.
        struct Ran<'a>(&'a Node);
        impl Drop for Ran<'_> {
            fn drop(&mut self) {
                let n = self.0;
                let never = n.kind == Kind::Memo && n.value.try_borrow().is_ok_and(|v| v.is_none());
                n.mark.set(if never { Mark::Dirty } else { Mark::Clean });
            }
        }
        let changed = {
            let _ran = Ran(n);
            let _restore = Current::set(inner, Some(id));
            let compute = n.compute.as_ref().expect("only memos and effects run");
            let mut compute = compute
                .try_borrow_mut()
                .unwrap_or_else(|_| panic!("a memo or effect depends on itself"));
            compute(&n.value)
        };
        // A memo it read went stale while it ran (it changed what that
        // memo reads after reading it): telling it was stopped while it was
        // marked as running, and a stale memo tells no one again until it
        // is read, so it would never hear of that memo again. It is to
        // check it once more, which runs it only if the memo comes out
        // different.
        let stale = n.sources.borrow().iter().any(|&s| {
            self.node(s)
                .is_some_and(|s| s.kind == Kind::Memo && s.mark.get() != Mark::Clean)
        });
        if stale {
            self.mark(id, Mark::Check);
        }
        if changed {
            let subscribers = n.subscribers.borrow().list();
            for s in subscribers {
                self.mark(s, Mark::Dirty);
            }
        }
    }

    /// Disposes of everything in a scope, but keeps the scope.
    fn clear_scope(&self, scope: ScopeId) {
        let (children, nodes, cleanups) = {
            let mut scopes = self.scopes.borrow_mut();
            let Some(s) = scopes.get_mut(scope) else {
                return;
            };
            (
                std::mem::take(&mut s.children),
                std::mem::take(&mut s.nodes),
                std::mem::take(&mut s.cleanups),
            )
        };
        for c in children.into_iter().rev() {
            self.dispose_scope(c, false);
        }
        untrack(|| {
            for f in cleanups.into_iter().rev() {
                f();
            }
        });
        for id in nodes {
            self.dispose_node(id);
        }
    }

    /// Disposes of a scope; `detach` takes it out of its parent's children
    /// too (unless the parent is the one being disposed).
    fn dispose_scope(&self, scope: ScopeId, detach: bool) {
        self.clear_scope(scope);
        let Some(data) = self.scopes.borrow_mut().remove(scope) else {
            return;
        };
        if detach
            && let Some(parent) = data.parent
            && let Some(parent) = self.scopes.borrow_mut().get_mut(parent)
        {
            parent.children.retain(|&c| c != scope);
        }
    }

    fn dispose_node(&self, id: NodeId) {
        let Some(n) = self.nodes.borrow_mut().remove(id) else {
            return;
        };
        for s in std::mem::take(&mut *n.sources.borrow_mut()) {
            self.unsubscribe(s, id);
        }
        if let Some(inner) = n.inner {
            self.dispose_scope(inner, true);
        }
    }
}

/// What a handle holds of its type: covariant, and neither `Send` nor `Sync`.
type Handle<T> = PhantomData<(fn() -> T, *const ())>;

/// A value that what reads it follows. A handle: `Copy`, and good only on
/// the thread that made it.
pub struct Signal<T> {
    id: NodeId,
    ty: Handle<T>,
}

impl<T> Clone for Signal<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Signal<T> {}

impl<T> PartialEq for Signal<T> {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl<T> Eq for Signal<T> {}

impl<T> std::fmt::Debug for Signal<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Signal<{}>({:?})", std::any::type_name::<T>(), self.id)
    }
}

/// A signal's index alone, which may go to another thread and come back
/// (`dispatch::Remote`); it means nothing anywhere but where it was made.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RawSignal(NodeId);

impl<T> Signal<T> {
    pub(crate) fn raw(self) -> RawSignal {
        RawSignal(self.id)
    }

    pub(crate) fn from_raw(raw: RawSignal) -> Self {
        Signal {
            id: raw.0,
            ty: PhantomData,
        }
    }
}

/// A signal holding `value`, in the current scope.
pub fn signal<T: 'static>(value: T) -> Signal<T> {
    Signal {
        id: rt(|rt| rt.create(Kind::Signal, Some(Box::new(value)), None)),
        ty: PhantomData,
    }
}

/// Lends a node's value to `f`, if the node is still there.
fn read<T: 'static, R>(id: NodeId, f: impl FnOnce(&T) -> R) -> Option<R> {
    let n = rt(|rt| rt.node(id))?;
    let value = n.value.try_borrow().unwrap_or_else(|_| {
        panic!(
            "{} read while it is being changed",
            std::any::type_name::<T>()
        )
    });
    let value = value
        .as_ref()
        .expect("a memo is worked out before it is read");
    Some(f(value
        .downcast_ref::<T>()
        .expect("a handle has its node's type")))
}

fn dead<T>() -> ! {
    panic!(
        "a {} was read after the scope it was made in was disposed",
        std::any::type_name::<T>()
    )
}

impl<T: 'static> Signal<T> {
    /// Lends the value to `f`, and makes the memo or effect running now
    /// depend on it.
    pub fn with<R>(self, f: impl FnOnce(&T) -> R) -> R {
        self.try_with(f).unwrap_or_else(|| dead::<Self>())
    }

    /// As `with`, or `None` if its scope has been disposed.
    pub fn try_with<R>(self, f: impl FnOnce(&T) -> R) -> Option<R> {
        rt(|rt| rt.track(self.id));
        read(self.id, f)
    }

    /// Lends the value to `f` without depending on it.
    pub fn with_untracked<R>(self, f: impl FnOnce(&T) -> R) -> R {
        read(self.id, f).unwrap_or_else(|| dead::<Self>())
    }

    /// As `with_untracked`, or `None` if its scope has been disposed.
    pub fn try_with_untracked<R>(self, f: impl FnOnce(&T) -> R) -> Option<R> {
        read(self.id, f)
    }

    /// A copy of the value, depended on as `with` is.
    pub fn get(self) -> T
    where
        T: Clone,
    {
        self.with(T::clone)
    }

    pub fn get_untracked(self) -> T
    where
        T: Clone,
    {
        self.with_untracked(T::clone)
    }

    /// Replaces the value. Nothing happens if its scope has been disposed.
    pub fn set(self, value: T) {
        self.update(|v| *v = value);
    }

    /// Changes the value in place. Nothing happens if its scope has been
    /// disposed. It counts as a change whatever `f` does.
    pub fn update(self, f: impl FnOnce(&mut T)) {
        let Some(n) = rt(|rt| rt.node(self.id)) else {
            return;
        };
        {
            let mut value = n.value.try_borrow_mut().unwrap_or_else(|_| {
                panic!(
                    "{} changed while it is being read or changed",
                    std::any::type_name::<T>()
                )
            });
            let value = value.as_mut().expect("a signal always has a value");
            f(value
                .downcast_mut::<T>()
                .expect("a handle has its node's type"));
        }
        rt(|rt| rt.changed(self.id));
    }

    /// Replaces the value if `value` is another, and says whether it was:
    /// what follows the signal is not told of a value it already has.
    pub fn set_if_changed(self, value: T) -> bool
    where
        T: PartialEq,
    {
        if self.try_with_untracked(|v| *v == value) != Some(false) {
            return false;
        }
        self.set(value);
        true
    }

    /// Whether its scope is still there.
    pub fn is_alive(self) -> bool {
        rt(|rt| rt.nodes.borrow().contains_key(self.id))
    }
}

/// A value worked out from signals and other memos, worked out again only
/// when read after one of them changed. What depends on it is told only
/// when it comes out different.
pub struct Memo<T> {
    id: NodeId,
    ty: Handle<T>,
}

impl<T> Clone for Memo<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Memo<T> {}

impl<T> std::fmt::Debug for Memo<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Memo<{}>({:?})", std::any::type_name::<T>(), self.id)
    }
}

/// A memo of what `f` works out, in the current scope. It is first worked
/// out when first read.
pub fn memo<T: PartialEq + 'static>(f: impl Fn() -> T + 'static) -> Memo<T> {
    let compute = move |cell: &Value| {
        let new = f();
        let mut cell = cell.borrow_mut();
        let same = cell
            .as_ref()
            .and_then(|old| old.downcast_ref::<T>())
            .is_some_and(|old| *old == new);
        if !same {
            *cell = Some(Box::new(new));
        }
        !same
    };
    Memo {
        id: rt(|rt| rt.create(Kind::Memo, None, Some(RefCell::new(Box::new(compute))))),
        ty: PhantomData,
    }
}

impl<T: 'static> Memo<T> {
    /// Lends the value to `f`, and makes the memo or effect running now
    /// depend on it.
    pub fn with<R>(self, f: impl FnOnce(&T) -> R) -> R {
        self.try_with(f).unwrap_or_else(|| dead::<Self>())
    }

    /// As `with`, or `None` if its scope has been disposed.
    pub fn try_with<R>(self, f: impl FnOnce(&T) -> R) -> Option<R> {
        rt(|rt| {
            rt.refresh(self.id);
            rt.track(self.id);
        });
        read(self.id, f)
    }

    pub fn with_untracked<R>(self, f: impl FnOnce(&T) -> R) -> R {
        rt(|rt| rt.refresh(self.id));
        read(self.id, f).unwrap_or_else(|| dead::<Self>())
    }

    pub fn get(self) -> T
    where
        T: Clone,
    {
        self.with(T::clone)
    }

    pub fn get_untracked(self) -> T
    where
        T: Clone,
    {
        self.with_untracked(T::clone)
    }
}

/// Runs `f` now, and again at each flush after something it read changed.
/// It lives as long as the current scope.
pub fn effect(mut f: impl FnMut() + 'static) {
    let compute = move |_: &Value| {
        f();
        false
    };
    rt(|rt| {
        let id = rt.create(Kind::Effect, None, Some(RefCell::new(Box::new(compute))));
        rt.refresh(id);
    });
}

/// Runs `f` without the memo or effect running now depending on what it
/// reads.
pub fn untrack<R>(f: impl FnOnce() -> R) -> R {
    let _restore = Current::set(rt(|rt| rt.owner.get()), None);
    f()
}

/// Runs `f` when the current scope is disposed or, in a memo or effect,
/// before it runs again. Cleanups run last first.
pub fn on_cleanup(f: impl FnOnce() + 'static) {
    rt(|rt| {
        let owner = rt.live_owner();
        rt.scopes.borrow_mut()[owner].cleanups.push(Box::new(f));
    });
}

/// Gives `value` to what is made from now on in the current scope and in
/// the scopes inside it, which `use_context` finds it in: what a view wants
/// to tell everything under it (a theme) without passing it down by hand.
/// A value of the same type given again in the same scope takes the place
/// of the first; given in a scope inside it, it is what that one finds.
pub fn provide_context<T: Clone + 'static>(value: T) {
    rt(|rt| {
        let owner = rt.live_owner();
        let mut scopes = rt.scopes.borrow_mut();
        let context = &mut scopes[owner].context;
        let ty = TypeId::of::<T>();
        context.retain(|(t, _)| *t != ty);
        context.push((ty, Rc::new(value)));
    });
}

/// The value of type `T` the current scope, or the nearest scope it is in,
/// was given with `provide_context`. Scopes are inside the one they were
/// made in, so what a view, a memo or effect, a row of a list, a popup's
/// content or a task makes finds what was given where it was made; a
/// window, which `open_window` makes in the thread's own scope, finds only
/// what was given there.
pub fn use_context<T: Clone + 'static>() -> Option<T> {
    rt(|rt| {
        let scopes = rt.scopes.borrow();
        let ty = TypeId::of::<T>();
        let mut scope = Some(rt.owner.get());
        while let Some(s) = scope.and_then(|s| scopes.get(s)) {
            if let Some((_, v)) = s.context.iter().find(|(t, _)| *t == ty) {
                return v.downcast_ref::<T>().cloned();
            }
            scope = s.parent;
        }
        None
    })
}

/// Runs `f` at the next flush, before effects: for what may not be done in
/// the middle of a handler.
pub fn defer(f: impl FnOnce() + 'static) {
    rt(|rt| rt.deferred.borrow_mut().push_back(Box::new(f)));
}

/// As `defer`, but `f` runs at once if the thread's runtime is already
/// gone, as the thread ends, when no flush will come.
pub(crate) fn defer_or_now(f: impl FnOnce() + 'static) {
    let mut f = Some(f);
    let _ = RT.try_with(|rt| {
        if let Some(f) = f.take() {
            rt.deferred.borrow_mut().push_back(Box::new(f));
        }
    });
    if let Some(f) = f {
        f();
    }
}

/// Runs what was deferred and the effects whose sources changed, until
/// there are none. Called by the loop after each handler; does nothing when
/// called from inside a flush.
pub fn flush() {
    if rt(|rt| rt.flushing.replace(true)) {
        return;
    }
    // Ends the flush however it ends: a panic caught outside would else
    // leave every later flush doing nothing.
    struct Flushing;
    impl Drop for Flushing {
        fn drop(&mut self) {
            let _ = RT.try_with(|rt| rt.flushing.set(false));
        }
    }
    let _flushing = Flushing;
    let mut runs = 0;
    loop {
        if let Some(f) = rt(|rt| rt.deferred.borrow_mut().pop_front()) {
            f();
            continue;
        }
        let Some(id) = rt(|rt| rt.effects.borrow_mut().pop_front()) else {
            break;
        };
        runs += 1;
        if runs > MAX_RUNS {
            log::error!(
                "effects keep setting one another off; {MAX_RUNS} ran in one flush, the rest are dropped"
            );
            rt(|rt| rt.effects.borrow_mut().clear());
            break;
        }
        rt(|rt| rt.run_effect(id));
    }
}

/// Whether a flush has anything to do.
#[allow(dead_code)]
pub(crate) fn pending() -> bool {
    rt(|rt| !rt.effects.borrow().is_empty() || !rt.deferred.borrow().is_empty())
}

/// A scope: what is made while it is current goes when it is disposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope(ScopeId);

impl Scope {
    /// A new scope inside the current one.
    #[allow(clippy::new_without_default)]
    pub fn new() -> Scope {
        Scope(rt(|rt| rt.new_scope(rt.live_owner())))
    }

    /// The scope that is there for as long as the thread is, which every
    /// other is inside.
    pub fn root() -> Scope {
        Scope(rt(|rt| rt.root))
    }

    /// The scope things are made in now.
    pub fn current() -> Scope {
        Scope(rt(|rt| rt.owner.get()))
    }

    /// Has the effect running now decide what is in this scope, as an
    /// effect decides what is in its own: when both it and something made
    /// in this scope are to run, it runs first, so that what it is about to
    /// take away (a row whose item is gone) never runs with that item gone.
    /// For the scopes of what an effect keeps from one run to the next, and
    /// so cannot make in its own, which it clears each time.
    pub(crate) fn decided_here(self) {
        rt(|rt| {
            let by = rt.observer.get();
            if let Some(s) = rt.scopes.borrow_mut().get_mut(self.0) {
                s.decided_by = by;
            }
        });
    }

    /// Runs `f` with this scope current.
    pub fn run<R>(self, f: impl FnOnce() -> R) -> R {
        assert!(self.is_alive(), "a scope was used after it was disposed");
        let _restore = Current::set(self.0, rt(|rt| rt.observer.get()));
        f()
    }

    /// Disposes of it, what is in it and the scopes inside it, running their
    /// cleanups. Disposing of one twice does nothing.
    pub fn dispose(self) {
        rt(|rt| {
            assert!(self.0 != rt.root, "the root scope is never disposed");
            rt.dispose_scope(self.0, true);
        });
    }

    pub fn is_alive(self) -> bool {
        rt(|rt| rt.scopes.borrow().contains_key(self.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A counter a test's closures can share.
    fn counter() -> Rc<Cell<u32>> {
        Rc::new(Cell::new(0))
    }

    #[test]
    fn get_set_update() {
        let s = signal(1);
        assert_eq!(s.get(), 1);
        s.set(2);
        s.update(|v| *v *= 10);
        assert_eq!(s.get(), 20);
        let name = signal(String::from("a"));
        name.update(|n| n.push('b'));
        assert_eq!(name.with(|n| n.len()), 2);
    }

    #[test]
    fn effect_runs_at_once_then_at_flush() {
        let s = signal(0);
        let runs = counter();
        let seen = Rc::new(Cell::new(-1));
        effect({
            let (runs, seen) = (runs.clone(), seen.clone());
            move || {
                runs.set(runs.get() + 1);
                seen.set(s.get());
            }
        });
        assert_eq!((runs.get(), seen.get()), (1, 0));
        s.set(1);
        s.set(2);
        assert_eq!(runs.get(), 1, "not before the flush");
        flush();
        assert_eq!((runs.get(), seen.get()), (2, 2), "once for both");
        flush();
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn memo_is_lazy_and_cuts_off() {
        let s = signal(3);
        let computed = counter();
        let parity = memo({
            let computed = computed.clone();
            move || {
                computed.set(computed.get() + 1);
                s.get() % 2
            }
        });
        assert_eq!(computed.get(), 0);
        let runs = counter();
        effect({
            let runs = runs.clone();
            move || {
                parity.get();
                runs.set(runs.get() + 1);
            }
        });
        assert_eq!((computed.get(), runs.get()), (1, 1));
        s.set(5);
        flush();
        assert_eq!(
            (computed.get(), runs.get()),
            (2, 1),
            "same parity, effect not run"
        );
        s.set(6);
        flush();
        assert_eq!((computed.get(), runs.get()), (3, 2));
        // Read outside any effect, before a flush, it is still up to date.
        s.set(7);
        assert_eq!(parity.get(), 1);
    }

    #[test]
    fn diamond_runs_once() {
        let a = signal(1);
        let b = memo(move || a.get() + 1);
        let c = memo(move || a.get() * 2);
        let runs = counter();
        let sum = Rc::new(Cell::new(0));
        effect({
            let (runs, sum) = (runs.clone(), sum.clone());
            move || {
                runs.set(runs.get() + 1);
                sum.set(b.get() + c.get());
            }
        });
        a.set(10);
        flush();
        assert_eq!((runs.get(), sum.get()), (2, 31));
    }

    #[test]
    fn dependencies_follow_what_was_read_last() {
        let which = signal(true);
        let a = signal(0);
        let b = signal(0);
        let runs = counter();
        effect({
            let runs = runs.clone();
            move || {
                runs.set(runs.get() + 1);
                if which.get() {
                    a.get()
                } else {
                    b.get()
                };
            }
        });
        b.set(1);
        flush();
        assert_eq!(runs.get(), 1, "b was not read");
        which.set(false);
        flush();
        a.set(1);
        flush();
        assert_eq!(runs.get(), 2, "a is no longer read");
        b.set(2);
        flush();
        assert_eq!(runs.get(), 3);
    }

    #[test]
    fn disposing_a_scope() {
        let outside = signal(0);
        let order = Rc::new(RefCell::new(Vec::new()));
        let runs = counter();
        let scope = Scope::new();
        let inside = scope.run(|| {
            let inside = signal(5);
            effect({
                let runs = runs.clone();
                move || {
                    outside.get();
                    runs.set(runs.get() + 1);
                }
            });
            let o = order.clone();
            on_cleanup(move || o.borrow_mut().push(1));
            let o = order.clone();
            on_cleanup(move || o.borrow_mut().push(2));
            inside
        });
        scope.dispose();
        assert_eq!(*order.borrow(), [2, 1], "last first");
        assert!(!inside.is_alive());
        assert_eq!(inside.try_with(|v| *v), None);
        inside.set(6); // does nothing
        outside.set(1);
        flush();
        assert_eq!(runs.get(), 1, "the effect went with its scope");
        scope.dispose(); // twice does nothing
    }

    #[test]
    fn effect_clears_what_it_made_before_it_runs_again() {
        let s = signal(0);
        let made = Rc::new(RefCell::new(Vec::new()));
        let cleaned = counter();
        effect({
            let (made, cleaned) = (made.clone(), cleaned.clone());
            move || {
                made.borrow_mut().push(signal(s.get()));
                let cleaned = cleaned.clone();
                on_cleanup(move || cleaned.set(cleaned.get() + 1));
            }
        });
        s.set(1);
        flush();
        let made = made.borrow();
        assert!(!made[0].is_alive());
        assert!(made[1].is_alive());
        assert_eq!(cleaned.get(), 1);
    }

    #[test]
    fn nested_scopes_go_with_their_parent() {
        let outer = Scope::new();
        let (inner, s) = outer.run(|| {
            let inner = Scope::new();
            (inner, inner.run(|| signal(1)))
        });
        outer.dispose();
        assert!(!inner.is_alive());
        assert!(!s.is_alive());
    }

    #[test]
    fn context_is_found_inside_the_scope_it_was_given_in() {
        let outer = Scope::new();
        outer.run(|| {
            provide_context(1u32);
            assert_eq!(use_context::<u32>(), Some(1));
            assert_eq!(use_context::<i64>(), None);
            let inner = Scope::new();
            inner.run(|| {
                assert_eq!(use_context::<u32>(), Some(1));
                provide_context(2u32);
                assert_eq!(use_context::<u32>(), Some(2));
            });
            assert_eq!(use_context::<u32>(), Some(1), "the inner one's is its own");
            // An effect's scope is inside the one it was made in.
            let seen = Rc::new(Cell::new(None));
            let s = signal(0);
            effect({
                let seen = seen.clone();
                move || {
                    s.get();
                    seen.set(use_context::<u32>());
                }
            });
            assert_eq!(seen.get(), Some(1));
        });
        assert_eq!(use_context::<u32>(), None);
        outer.dispose();
    }

    #[test]
    fn reading_one_signal_while_changing_another() {
        let a = signal(1);
        let b = signal(0);
        b.update(|b| *b = a.get() + 1);
        assert_eq!(b.get(), 2);
    }

    #[test]
    #[should_panic(expected = "while it is being read")]
    fn changing_a_signal_while_reading_it() {
        let a = signal(1);
        a.with(|_| a.set(2));
    }

    #[test]
    #[should_panic(expected = "depends on itself")]
    fn a_cycle_panics() {
        let s = signal(0);
        let me: Rc<Cell<Option<Memo<i32>>>> = Rc::new(Cell::new(None));
        let m = memo({
            let me = me.clone();
            move || s.get() + me.get().map_or(0, |m| m.get())
        });
        m.get();
        // Now it reads itself the next time it runs.
        me.set(Some(m));
        s.set(1);
        m.get();
    }

    #[test]
    fn effects_set_off_by_effects_run_in_the_same_flush() {
        let a = signal(0);
        let b = signal(0);
        effect(move || {
            let v = a.get();
            untrack(|| b.set(v * 2));
        });
        let seen = Rc::new(Cell::new(0));
        effect({
            let seen = seen.clone();
            move || seen.set(b.get())
        });
        a.set(4);
        flush();
        assert_eq!(seen.get(), 8);
    }

    #[test]
    fn an_effect_runs_before_those_it_made() {
        let on = signal(true);
        let data = signal(0);
        let seen = Rc::new(RefCell::new(Vec::new()));
        effect({
            let seen = seen.clone();
            move || {
                if on.get() {
                    let seen = seen.clone();
                    effect(move || seen.borrow_mut().push(data.get()));
                }
            }
        });
        // The inner effect is queued first, but its maker takes it away.
        data.set(1);
        on.set(false);
        flush();
        assert_eq!(*seen.borrow(), [0]);
    }

    #[test]
    fn an_effect_runs_before_what_is_in_a_scope_it_decides_on() {
        let items = signal(vec![1, 2]);
        let data = signal(vec![1, 2]);
        let seen = Rc::new(RefCell::new(Vec::new()));
        let rows = Scope::new();
        let kept: Rc<RefCell<Vec<(i32, Scope)>>> = Rc::default();
        effect({
            let (seen, kept) = (seen.clone(), kept.clone());
            move || {
                rows.decided_here();
                let items = items.get();
                untrack(|| {
                    let mut kept = kept.borrow_mut();
                    kept.retain(|&(k, s)| {
                        let stays = items.contains(&k);
                        if !stays {
                            s.dispose();
                        }
                        stays
                    });
                    for &k in &items {
                        if kept.iter().any(|&(o, _)| o == k) {
                            continue;
                        }
                        let s = rows.run(Scope::new);
                        let seen = seen.clone();
                        s.run(|| {
                            effect(move || {
                                seen.borrow_mut().push((k, data.with(|d| d.contains(&k))))
                            })
                        });
                        kept.push((k, s));
                    }
                });
            }
        });
        seen.borrow_mut().clear();
        // The row's effect is told first, but the effect that takes it away
        // runs before it.
        data.set(vec![1]);
        items.set(vec![1]);
        flush();
        assert_eq!(*seen.borrow(), [(1, true)]);
        rows.dispose();
    }

    #[test]
    fn many_followers_come_and_go() {
        let s = signal(0);
        let runs = counter();
        let scopes: Vec<Scope> = (0..1000)
            .map(|_| {
                let scope = Scope::new();
                let runs = runs.clone();
                scope.run(|| {
                    effect(move || {
                        // Read twice: followed once.
                        let _ = s.get() + s.get();
                        runs.set(runs.get() + 1);
                    })
                });
                scope
            })
            .collect();
        s.set(1);
        flush();
        assert_eq!(runs.get(), 2000);
        // Every other one goes; the rest still follow, in the order they came.
        for scope in scopes.iter().step_by(2) {
            scope.dispose();
        }
        s.set(2);
        flush();
        assert_eq!(runs.get(), 2500);
        let followers = rt(|rt| rt.node(s.id).unwrap().subscribers.borrow().list().len());
        assert_eq!(followers, 500);
    }

    #[test]
    fn a_value_set_to_what_it_is_tells_no_one() {
        let s = signal(1);
        let runs = counter();
        effect({
            let runs = runs.clone();
            move || {
                s.get();
                runs.set(runs.get() + 1);
            }
        });
        assert!(!s.set_if_changed(1));
        flush();
        assert_eq!(runs.get(), 1);
        assert!(s.set_if_changed(2));
        flush();
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn deferred_runs_at_flush_before_effects() {
        let order = Rc::new(RefCell::new(Vec::new()));
        let s = signal(0);
        effect({
            let order = order.clone();
            move || order.borrow_mut().push(format!("effect {}", s.get()))
        });
        let o = order.clone();
        defer(move || {
            o.borrow_mut().push("deferred".into());
            s.set(1);
        });
        assert!(pending());
        flush();
        assert!(!pending());
        assert_eq!(*order.borrow(), ["effect 0", "deferred", "effect 1"]);
    }

    #[test]
    fn an_effect_writing_what_it_reads_does_not_loop() {
        let s = signal(0);
        let runs = counter();
        effect({
            let runs = runs.clone();
            move || {
                runs.set(runs.get() + 1);
                if s.get() < 3 {
                    s.update(|v| *v += 1);
                }
            }
        });
        flush();
        assert_eq!(runs.get(), 1);
        assert_eq!(s.get(), 1);
    }

    #[test]
    fn an_effect_changing_what_a_memo_it_read_reads_still_follows_it() {
        let sel = signal(5);
        let len = signal(3);
        let clamped = memo(move || sel.get().min(len.get()));
        let runs = counter();
        let seen = Rc::new(RefCell::new(Vec::new()));
        effect({
            let (runs, seen) = (runs.clone(), seen.clone());
            move || {
                runs.set(runs.get() + 1);
                let c = clamped.get();
                seen.borrow_mut().push(c);
                untrack(|| sel.set(c));
            }
        });
        flush();
        assert_eq!(
            runs.get(),
            1,
            "the memo came out the same, so no second run"
        );
        len.set(10);
        sel.set(7);
        flush();
        assert_eq!(*seen.borrow(), [3, 7]);
    }

    #[test]
    fn a_memo_that_failed_the_first_time_is_worked_out_again() {
        let s = signal(0);
        let m = memo(move || {
            assert!(s.get() != 0, "zero");
            s.get()
        });
        let read = || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| m.get()));
        let message = |e: Box<dyn Any + Send>| e.downcast_ref::<&str>().map(|s| s.to_string());
        assert_eq!(message(read().unwrap_err()).as_deref(), Some("zero"));
        assert_eq!(
            message(read().unwrap_err()).as_deref(),
            Some("zero"),
            "fails as it did, not with nothing there"
        );
        s.set(2);
        assert_eq!(read().unwrap(), 2);
    }

    #[test]
    fn an_effect_may_dispose_its_own_scope() {
        let s = signal(0);
        let scope = Scope::new();
        let runs = counter();
        scope.run(|| {
            let runs = runs.clone();
            effect(move || {
                runs.set(runs.get() + 1);
                if s.get() == 1 {
                    scope.dispose();
                    s.get();
                }
            })
        });
        s.set(1);
        flush();
        s.set(2);
        flush();
        assert_eq!(runs.get(), 2);
    }

    #[test]
    fn a_panic_in_a_flush_does_not_stop_later_ones() {
        let s = signal(0);
        let seen = Rc::new(Cell::new(0));
        effect({
            let seen = seen.clone();
            move || {
                let v = s.get();
                if v == 1 {
                    panic!("an effect that fails");
                }
                seen.set(v);
            }
        });
        s.set(1);
        let caught = std::panic::catch_unwind(flush);
        assert!(caught.is_err());
        s.set(2);
        flush();
        assert_eq!(seen.get(), 2);
    }
}
