//! A calendar: a month view of days, chosen by a click or with the arrows,
//! with buttons and a month picker to move across months and years.

use std::fmt;
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use oriel_ui::{
    Color, Edges, El, FocusGroup, Interaction, IntoValue, Key, Keysym, Memo, Signal, Theme, Track,
    Value, View, choose, col, from_theme, grid, kind, row, signal, text, theme,
};
use oriel_ui_lucide::{CHEVRON_LEFT, CHEVRON_RIGHT, CHEVRONS_LEFT, CHEVRONS_RIGHT, Icon, icon};

use crate::{Handlers, Prop, dimmed, ring, skin};

/// A day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    /// Monday is 0, Sunday is 6.
    pub fn num_from_monday(self) -> u8 {
        match self {
            Weekday::Monday => 0,
            Weekday::Tuesday => 1,
            Weekday::Wednesday => 2,
            Weekday::Thursday => 3,
            Weekday::Friday => 4,
            Weekday::Saturday => 5,
            Weekday::Sunday => 6,
        }
    }

    fn from_monday(n: u8) -> Self {
        match n % 7 {
            0 => Weekday::Monday,
            1 => Weekday::Tuesday,
            2 => Weekday::Wednesday,
            3 => Weekday::Thursday,
            4 => Weekday::Friday,
            5 => Weekday::Saturday,
            _ => Weekday::Sunday,
        }
    }
}

/// A calendar date (proleptic Gregorian): year, month (`1..=12`), day (`1..=31`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: i32,
    month: u8,
    day: u8,
}

impl Date {
    /// Returns `None` if `month` is outside `1..=12` or `day` is outside that
    /// month's length.
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        if !(1..=12).contains(&month) {
            return None;
        }
        if day < 1 || day > Self::days_in_month(year, month) {
            return None;
        }
        Some(Self { year, month, day })
    }

    pub fn year(self) -> i32 {
        self.year
    }

    pub fn month(self) -> u8 {
        self.month
    }

    pub fn day(self) -> u8 {
        self.day
    }

    pub fn is_leap_year(year: i32) -> bool {
        (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
    }

    pub fn days_in_month(year: i32, month: u8) -> u8 {
        match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if Self::is_leap_year(year) {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        }
    }

    /// Today's date in UTC, from the system clock.
    pub fn today() -> Self {
        let secs = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(d) => d.as_secs() as i64,
            Err(e) => -(e.duration().as_secs() as i64),
        };
        let days = secs.div_euclid(86_400);
        let (year, month, day) = civil_from_days(days);
        Self { year, month, day }
    }

    pub fn weekday(self) -> Weekday {
        let days = days_from_civil(self.year, self.month, self.day);
        // 1970-01-01 (day 0) was Thursday (3 from Monday).
        Weekday::from_monday((days + 3).rem_euclid(7) as u8)
    }

    /// Shifts the date by `days` (positive or negative).
    pub fn add_days(self, days: i32) -> Self {
        let z = days_from_civil(self.year, self.month, self.day) + i64::from(days);
        let (year, month, day) = civil_from_days(z);
        Self { year, month, day }
    }

    /// Shifts by `delta` months, clamping the day to the target month's end.
    pub fn add_months(self, delta: i32) -> Self {
        let (year, month) = shift_month(self.year, self.month, delta);
        let day = self.day.min(Self::days_in_month(year, month));
        Self { year, month, day }
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl IntoValue<Date> for Date {
    fn into_value(self) -> Value<Date> {
        Value::Static(self)
    }
}

impl IntoValue<Option<Date>> for Date {
    fn into_value(self) -> Value<Option<Date>> {
        Value::Static(Some(self))
    }
}

/// Anything that can supply an optional [`Date`] to [`Calendar`]: a plain
/// `Date`, `Option<Date>`, a `Signal<Option<Date>>`, a `Memo<Option<Date>>`,
/// or a closure `Fn() -> Option<Date>`.
pub trait IntoDateValue {
    fn into_date_value(self) -> Value<Option<Date>>;
}

impl IntoDateValue for Date {
    fn into_date_value(self) -> Value<Option<Date>> {
        Value::Static(Some(self))
    }
}

impl IntoDateValue for Option<Date> {
    fn into_date_value(self) -> Value<Option<Date>> {
        Value::Static(self)
    }
}

impl IntoDateValue for Signal<Option<Date>> {
    fn into_date_value(self) -> Value<Option<Date>> {
        self.into_value()
    }
}

impl IntoDateValue for Memo<Option<Date>> {
    fn into_date_value(self) -> Value<Option<Date>> {
        self.into_value()
    }
}

impl IntoDateValue for Value<Option<Date>> {
    fn into_date_value(self) -> Value<Option<Date>> {
        self
    }
}

impl<F: Fn() -> Option<Date> + 'static> IntoDateValue for F {
    fn into_date_value(self) -> Value<Option<Date>> {
        self.into_value()
    }
}

