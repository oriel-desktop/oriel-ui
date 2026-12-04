//! Days and months in words, which the two languages put in other orders.
//! Months are counted from January and days of the week from Sunday, both
//! from 0, as `localtime` does.

use crate::chinese;

const MONTHS: [&str; 12] = [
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
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const WEEKDAYS_ZH: [&str; 7] = ["日", "一", "二", "三", "四", "五", "六"];

/// A day: `Tuesday, November 17, 2026`, `2026年11月17日 星期二`; without a
/// year, `Tuesday, November 17`, `11月17日 星期二`.
pub fn date(year: Option<i32>, month: usize, day: i32, weekday: usize) -> String {
    date_in(chinese(), year, month, day, weekday)
}

fn date_in(chinese: bool, year: Option<i32>, month: usize, day: i32, weekday: usize) -> String {
    if chinese {
        let year = year.map(|y| format!("{y}年")).unwrap_or_default();
        format!("{year}{}月{day}日 星期{}", month + 1, WEEKDAYS_ZH[weekday])
    } else {
        let year = year.map(|y| format!(", {y}")).unwrap_or_default();
        format!("{}, {} {day}{year}", WEEKDAYS[weekday], MONTHS[month])
    }
}

/// A month of a year: `November 2026`, `2026年11月`.
pub fn month(year: i32, month: usize) -> String {
    if chinese() {
        format!("{year}年{}月", month + 1)
    } else {
        format!("{} {year}", MONTHS[month])
    }
}

/// A day of the week as over a column of a calendar: `T`, `二`.
pub fn weekday_initial(weekday: usize) -> &'static str {
    if chinese() {
        WEEKDAYS_ZH[weekday]
    } else {
        &WEEKDAYS[weekday][..1]
    }
}

#[cfg(test)]
mod tests {
    use super::date_in;

    #[test]
    fn a_day_in_words() {
        let day = |chinese, year| date_in(chinese, year, 10, 17, 2);
        assert_eq!(day(false, Some(2026)), "Tuesday, November 17, 2026");
        assert_eq!(day(true, Some(2026)), "2026年11月17日 星期二");
        assert_eq!(day(false, None), "Tuesday, November 17");
        assert_eq!(day(true, None), "11月17日 星期二");
    }
}
