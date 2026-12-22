// SPDX-License-Identifier: GPL-3.0-only
//! Dates, sizes and lengths as the Android app shows them, in the app's language.

use gtk::glib;

use crate::i18n::lang;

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

pub fn local(ms: i64) -> Option<glib::DateTime> {
    glib::DateTime::from_unix_local(ms.div_euclid(1000)).ok()
}

/// A day (FormatStyle.LONG): "14 December 2026".
pub fn date_long(y: i32, m: u32, d: u32) -> String {
    match lang() {
        "de" => format!("{d}. {} {y}", month(m, false)),
        _ => format!("{d} {} {y}", month(m, false)),
    }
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

/// 0.656 as "65.6%", with the language's decimal comma.
pub fn percent(frac: f64) -> String {
    let s = format!("{:.1}%", frac * 100.0);
    if lang() == "en" { s } else { s.replace('.', ",") }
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