/// Days since 1970-01-01 (Howard Hinnant's civil algorithm).
fn days_from_civil(y: i32, m: u8, d: u8) -> i64 {
    let y = i64::from(y) - i64::from(m <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let d = i64::from(d);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of `days_from_civil`.
fn civil_from_days(z: i64) -> (i32, u8, u8) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y as i32, m as u8, d as u8)
}

fn shift_month(year: i32, month: u8, delta: i32) -> (i32, u8) {
    let total = year * 12 + i32::from(month - 1) + delta;
    let y = total.div_euclid(12);
    let m = total.rem_euclid(12) as u8 + 1;
    (y, m)
}

/// The 42 days (6 weeks) shown in a month grid.
fn month_grid(year: i32, month: u8, first_day: Weekday) -> [Date; 42] {
    let first = Date::new(year, month, 1).expect("valid month");
    let offset = (first.weekday().num_from_monday() + 7 - first_day.num_from_monday()) % 7;
    let start = first.add_days(-i32::from(offset));
    std::array::from_fn(|i| start.add_days(i as i32))
}

const DEFAULT_WEEKDAYS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
const DEFAULT_MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DEFAULT_MONTHS_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Days,
    Months,
}

/// A calendar, made by `calendar`.
pub struct Calendar {
    selected: Prop<Option<Date>>,
    today: Prop<Option<Date>>,
    min_date: Prop<Option<Date>>,
    max_date: Prop<Option<Date>>,
    first_day: Weekday,
    weekday_labels: [String; 7],
    month_names: [String; 12],
    month_short_names: [String; 12],
    show_outside_days: bool,
    disabled: Prop<bool>,
    on_change: Handlers<Date>,
}

/// A calendar showing the month of `selected` (or today if `None`), highlighting
/// `selected` when present.
pub fn calendar(selected: impl IntoDateValue) -> Calendar {
    Calendar {
        selected: Prop::new(selected.into_date_value()),
        today: Prop::new(Value::Static(Some(Date::today()))),
        min_date: Prop::new(Value::Static(None)),
        max_date: Prop::new(Value::Static(None)),
        first_day: Weekday::Monday,
        weekday_labels: DEFAULT_WEEKDAYS.map(String::from),
        month_names: DEFAULT_MONTHS.map(String::from),
        month_short_names: DEFAULT_MONTHS_SHORT.map(String::from),
        show_outside_days: true,
        disabled: Prop::new(false),
        on_change: Handlers::default(),
    }
}

impl Calendar {
    /// Called with the date chosen.
    pub fn on_change(mut self, f: impl Fn(Date) + 'static) -> Self {
        self.on_change.push(f);
        self
    }

    /// Shows `s` and sets it to `Some(date)` when a day is chosen.
    pub fn bind(mut self, s: Signal<Option<Date>>) -> Self {
        self.selected = Prop::new(s);
        self.on_change(move |d| s.set(Some(d)))
    }

    /// The date marked as today; defaults to `Some(Date::today())`.
    pub fn today(mut self, d: impl IntoDateValue) -> Self {
        self.today = Prop::new(d.into_date_value());
        self
    }

