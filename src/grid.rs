//! The columns and rows of a grid: how wide each column is and how high
//! each row, said with values of their own rather than in CSS's words.

use taffy::{
    CheapCloneStr, GridTemplateComponent, GridTemplateRepetition, MaxTrackSizingFunction,
    MinTrackSizingFunction, RepetitionCount, TrackSizingFunction,
};

use crate::view::{IntoValue, Value};

/// How wide a column of a grid is, or how high a row.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Track(TrackSizingFunction);

impl Track {
    /// So many logical pixels.
    pub fn px(v: f32) -> Self {
        Self(TrackSizingFunction {
            min: MinTrackSizingFunction::length(v),
            max: MaxTrackSizingFunction::length(v),
        })
    }

    /// A share of the room the other tracks leave: `fr(2.0)` gets twice
    /// what `fr(1.0)` beside it gets. As with `grow`, what is in it does not
    /// make it bigger, so a long text in it wraps rather than pushing the
    /// other columns aside; `at_least` gives it a size it keeps.
    pub fn fr(share: f32) -> Self {
        Self(TrackSizingFunction {
            min: MinTrackSizingFunction::length(0.0),
            max: MaxTrackSizingFunction::fr(share),
        })
    }

    /// As big as what is in it needs, and no smaller; room left over that
    /// no `fr` track takes is shared out among such tracks.
    pub fn auto() -> Self {
        Self(TrackSizingFunction {
            min: MinTrackSizingFunction::auto(),
            max: MaxTrackSizingFunction::auto(),
        })
    }

    /// The same track, but never less than so many logical pixels:
    /// `Track::fr(1.0).at_least(120.0)` shares the room out, down to 120
    /// each.
    pub fn at_least(self, min: f32) -> Self {
        Self(TrackSizingFunction {
            min: MinTrackSizingFunction::length(min),
            max: self.0.max,
        })
    }

    pub(crate) fn sizing(self) -> TrackSizingFunction {
        self.0
    }
}

/// The columns of a grid, or its rows, in order. Most often it is given as
/// an array or a `Vec` of tracks (`[Track::px(200.0), Track::fr(1.0)]`, or
/// `vec![Track::fr(1.0); n]` for `n` alike), and as `Tracks::fill` when there
/// are to be as many as fit.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tracks(Vec<Part>);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Part {
    One(TrackSizingFunction),
    /// As many as fit.
    Fill(TrackSizingFunction),
}

impl Tracks {
    /// As many tracks of `track` as fit in the grid, gaps and all, and at
    /// least one: for pictures or cards that take more columns the wider the
    /// window is. Its size has to be known without what is in it, so
    /// `track` is `px`, or `fr` with `at_least`, which then takes up the
    /// room that is left over.
    pub fn fill(track: Track) -> Self {
        Self(vec![Part::Fill(track.sizing())])
    }

    /// What Taffy is told.
    pub(crate) fn components<S: CheapCloneStr>(&self) -> Vec<GridTemplateComponent<S>> {
        self.0
            .iter()
            .map(|p| match *p {
                Part::One(t) => GridTemplateComponent::Single(t),
                Part::Fill(t) => GridTemplateComponent::Repeat(GridTemplateRepetition {
                    count: RepetitionCount::AutoFill,
                    tracks: vec![t],
                    line_names: Vec::new(),
                }),
            })
            .collect()
    }
}

impl<I: IntoIterator<Item = Track>> From<I> for Tracks {
    fn from(tracks: I) -> Self {
        Self(tracks.into_iter().map(|t| Part::One(t.sizing())).collect())
    }
}

impl IntoValue<Tracks> for Tracks {
    fn into_value(self) -> Value<Tracks> {
        Value::Static(self)
    }
}

impl<const N: usize> IntoValue<Tracks> for [Track; N] {
    fn into_value(self) -> Value<Tracks> {
        Value::Static(self.into())
    }
}

impl IntoValue<Tracks> for Vec<Track> {
    fn into_value(self) -> Value<Tracks> {
        Value::Static(self.into())
    }
}

impl IntoValue<Track> for Track {
    fn into_value(self) -> Value<Track> {
        Value::Static(self)
    }
}
