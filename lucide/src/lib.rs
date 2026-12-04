//! Lucide's icons (<https://lucide.dev>) for oriel-ui: `icon(CHECK)` is an
//! image of the tick, sixteen pixels square, painted in the color text is
//! painted in where it is (`symbolic`), so that beside a label it takes the
//! label's color, hover and all, and `.color(…)` or `.tint(…)` give it
//! another.
//!
//! Every icon is a constant (`icons.rs`, written by `generate.py` from
//! Lucide's own package), the shapes it is drawn with as SVG, and only the
//! ones a program names are in it. With the `names` feature `Icon::named`
//! finds one by Lucide's name, which puts all of them in.
//!
//! Lucide draws its icons on a 24 by 24 grid with lines two wide; the lines
//! here are as wide for the size they show at (a third of a pixel more
//! than one at sixteen), unless `stroke_width` says otherwise.

use std::cell::RefCell;
use std::collections::HashMap;

use oriel_ui::{El, Image, image, kind};

// Written by generate.py, as it writes it.
#[rustfmt::skip]
mod icons;

pub use icons::*;

/// One of Lucide's icons, and how wide its lines are drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Icon {
    name: &'static str,
    body: &'static str,
    stroke: f32,
}

impl Icon {
    pub(crate) const fn new(name: &'static str, body: &'static str) -> Self {
        Icon {
            name,
            body,
            stroke: 2.0,
        }
    }

    /// Its name in Lucide (`"circle-exclamation-point"`).
    pub const fn name(self) -> &'static str {
        self.name
    }

    /// The icon with lines `width` wide, in parts of its 24 by 24 grid
    /// (Lucide's are 2), so that they grow with it.
    pub const fn stroke_width(self, width: f32) -> Self {
        Icon {
            stroke: width,
            ..self
        }
    }

    /// The icon of that name in Lucide, if there is one.
    #[cfg(any(test, feature = "names"))]
    pub fn named(name: &str) -> Option<Icon> {
        icons::ALL
            .binary_search_by(|i| i.name.cmp(name))
            .ok()
            .map(|at| icons::ALL[at])
    }

    /// Every icon, in the order of their names.
    #[cfg(any(test, feature = "names"))]
    pub fn all() -> &'static [Icon] {
        icons::ALL
    }

    /// The whole SVG, sixteen pixels square, drawn in black.
    pub fn svg(self) -> String {
        format!(
            concat!(
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" "#,
                r#"viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="{}" "#,
                r#"stroke-linecap="round" stroke-linejoin="round">{}</svg>"#
            ),
            self.stroke, self.body
        )
    }

    /// The image of it, made once for each icon and width on a thread, so
    /// that however many show it they share the picture drawn of it.
    pub fn image(self) -> Image {
        thread_local! {
            static MADE: RefCell<HashMap<(&'static str, u32), Image>> =
                RefCell::new(HashMap::new());
        }
        MADE.with_borrow_mut(|made| {
            made.entry((self.name, self.stroke.to_bits()))
                .or_insert_with(|| Image::bytes(self.svg().into_bytes()))
                .clone()
        })
    }
}

/// An icon, sixteen pixels square unless given a size (one side keeps it
/// square), painted in the color of the text where it is.
pub fn icon(icon: Icon) -> El<kind::Image> {
    image(icon.image()).symbolic()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_an_svg_that_draws_something() {
        let opt = resvg::usvg::Options::default();
        let mut seen = 0;
        for icon in Icon::all() {
            let tree = resvg::usvg::Tree::from_str(&icon.svg(), &opt)
                .unwrap_or_else(|e| panic!("{}: {e}", icon.name));
            assert_eq!(tree.size().width(), 16.0);
            assert!(tree.root().has_children(), "{} is empty", icon.name);
            seen += 1;
        }
        assert!(seen > 1000);
    }

    #[test]
    fn names_find_their_icons() {
        assert_eq!(Icon::named("check"), Some(CHECK));
        assert_eq!(
            Icon::named("circle-exclamation-point"),
            Some(CIRCLE_EXCLAMATION_POINT)
        );
        assert_eq!(Icon::named("no-such-icon"), None);
        let names: Vec<_> = Icon::all().iter().map(|i| i.name).collect();
        assert!(names.is_sorted());
    }

    #[test]
    fn one_icon_is_one_image_for_each_width() {
        assert_eq!(CHECK.image(), CHECK.image());
        assert_ne!(CHECK.image(), CHECK.stroke_width(1.5).image());
        assert_ne!(CHECK.image(), X.image());
    }
}
