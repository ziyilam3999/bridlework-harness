//! Turns named blocks of lines into hits. Hits hold a name, a line number and a class id, never bytes.
use crate::detect;
use crate::overlay::List;

pub struct Ctx<'a> {
    pub list: &'a List,
    pub testmode: bool,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Hit {
    pub name: String,
    pub line: usize,
    pub class: &'static str,
}

pub fn scan_lines(ctx: &Ctx, name: &str, lines: &[(usize, String)], out: &mut Vec<Hit>) {
    for (n, text) in lines {
        for c in detect::classes_for_line(text.trim_end_matches('\r'), ctx.list) {
            if ctx.testmode && c == "synthetic-test" {
                continue;
            }
            let h = Hit { name: name.to_string(), line: *n, class: c };
            if !out.contains(&h) {
                out.push(h);
            }
        }
    }
}

/// One located hit: the class, the rule id, the line number (from 1) and the byte offset of that line's start. No bytes.
#[derive(Clone, PartialEq, Debug)]
pub struct Loc {
    pub class: &'static str,
    pub rule: &'static str,
    pub line: usize,
    pub offset: usize,
}

/// Text-mode scan with the options of the release scan. Returns the same hits as `scan_text` when `loose_off` is false,
/// plus where each rule fired.
pub fn scan_text_located(ctx: &Ctx, name: &str, text: &str, loose_off: bool) -> (Vec<Hit>, Vec<Loc>) {
    let mut hits: Vec<Hit> = Vec::new();
    let mut locs: Vec<Loc> = Vec::new();
    let mut offset = 0;
    for (i, raw) in text.split_inclusive('\n').enumerate() {
        let start = offset;
        offset += raw.len();
        let line = raw.strip_suffix('\n').unwrap_or(raw).trim_end_matches('\r');
        for (c, rule) in detect::rules_for_line(line, ctx.list, loose_off) {
            if ctx.testmode && c == "synthetic-test" {
                continue;
            }
            let h = Hit { name: name.to_string(), line: i + 1, class: c };
            if !hits.contains(&h) {
                hits.push(h);
            }
            let l = Loc { class: c, rule, line: i + 1, offset: start };
            if !locs.contains(&l) {
                locs.push(l);
            }
        }
    }
    (hits, locs)
}

/// Scan a whole text; lines are numbered from 1.
pub fn scan_text(ctx: &Ctx, name: &str, text: &str) -> Vec<Hit> {
    let lines: Vec<(usize, String)> = text.lines().enumerate().map(|(i, l)| (i + 1, l.to_string())).collect();
    let mut out = Vec::new();
    scan_lines(ctx, name, &lines, &mut out);
    out
}
