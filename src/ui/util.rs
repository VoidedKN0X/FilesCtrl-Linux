// SPDX-License-Identifier: GPL-3.0-only
//! Dates, sizes and lengths as the Android app shows them, in the app's language.

use gtk::glib;

use crate::i18n::{lang, t};

pub fn month(m: u32, short: bool) -> &'static str {
    let i = (m.clamp(1, 12) - 1) as usize;
    if short {
        match lang() {
            "nl" => ["jan", "feb", "mrt", "apr", "mei", "jun", "jul", "aug", "sep", "okt", "nov", "dec"][i],
            "fr" => ["janv.", "févr.", "mars", "avr.", "mai", "juin", "juil.", "août", "sept.", "oct.", "nov.", "déc."][i],
            "de" => ["Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez."][i],
            _ => ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][i],
        }
    } else {
        match lang() {
            "nl" => ["januari", "februari", "maart", "april", "mei", "juni", "juli", "augustus", "september", "oktober", "november", "december"][i],
            "fr" => ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"][i],
            "de" => ["Januar", "Februar", "März", "April", "Mai", "Juni", "Juli", "August", "September", "Oktober", "November", "Dezember"][i],
            _ => ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"][i],
        }
    }
}

fn weekday_name(wd: i32) -> &'static str {
    let i = (wd.clamp(1, 7) - 1) as usize;
    match lang() {
        "nl" => ["maandag", "dinsdag", "woensdag", "donderdag", "vrijdag", "zaterdag", "zondag"][i],
        "fr" => ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"][i],
        "de" => ["Montag", "Dienstag", "Mittwoch", "Donnerstag", "Freitag", "Samstag", "Sonntag"][i],
        _ => ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"][i],
    }
}

pub fn local(ms: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(ms.div_euclid(1000)).ok()
}

/// The local day of [ms] as (year, month, day).
pub fn day_of(ms: i64) -> (i32, u32, u32) {
    local(ms).map(|d| (d.year(), d.month() as u32, d.day_of_month() as u32)).unwrap_or((1970, 1, 1))
}

/// A day in full (FormatStyle.FULL): "Monday, 14 December 2026".
pub fn date_full(y: i32, m: u32, d: u32) -> String {
    let wd = glib::DateTime::new(&glib::TimeZone::utc(), y, m as i32, d as i32, 12, 0, 0.0).map(|x| x.day_of_week()).unwrap_or(1);
    let wd = weekday_name(wd);
    match lang() {
        "nl" | "fr" => format!("{wd} {d} {} {y}", month(m, false)),
        "de" => format!("{wd}, {d}. {} {y}", month(m, false)),
        _ => format!("{wd}, {d} {} {y}", month(m, false)),
    }
}

/// A day (FormatStyle.LONG): "14 December 2026".
pub fn date_long(y: i32, m: u32, d: u32) -> String {
    match lang() {
        "de" => format!("{d}. {} {y}", month(m, false)),
        _ => format!("{d} {} {y}", month(m, false)),
    }
}

/// A grid's day heading: Today, Yesterday or the date in full.
pub fn day_label(day: (i32, u32, u32)) -> String {
    let now = crate::data::paths::now_ms();
    if day == day_of(now) {
        return t("Today").to_string();
    }
    if day == day_of(now - 86_400_000) {
        return t("Yesterday").to_string();
    }
    date_full(day.0, day.1, day.2)
}

/// "December 2026" (the fast-scroll bubble).
pub fn month_year(ms: i64) -> String {
    let (y, m, _) = day_of(ms);
    let name = month(m, false);
    let mut c = name.chars();
    let cap = c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default();
    format!("{cap} {y}")
}

/// Date and time (DateFormat MEDIUM + SHORT): "14 Dec 2026, 10:30".
pub fn date_time(ms: i64, long: bool) -> String {
    let Some(d) = local(ms) else { return String::new() };
    let (y, m, day) = (d.year(), d.month() as u32, d.day_of_month());
    let time = format!("{:02}:{:02}", d.hour(), d.minute());
    let date = if long { date_long(y, m, day as u32) } else if lang() == "de" { format!("{day}. {} {y}", month(m, true)) } else { format!("{day} {} {y}", month(m, true)) };
    match lang() {
        "fr" => format!("{date} à {time}"),
        "nl" => format!("{date} {time}"),
        _ => format!("{date}, {time}"),
    }
}

/// "1:05" or "1:02:03".
pub fn duration(ms: i64) -> String {
    let s = ms.max(0) / 1000;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s % 3600 / 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// Formatter.formatShortFileSize: "820 kB", "1.2 MB", with the language's decimal comma.
pub fn size(bytes: u64) -> String {
    let units = ["B", "kB", "MB", "GB", "TB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 900.0 && u < units.len() - 1 {
        v /= 1000.0;
        u += 1;
    }
    let s = if u == 0 || v >= 100.0 { format!("{v:.0}") } else if v >= 10.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    let s = if lang() == "en" { s } else { s.replace('.', ",") };
    format!("{s} {}", units[u])
}

/// Today's date as yyyy-mm-dd (file names).
pub fn today_iso() -> String {
    glib::DateTime::now_local().ok().and_then(|d| d.format("%Y-%m-%d").ok()).map(|s| s.to_string()).unwrap_or_default()
}

/// A file's date in lists (Fmt.date): the time for today, the year only when it's long ago.
pub fn short_date(ms: i64) -> String {
    let Some(d) = local(ms) else { return String::new() };
    if ms <= 0 {
        return String::new();
    }
    let now = crate::data::paths::now_ms();
    let (y, m, day) = (d.year(), d.month() as u32, d.day_of_month());
    let date = match lang() {
        "de" => format!("{day}. {}", month(m, true)),
        "en" => format!("{} {day}", month(m, true)),
        _ => format!("{day} {}", month(m, true)),
    };
    if now - ms < 86_400_000 && now >= ms {
        return format!("{:02}:{:02}", d.hour(), d.minute());
    }
    if now - ms > 182 * 86_400_000 {
        return match lang() {
            "en" => format!("{date}, {y}"),
            _ => format!("{date} {y}"),
        };
    }
    date
}

/// "drwxr-xr-x".
pub fn perms(mode: u32) -> String {
    let ty = match mode & 0o170000 {
        0o040000 => 'd',
        0o120000 => 'l',
        0o020000 => 'c',
        0o060000 => 'b',
        0o010000 => 'p',
        0o140000 => 's',
        _ => '-',
    };
    let bits = "rwxrwxrwx".as_bytes();
    let mut s = String::from(ty);
    for i in 0..9 {
        s.push(if mode & (1 << (8 - i)) != 0 { bits[i] as char } else { '-' });
    }
    s
}

pub fn octal(mode: u32) -> String {
    format!("{:04o}", mode & 0o7777)
}
