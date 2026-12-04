//! Components for oriel-ui: buttons, check boxes, switches, radio buttons,
//! sliders, text fields, text areas, selects, progress bars and
//! separators, each made of the library's elements and following its theme
//! (`oriel_ui::theme`).
//!
//! A component is a value told what it is to be (`button("Save").primary()`)
//! that makes its element when given to a parent (`View`), or when asked
//! with `.el()`, after which it is told what any element is told
//! (`.el().w(120.0)`).
//!
//! What a component shows is the program's: it is given its value (a
//! signal, a closure or a plain value) and tells the program of a change
//! (`on_change`), keeping nothing itself; `bind(signal)` does both with one
//! signal. They use only what any program can use of oriel-ui, so that what
//! they would want of it and it lacks shows.

use std::rc::Rc;

use oriel_ui::{Interaction, IntoValue, Shadow, Value, theme};

mod button;
mod calendar;
mod field;
mod progress;
mod radio;
mod select;
mod skin;
mod slider;
mod text_area;
mod toggle;

pub use button::{Button, Size, Variant, button};
pub use calendar::{Calendar, Date, IntoDateValue, Weekday, calendar};
pub use field::{TextField, text_field};
pub use progress::{progress, separator};
pub use radio::{RadioGroup, radio_group};
pub use select::{Select, select};
pub use slider::{Slider, slider};
pub use text_area::{TextArea, textarea};
pub use toggle::{Checkbox, Switch, checkbox, switch};

/// A value a component was given, which it reads when it makes its
/// element, follows in what that shows, and reads again in its handlers.
pub(crate) struct Prop<T>(Rc<dyn Fn() -> T>);

impl<T> Clone for Prop<T> {
    fn clone(&self) -> Self {
        Prop(self.0.clone())
    }
}

impl<T: Clone + 'static> Prop<T> {
    pub fn new(v: impl IntoValue<T>) -> Self {
        match v.into_value() {
            Value::Static(v) => Prop(Rc::new(move || v.clone())),
            Value::Dynamic(f) => Prop(Rc::from(f)),
        }
    }

    pub fn get(&self) -> T {
        (self.0)()
    }

    /// A closure for a builder to follow.
    pub fn follow(&self) -> impl Fn() -> T + 'static {
        let f = self.0.clone();
        move || f()
    }
}

/// What a component tells the program of a change with: the handlers it
/// was given, each called in turn.
pub(crate) struct Handlers<T>(Vec<Rc<dyn Fn(T)>>);

impl<T> Default for Handlers<T> {
    fn default() -> Self {
        Handlers(Vec::new())
    }
}

impl<T> Clone for Handlers<T> {
    fn clone(&self) -> Self {
        Handlers(self.0.clone())
    }
}

impl<T: Clone> Handlers<T> {
    pub fn push(&mut self, f: impl Fn(T) + 'static) {
        self.0.push(Rc::new(f));
    }

    pub fn call(&self, v: T) {
        for f in &self.0 {
            f(v.clone());
        }
    }
}

/// How much of itself what is turned off shows.
pub(crate) const DISABLED: f32 = 0.45;

/// The opacity of a component that may be turned off.
pub(crate) fn dimmed(disabled: &Prop<bool>) -> impl Fn() -> f32 + 'static {
    let d = disabled.follow();
    move || if d() { DISABLED } else { 1.0 }
}

/// A ring around a control while the focus in it shows (`focus_visible`),
/// drawn as a shadow that does not blur: what keyboard focus looks like in
/// every component.
pub(crate) fn ring(i: Interaction) -> impl Fn() -> Shadow + 'static {
    let theme = theme();
    move || theme.with(|t| skin::ring_of(i, t))
}
