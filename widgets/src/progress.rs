//! A progress bar, and a line between things.

use oriel_ui::{El, IntoValue, from_theme, kind, part, row};

use crate::Prop;

/// A bar filled `done` of the way (0 to 1) in the accent, on a faint line.
pub fn progress(done: impl IntoValue<f32>) -> El<kind::Div> {
    let done = Prop::new(done);
    row()
        .h(6.0)
        .min_w(40.0)
        .radius(3.0)
        .clip()
        .background(from_theme(|t| t.outline()))
        .child(
            row()
                .h_full()
                .w(part(move || done.get().clamp(0.0, 1.0)))
                .radius(3.0)
                .background(from_theme(|t| t.accent)),
        )
}

/// A thin line across what it is in, between what is above and below it.
pub fn separator() -> El<kind::Div> {
    row()
        .h(1.0)
        .no_shrink()
        .background(from_theme(|t| t.outline()))
}
