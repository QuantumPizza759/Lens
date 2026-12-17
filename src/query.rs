//! space = AND, | = OR, ! = NOT, "exact phrase", * ?, ext: size: dm: file: folder:
use crate::ntfs::{fold, fold_char, Entry};
use chrono::{Duration, Local, NaiveDate, TimeZone};
use regex::{Regex, RegexBuilder};

pub enum Term {
    Sub(String),
    Re(Regex),
    Ext(Vec<String>),
    Size(u64, u64),
    Date(u64, u64),
    Folder(bool),
}

pub type Groups = Vec<Vec<(bool, Term)>>;

pub const FILTERS: [(&str, &str); 5] = [
    ("All", ""),
    ("Documents", "doc;docx;pdf;txt;md;rtf;odt;xls;xlsx;ppt;pptx;csv"),
    ("Pictures", "jpg;jpeg;png;gif;bmp;webp;svg;tif;tiff;heic;ico"),
    ("Videos", "mp4;mkv;avi;mov;wmv;webm;flv;m4v"),
    ("Audio", "mp3;wav;flac;ogg;m4a;aac;wma;opus"),
];

impl Term {
    pub fn matches(&self, target: &str, name: &str, e: &Entry) -> bool {
        let dir = e.attrs & 0x10 != 0;
        match self {
            Term::Sub(s) => target.contains(s.as_str()),
            Term::Re(r) => r.is_match(target),
            Term::Ext(list) => !dir && name.rsplit_once('.').is_some_and(|(_, x)| {
                list.iter().any(|l| x.chars().map(fold_char).eq(l.chars()))
            }),
            Term::Size(a, b) => !dir && (*a..=*b).contains(&(e.size_kb as u64)),
            Term::Date(a, b) => (*a..=*b).contains(&(e.mtime as u64)),
            Term::Folder(want) => dir == *want,
        }
    }
}

fn extensions(list: &str) -> Term {
    Term::Ext(list.split(';').map(|x| fold(x.trim_start_matches('.'))).collect())
}

/// None marks a `|`.
fn tokens(text: &str) -> Vec<Option<String>> {
    let (mut out, mut cur, mut quoted) = (Vec::new(), String::new(), false);
    for c in text.chars().chain([' ']) {
        match c {
            '"' => quoted = !quoted,
            c if !quoted && (c == '|' || c.is_whitespace()) => {
                if !cur.is_empty() {
                    out.push(Some(std::mem::take(&mut cur)));
                }
                if c == '|' {
                    out.push(None);
                }
            }
            c => cur.push(c),
        }
    }
    if quoted && !cur.is_empty() {
        out.push(Some(cur.trim_end().to_string()));
    }
    out
}

fn range(v: &str, one: impl Fn(&str) -> Option<(u64, u64)>) -> Option<(u64, u64)> {
    if let Some(x) = v.strip_prefix('>') {
        Some((one(x)?.1.saturating_add(1), u64::MAX))
    } else if let Some(x) = v.strip_prefix('<') {
        Some((0, one(x)?.0.checked_sub(1)?))
    } else if let Some((a, b)) = v.split_once("..") {
        Some((one(a)?.0, one(b)?.1))
    } else {
        one(v)
    }
}

/// In KB, like the index.
fn size(v: &str) -> Option<(u64, u64)> {
    let v = v.to_ascii_lowercase();
    let (num, unit) = v.split_at(v.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(v.len()));
    let mult = match unit {
        "" | "kb" => 1.0,
        "mb" => 1024.0,
        "gb" => 1048576.0,
        _ => return None,
    };
    let kb = (num.parse::<f64>().ok()? * mult).round() as u64;
    Some((kb, kb))
}

fn day(d: NaiveDate) -> Option<(u64, u64)> {
    let start = Local.from_local_datetime(&d.and_hms_opt(0, 0, 0)?).earliest()?.timestamp() as u64;
    Some((start, start + 86_399))
}

fn date(v: &str) -> Option<(u64, u64)> {
    let today = Local::now().date_naive();
    let since = |n| Some((day(today - Duration::days(n))?.0, u64::MAX));
    match v {
        "today" => day(today),
        "yesterday" => day(today - Duration::days(1)),
        "week" => since(7),
        "month" => since(30),
        "year" => since(365),
        _ => day(NaiveDate::parse_from_str(v, "%Y-%m-%d").ok()?),
    }
}

fn text_term(t: &str, case: bool) -> Option<Term> {
    let t = if case { t.to_string() } else { fold(t) };
    if !t.contains(['*', '?']) {
        return Some(Term::Sub(t));
    }
    let p = format!("^{}$", regex::escape(&t).replace(r"\*", ".*").replace(r"\?", "."));
    Regex::new(&p).ok().map(Term::Re)
}

/// None while the query is incomplete or invalid.
pub fn compile(text: &str, case: bool, regex: bool, filter: usize) -> Option<Groups> {
    let mut groups: Groups = Vec::new();
    if regex && !text.is_empty() {
        let r = RegexBuilder::new(text).case_insensitive(!case).build().ok()?;
        groups.push(vec![(false, Term::Re(r))]);
    } else {
        let mut or = false;
        for token in tokens(text) {
            let Some(t) = token else {
                or = !groups.is_empty();
                continue;
            };
            let (not, t) = match t.strip_prefix('!') {
                Some(rest) => (true, rest),
                None => (false, t.as_str()),
            };
            let (key, val) = t.split_once(':').unwrap_or(("", t));
            let term = match key.to_ascii_lowercase().as_str() {
                "ext" => extensions(val),
                "size" => range(val, size).map(|(a, b)| Term::Size(a, b))?,
                "dm" => range(val, date).map(|(a, b)| Term::Date(a, b))?,
                k @ ("file" | "folder") => {
                    if !val.is_empty() {
                        groups.push(vec![(false, text_term(val, case)?)]);
                    }
                    Term::Folder(k == "folder")
                }
                _ => text_term(t, case)?,
            };
            match groups.last_mut() {
                Some(group) if or => group.push((not, term)),
                _ => groups.push(vec![(not, term)]),
            }
            or = false;
        }
    }
    if filter > 0 {
        groups.push(vec![(false, extensions(FILTERS[filter].1))]);
    }
    Some(groups)
}