    /// Days earlier than `d` cannot be chosen.
    pub fn min_date(mut self, d: impl IntoDateValue) -> Self {
        self.min_date = Prop::new(d.into_date_value());
        self
    }

    /// Days later than `d` cannot be chosen.
    pub fn max_date(mut self, d: impl IntoDateValue) -> Self {
        self.max_date = Prop::new(d.into_date_value());
        self
    }

    /// Which day begins each row of the grid; defaults to `Weekday::Monday`.
    pub fn first_day(mut self, day: Weekday) -> Self {
        self.first_day = day;
        self
    }

    /// Weekday headings, indexed from Monday (`0`) through Sunday (`6`).
    pub fn weekday_labels(mut self, labels: [impl Into<String>; 7]) -> Self {
        self.weekday_labels = labels.map(Into::into);
        self
    }

    /// Full month names shown in the header, from January (`0`) to December (`11`).
    pub fn month_names(mut self, names: [impl Into<String>; 12]) -> Self {
        let names = names.map(Into::into);
        self.month_short_names = names.clone();
        self.month_names = names;
        self
    }

    /// Short month names shown in the month picker grid.
    pub fn month_short_names(mut self, names: [impl Into<String>; 12]) -> Self {
        self.month_short_names = names.map(Into::into);
        self
    }

    /// Whether trailing and leading days from adjacent months are shown
    /// (default `true`).
    pub fn show_outside_days(mut self, show: bool) -> Self {
        self.show_outside_days = show;
        self
    }

    pub fn disabled(mut self, d: impl IntoValue<bool>) -> Self {
        self.disabled = Prop::new(d);
        self
    }
}

/// Ghost icon button used in the calendar header.
fn nav_button(glyph: Icon, on_click: impl Fn() + 'static) -> El<kind::Div> {
    let theme = theme();
    let i = Interaction::new();
    row()
        .size(28.0, 28.0)
        .no_shrink()
        .center()
        .radius(from_theme(|t| (t.radius_small - 2.0).max(4.0)))
        .background(move || {
            theme.with(|t| {
                if i.pressed() {
                    t.pressed()
                } else if i.hovered() {
                    t.hover()
                } else {
                    Color::TRANSPARENT
                }
            })
        })
        .interaction(i)
        .shadow(ring(i))
        .on_click(move |_| on_click())
        .child(
            icon(glyph.stroke_width(2.0))
                .size(15.0, 15.0)
                .color(from_theme(|t| t.text_dim)),
        )
}

fn day_colors(
    t: &Theme,
    i: Interaction,
    is_selected: bool,
    is_today: bool,
    in_month: bool,
) -> (Color, Color, Color) {
    if is_selected {
        let fill = skin::lit(t.accent, t, i);
        (fill, fill, t.accent_text)
    } else {
        let fill = if i.pressed() {
            t.pressed()
        } else if i.hovered() {
            t.hover()
        } else {
            Color::TRANSPARENT
        };
        let border = if is_today {
            t.accent
        } else {
            Color::TRANSPARENT
        };
        let ink = if is_today {
            t.accent
        } else if in_month {
            t.text
        } else {
            t.text_faint
        };
        (fill, border, ink)
    }
}

impl View for Calendar {
    type Kind = kind::Div;

    fn el(self) -> El<kind::Div> {
        let Calendar {
            selected,
            today,
            min_date,
            max_date,
            first_day,
            weekday_labels,
            month_names,
            month_short_names,
            show_outside_days,
            disabled,
            on_change,
        } = self;

        let initial = selected
            .get()
            .or_else(|| today.get())
            .unwrap_or_else(Date::today);
        let viewed = signal((initial.year(), initial.month()));
        let mode = signal(Mode::Days);

        let month_names = Rc::new(month_names);
        let month_short_names = Rc::new(month_short_names);
        let weekday_labels = Rc::new(weekday_labels);
        let theme = theme();

        let step_month = move |delta: i32| {
            viewed.update(|(y, m)| {
                let (ny, nm) = shift_month(*y, *m, delta);
                *y = ny;
                *m = nm;
            });
        };
        let step_year = move |delta: i32| {
            viewed.update(|(y, _)| *y += delta);
        };

        // Header: << <  [Month Year]  > >>
        let title_i = Interaction::new();
        let title_label = {
            let month_names = month_names.clone();
            move || {
                let (y, m) = viewed.get();
                match mode.get() {
                    Mode::Days => format!("{} {}", month_names[usize::from(m - 1)], y),
                    Mode::Months => format!("{y}"),
                }
            }
        };
        let title_btn = row()
            .padding(Edges::xy(10.0, 4.0))
            .center()
            .radius(from_theme(|t| (t.radius_small - 2.0).max(4.0)))
            .background(move || {
                theme.with(|t| {
                    if title_i.pressed() {
                        t.pressed()
                    } else if title_i.hovered() {
                        t.hover()
                    } else {
                        Color::TRANSPARENT
                    }
                })
            })
            .interaction(title_i)
            .shadow(ring(title_i))
            .on_click(move |_| {
                mode.update(|m| {
                    *m = match *m {
                        Mode::Days => Mode::Months,
                        Mode::Months => Mode::Days,
                    };
                });
            })
            .child(
                text(title_label)
                    .nowrap()
                    .font_size(from_theme(|t| t.text_normal))
                    .font_weight(600),
            );

        let header = row()
            .items_center()
            .justify_between()
            .gap(from_theme(|t| t.gap_small))
            .child(
                row()
                    .gap(2.0)
                    .child(nav_button(CHEVRONS_LEFT, move || step_year(-1)))
                    .child(nav_button(CHEVRON_LEFT, move || match mode.get() {
                        Mode::Days => step_month(-1),
                        Mode::Months => step_year(-1),
                    })),
            )
            .child(title_btn)
            .child(
                row()
                    .gap(2.0)
                    .child(nav_button(CHEVRON_RIGHT, move || match mode.get() {
                        Mode::Days => step_month(1),
                        Mode::Months => step_year(1),
                    }))
                    .child(nav_button(CHEVRONS_RIGHT, move || step_year(1))),
            );

        // Body switches between the 7-column day view and the 3x4 month picker.
        let body = choose(
            move || mode.get(),
            move |m| match m {
                Mode::Days => {
                    let start_idx = usize::from(first_day.num_from_monday());
                    let weekday_cells: Vec<_> = (0..7)
                        .map(|i| {
                            let label = weekday_labels[(start_idx + i) % 7].clone();
                            row().h(24.0).center().child(
                                text(label)
                                    .nowrap()
                                    .font_size(from_theme(|t| t.text_small))
                                    .font_weight(500)
                                    .color(from_theme(|t| t.text_faint)),
                            )
                        })
                        .collect();
                    let weekdays_row = grid()
                        .columns([Track::fr(1.0); 7])
                        .gap(2.0)
                        .children(weekday_cells);

                    let selected = selected.clone();
                    let today = today.clone();
                    let min_date = min_date.clone();
                    let max_date = max_date.clone();
                    let on_change = on_change.clone();

                    let days_grid = choose(
                        move || viewed.get(),
                        move |(year, month)| {
                            let days = month_grid(year, month, first_day);
                            let cells: Vec<_> = days
                                .into_iter()
                                .map(|date| {
                                    let in_month = date.year() == year && date.month() == month;
                                    if !in_month && !show_outside_days {
                                        return row().h(32.0);
                                    }

                                    let is_selected = {
                                        let selected = selected.clone();
                                        move || selected.get() == Some(date)
                                    };
                                    let is_today = {
                                        let today = today.clone();
                                        move || today.get() == Some(date)
                                    };
                                    let out_of_range = {
                                        let min_date = min_date.clone();
                                        let max_date = max_date.clone();
                                        move || {
                                            min_date.get().is_some_and(|min| date < min)
                                                || max_date.get().is_some_and(|max| date > max)
                                        }
                                    };

                                    let i = Interaction::new();
                                    let cell_color = {
                                        let is_selected = is_selected.clone();
                                        let is_today = is_today.clone();
                                        move |k: usize| {
                                            let is_selected = is_selected.clone();
                                            let is_today = is_today.clone();
                                            move || {
                                                let sel = is_selected();
                                                let tod = is_today();
                                                theme.with(|t| {
                                                    let (fill, edge, ink) =
                                                        day_colors(t, i, sel, tod, in_month);
                                                    [fill, edge, ink][k]
                                                })
                                            }
                                        }
                                    };

                                    let on_change = on_change.clone();
                                    let out_of_range_op = out_of_range.clone();
                                    let is_default = {
                                        let is_selected = is_selected.clone();
                                        let is_today = is_today.clone();
                                        move || {
                                            is_selected()
                                                || (is_today() && in_month)
                                                || (in_month && date.day() == 1)
                                        }
                                    };

                                    row()
                                        .h(32.0)
                                        .center()
                                        .radius(from_theme(|t| (t.radius_small - 2.0).max(4.0)))
                                        .background(cell_color(0))
                                        .border(skin::BORDER, cell_color(1))
                                        .color(cell_color(2))
                                        .interaction(i)
                                        .shadow(ring(i))
                                        .focus_default(is_default)
                                        .disabled(out_of_range)
                                        .opacity(move || {
                                            if out_of_range_op() {
                                                crate::DISABLED
                                            } else {
                                                1.0
                                            }
                                        })
                                        .on_click(move |_| {
                                            if !in_month {
                                                viewed.set((date.year(), date.month()));
                                            }
                                            on_change.call(date);
                                        })
                                        .child(
                                            text(format!("{}", date.day()))
                                                .nowrap()
                                                .font_size(from_theme(|t| t.text_small))
                                                .font_weight(500),
                                        )
                                })
                                .collect();
                            grid()
                                .columns([Track::fr(1.0); 7])
                                .gap(2.0)
                                .focus_group(FocusGroup::grid())
                                .children(cells)
                        },
                    );

                    col().gap(2.0).child(weekdays_row).child(days_grid)
                }
                Mode::Months => {
                    let month_short_names = month_short_names.clone();
                    let cells: Vec<_> = (1u8..=12)
                        .map(|m_idx| {
                            let label = month_short_names[usize::from(m_idx - 1)].clone();
                            let is_current = move || viewed.get().1 == m_idx;
                            let i = Interaction::new();
                            let cell_color = move |k: usize| {
                                move || {
                                    let sel = is_current();
                                    theme.with(|t| {
                                        let (fill, edge, ink) = day_colors(t, i, sel, false, true);
                                        [fill, edge, ink][k]
                                    })
                                }
                            };
                            row()
                                .h(40.0)
                                .center()
                                .radius(from_theme(|t| (t.radius_small - 2.0).max(4.0)))
                                .background(cell_color(0))
                                .border(skin::BORDER, cell_color(1))
                                .color(cell_color(2))
                                .interaction(i)
                                .shadow(ring(i))
                                .focus_default(is_current)
                                .on_click(move |_| {
                                    viewed.update(|(_, m)| *m = m_idx);
                                    mode.set(Mode::Days);
                                })
                                .child(
                                    text(label)
                                        .nowrap()
                                        .font_size(from_theme(|t| t.text_small))
                                        .font_weight(500),
                                )
                        })
                        .collect();
                    col().child(
                        grid()
                            .columns([Track::fr(1.0); 3])
                            .gap(from_theme(|t| t.gap_small))
                            .focus_group(FocusGroup::grid())
                            .children(cells),
                    )
                }
            },
        );

        let keys = move |k: &Key| match k.sym {
            s if s == Keysym::Page_Up => {
                match mode.get() {
                    Mode::Days => step_month(-1),
                    Mode::Months => step_year(-1),
                }
                true
            }
            s if s == Keysym::Page_Down => {
                match mode.get() {
                    Mode::Days => step_month(1),
                    Mode::Months => step_year(1),
                }
                true
            }
            _ => false,
        };

        col()
            .min_w(260.0)
            .padding(from_theme(|t| Edges::all(t.pad)))
            .gap(from_theme(|t| t.gap))
            .radius(from_theme(|t| t.radius_small))
            .background(from_theme(|t| t.surface))
            .border(skin::BORDER, from_theme(|t| t.outline()))
            .disabled(disabled.follow())
            .opacity(dimmed(&disabled))
            .on_key(keys)
            .child(header)
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use oriel_ui::{NodeRef, Session, Shot};

    use super::*;

    #[test]
    fn date_validation_and_leap_years() {
        assert!(Date::is_leap_year(2000));
        assert!(Date::is_leap_year(2024));
        assert!(!Date::is_leap_year(1900));
        assert!(!Date::is_leap_year(2026));

        assert!(Date::new(2024, 2, 29).is_some());
        assert!(Date::new(2026, 2, 29).is_none());
        assert!(Date::new(2026, 0, 1).is_none());
        assert!(Date::new(2026, 13, 1).is_none());
        assert!(Date::new(2026, 4, 31).is_none());
        assert_eq!(Date::new(2026, 11, 19).unwrap().to_string(), "2026-11-19");
    }

    #[test]
    fn weekday_and_arithmetic() {
        assert_eq!(Date::new(1970, 1, 1).unwrap().weekday(), Weekday::Thursday);
        assert_eq!(
            Date::new(2026, 11, 19).unwrap().weekday(),
            Weekday::Thursday
        );
        assert_eq!(Date::new(2026, 11, 1).unwrap().weekday(), Weekday::Sunday);

        let d = Date::new(2024, 1, 31).unwrap();
        assert_eq!(d.add_months(1), Date::new(2024, 2, 29).unwrap());
        assert_eq!(d.add_months(13), Date::new(2025, 2, 28).unwrap());
        assert_eq!(d.add_days(1), Date::new(2024, 2, 1).unwrap());
        assert_eq!(d.add_days(-31), Date::new(2023, 12, 31).unwrap());
    }

    #[test]
    fn month_grid_starts_on_first_day() {
        // 2026-11-01 is Sunday.
        // With Monday first, grid starts on Monday 2026-10-26.
        let grid_mon = month_grid(2026, 11, Weekday::Monday);
        assert_eq!(grid_mon[0], Date::new(2026, 10, 26).unwrap());
        assert_eq!(grid_mon[6], Date::new(2026, 11, 1).unwrap());
        assert_eq!(grid_mon[41], Date::new(2026, 12, 6).unwrap());

        // With Sunday first, grid starts on Sunday 2026-11-01.
        let grid_sun = month_grid(2026, 11, Weekday::Sunday);
        assert_eq!(grid_sun[0], Date::new(2026, 11, 1).unwrap());
        assert_eq!(grid_sun[29], Date::new(2026, 11, 30).unwrap());
    }

    #[test]
    fn clicking_a_day_selects_it() {
        let initial = Date::new(2026, 11, 19).unwrap();
        let selected = signal(Some(initial));
        let cal_ref: NodeRef<kind::Div> = NodeRef::new();
        let mut s = Session::new(Shot::new(400.0, 400.0), move || {
            row().items_start().child(
                calendar(selected)
                    .bind(selected)
                    .today(Some(initial))
                    .first_day(Weekday::Sunday)
                    .el()
                    .w(280.0)
                    .node_ref(cal_ref),
            )
        })
        .unwrap();

        let b = cal_ref.bounds().unwrap();
        assert!(b.w >= 260.0 && b.h > 200.0, "calendar bounds: {b:?}");

        // With Sunday first, 2026-11-01 is the first cell (row 0, col 0) of the day grid.
        // Header is ~28px + 12px top pad + 8px gap + 24px weekday row + 2px gap = ~74px,
        // so clicking near the center of the first day cell hits Nov 1.
        let col0_x = b.x + 12.0 + (b.w - 24.0) / 14.0;
        let row0_y = b.y + 12.0 + 28.0 + 8.0 + 24.0 + 2.0 + 16.0;
        s.click(col0_x, row0_y);
        assert_eq!(selected.get(), Some(Date::new(2026, 11, 1).unwrap()));
    }

    #[test]
    fn min_date_prevents_selection() {
        let initial = Date::new(2026, 11, 19).unwrap();
        let min = Date::new(2026, 11, 10).unwrap();
        let selected = signal(Some(initial));
        let cal_ref: NodeRef<kind::Div> = NodeRef::new();
        let mut s = Session::new(Shot::new(400.0, 400.0), move || {
            row().items_start().child(
                calendar(selected)
                    .bind(selected)
                    .today(Some(initial))
                    .min_date(min)
                    .first_day(Weekday::Sunday)
                    .el()
                    .w(280.0)
                    .node_ref(cal_ref),
            )
        })
        .unwrap();

        let b = cal_ref.bounds().unwrap();
        let col0_x = b.x + 12.0 + (b.w - 24.0) / 14.0;
        let row0_y = b.y + 12.0 + 28.0 + 8.0 + 24.0 + 2.0 + 16.0;
        // Clicking Nov 1 (before min_date Nov 10) should not change selection.
        s.click(col0_x, row0_y);
        assert_eq!(selected.get(), Some(initial));
    }

    #[test]
    fn header_navigation_and_month_picker_work() {
        let initial = Date::new(2026, 11, 15).unwrap();
        let selected = signal(Some(initial));
        let cal_ref: NodeRef<kind::Div> = NodeRef::new();
        let mut s = Session::new(Shot::new(400.0, 400.0), move || {
            row().items_start().child(
                calendar(selected)
                    .bind(selected)
                    .today(None)
                    .first_day(Weekday::Sunday)
                    .el()
                    .w(280.0)
                    .node_ref(cal_ref),
            )
        })
        .unwrap();

        let b = cal_ref.bounds().unwrap();
        let header_y = b.y + 12.0 + 14.0;
        // Right side has [next_month (28px)] [gap 2px] [next_year (28px)] before 12px right pad.
        let next_month_x = b.x + b.w - 12.0 - 28.0 - 2.0 - 14.0;
        s.click(next_month_x, header_y);

        // Now viewing Dec 2026. 2026-12-01 is Tuesday (col 2 with Sunday first).
        let cell_w = (b.w - 24.0 - 12.0) / 7.0;
        let col2_x = b.x + 12.0 + cell_w * 2.5 + 4.0;
        let row0_y = b.y + 12.0 + 28.0 + 8.0 + 24.0 + 2.0 + 16.0;
        s.click(col2_x, row0_y);
        assert_eq!(selected.get(), Some(Date::new(2026, 12, 1).unwrap()));

        // Click the center title button to open month picker, then pick Jan (row 0, col 0).
        s.click(b.x + b.w / 2.0, header_y);
        let month0_x = b.x + 12.0 + (b.w - 24.0) / 6.0;
        let month0_y = b.y + 12.0 + 28.0 + 8.0 + 20.0;
        s.click(month0_x, month0_y);

        // Now viewing Jan 2026. 2026-01-01 is Thursday (col 4 with Sunday first).
        let col4_x = b.x + 12.0 + cell_w * 4.5 + 8.0;
        s.click(col4_x, row0_y);
        assert_eq!(selected.get(), Some(Date::new(2026, 1, 1).unwrap()));
    }

    #[test]
    fn disabled_calendar_ignores_clicks() {
        let initial = Date::new(2026, 11, 19).unwrap();
        let selected = signal(Some(initial));
        let cal_ref: NodeRef<kind::Div> = NodeRef::new();
        let mut s = Session::new(Shot::new(400.0, 400.0), move || {
            row().items_start().child(
                calendar(selected)
                    .bind(selected)
                    .disabled(true)
                    .first_day(Weekday::Sunday)
                    .el()
                    .w(280.0)
                    .node_ref(cal_ref),
            )
        })
        .unwrap();

        let b = cal_ref.bounds().unwrap();
        let col0_x = b.x + 12.0 + (b.w - 24.0) / 14.0;
        let row0_y = b.y + 12.0 + 28.0 + 8.0 + 24.0 + 2.0 + 16.0;
        s.click(col0_x, row0_y);
        assert_eq!(selected.get(), Some(initial));
    }
}
