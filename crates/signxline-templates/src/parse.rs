use crate::{problem::child, *};
use serde_json::Value;
use std::collections::BTreeSet;

/// Read a version 1 file and validate its declarations and document together.
pub fn parse(json: &[u8]) -> Result<Template, Problems> {
    let mut e = problem::Diagnostics::default();
    let v = read::read(json, &mut e)?;
    if v["version"].as_f64().is_some_and(|x| x > 1.) {
        let mut e = Problems::default();
        e.add(
            "/version",
            Code::Newer,
            "This template was made for a newer signxline.",
        );
        return Err(e);
    }
    schema::validate(&v, &mut e)?;
    let data: Document = serde_json::from_value(v.clone()).map_err(|_| {
        let mut err = Problems::default();
        err.add("", Code::Invalid, "Cannot read this template.");
        err
    })?;
    if !language(&data.language) {
        e.add("/language", Code::Invalid, "Use a BCP 47 language tag.")
    }
    let mut roles = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut vars = BTreeSet::new();
    for (i, r) in data.roles.iter().enumerate() {
        for (k, unique) in [
            ("id", roles.insert(r.id.as_str())),
            ("name", names.insert(&r.name)),
        ] {
            if !unique {
                e.add(
                    &format!("/roles/{i}/{k}"),
                    Code::Duplicate,
                    "Each role needs its own ID and name.",
                )
            }
        }
    }
    for (i, x) in data.variables.iter().enumerate() {
        let p = format!("/variables/{i}");
        if let Some(default) = x.default.as_deref()
            && !default.is_empty()
            && x.display(default).is_none()
        {
            e.add(
                &child(&p, "default"),
                Code::Invalid,
                "The default does not fit the field.",
            )
        }
        if !vars.insert(x.id.as_str()) {
            e.add(
                &child(&p, "id"),
                Code::Duplicate,
                "Each variable needs its own ID.",
            )
        }
        if matches!(
            x.format.as_deref(),
            Some("grouped" | "MMMM D, YYYY" | "D MMMM YYYY")
        ) && !data
            .language
            .split('-')
            .next()
            .is_some_and(|s| s.eq_ignore_ascii_case("en"))
        {
            e.add(
                &child(&p, "format"),
                Code::Invalid,
                "This format needs English.",
            )
        }
    }
    for (i, s) in data.sources.iter().enumerate() {
        if spdx::license_id(&s.licence).is_none() {
            e.add(
                &format!("/sources/{i}/licence"),
                Code::Invalid,
                "Use an SPDX licence identifier.",
            )
        }
    }
    strings(&v, "", &mut e);
    let mut state = Checks {
        roles,
        vars,
        spots: BTreeSet::new(),
        count: 0,
        errors: &mut e,
    };
    state.node(&v["body"], "/body", 0, false);
    e.take_result()?;
    Ok(Template {
        data,
        json: v.to_string().into_bytes(),
    })
}

/// `name` as a document's title, when it can be one: trimmed and cut to the
/// 200 characters a title may have; `None` when nothing is left or it holds
/// control or direction characters.
pub fn document_title(name: &str) -> Option<String> {
    let title: String = name.trim().chars().take(200).collect();
    let title = title.trim_end();
    (!title.is_empty() && safe(title, false)).then(|| title.to_owned())
}

pub(crate) fn safe(s: &str, multi: bool) -> bool {
    // Like drawn values, reject invisible-only text but keep joiners in words.
    if s.chars().all(signxline_core::layout::is_blank) && s.chars().any(|c| !c.is_whitespace()) {
        return false;
    }
    s.chars().all(|c| {
        if multi && matches!(c, '\n' | '\r') {
            return true;
        }
        !c.is_control()
            && !matches!(
                c,
                '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
                    | '\u{115f}' | '\u{1160}' | '\u{2800}' | '\u{3164}' | '\u{ffa0}'
            )
    })
}

fn strings(v: &Value, p: &str, e: &mut problem::Diagnostics) {
    match v {
        Value::String(x) if !safe(x, false) => {
            e.add(p, Code::Invalid, "Remove control or direction characters.")
        }
        Value::Array(a) => {
            for (i, x) in a.iter().enumerate() {
                strings(x, &format!("{p}/{i}"), e)
            }
        }
        Value::Object(m) => {
            for (k, x) in m {
                if k != "default" {
                    strings(x, &child(p, k), e)
                }
            }
        }
        _ => (),
    }
}

struct Checks<'a> {
    roles: BTreeSet<&'a str>,
    vars: BTreeSet<&'a str>,
    spots: BTreeSet<String>,
    count: usize,
    errors: &'a mut problem::Diagnostics,
}

impl Checks<'_> {
    fn node(&mut self, v: &Value, p: &str, depth: u8, header: bool) {
        let a = &v["attrs"];
        let id = a["id"].as_str().unwrap_or_default();
        let kind = v["type"].as_str().unwrap_or_default();
        let children = v["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let depth = depth + u8::from(matches!(kind, "orderedList" | "bulletList"));
        if depth > 6 {
            self.errors
                .add(p, Code::Limit, "Lists can nest only six levels deep.")
        }
        match kind {
            "variable" if !self.vars.contains(id) => self.errors.add(
                &format!("{p}/attrs/id"),
                Code::Reference,
                "Declare this variable first.",
            ),
            "spot" => {
                self.count += 1;
                if self.count > 1000 {
                    self.errors.add(p, Code::Limit, "Use at most 1,000 spots.")
                }
                if header {
                    self.errors
                        .add(p, Code::Invalid, "Repeated headers cannot contain spots.")
                }
                if !self.spots.insert(id.into()) {
                    self.errors.add(
                        &format!("{p}/attrs/id"),
                        Code::Duplicate,
                        "Each spot needs its own ID.",
                    )
                }
                if !self.roles.contains(a["role"].as_str().unwrap_or_default()) {
                    self.errors.add(
                        &format!("{p}/attrs/role"),
                        Code::Reference,
                        "Declare this role first.",
                    )
                }
            }
            "orderedList" => {
                let last = a["start"].as_u64().unwrap_or(1) + children.len() as u64 - 1;
                if matches!(a["type"].as_str(), Some("i" | "I")) && last > 3999 {
                    self.errors
                        .add(p, Code::Invalid, "Roman numbering ends at 3999.")
                }
            }
            "table" => {
                self.table(children, p, depth);
                return;
            }
            _ => (),
        }
        for (i, x) in children.iter().enumerate() {
            self.node(x, &format!("{p}/content/{i}"), depth, header)
        }
    }

    fn table(&mut self, rows: &[Value], p: &str, depth: u8) {
        let mut widths = vec![None; rows[0]["content"].as_array().map_or(0, Vec::len)];
        let mut header = true;
        for (i, row) in rows.iter().enumerate() {
            let path = format!("{p}/content/{i}");
            let Some(cells) = row["content"].as_array() else {
                continue;
            };
            header &= cells.iter().all(|c| c["type"] == "tableHeader");
            if cells.len() != widths.len() {
                self.errors
                    .add(&path, Code::Invalid, "Rows need the same number of cells.")
            }
            for (j, (w, c)) in widths.iter_mut().zip(cells).enumerate() {
                if let Some(n) = c["attrs"]["colwidth"].get(0).and_then(Value::as_u64)
                    && w.replace(n).is_some_and(|old| old != n)
                {
                    self.errors.add(
                        &format!("{path}/content/{j}/attrs/colwidth"),
                        Code::Invalid,
                        "Column widths disagree.",
                    )
                }
            }
            self.node(row, &path, depth, header)
        }
        if widths.iter().any(Option::is_some) && widths.iter().any(Option::is_none) {
            self.errors
                .add(p, Code::Invalid, "Give a width for every column or none.")
        }
    }
}

// RFC 5646 syntax, including private use and grandfathered tags.
pub(crate) fn language(tag: &str) -> bool {
    let lower = tag.to_ascii_lowercase();
    const LEGACY: &str = "en-gb-oed i-ami i-bnn i-default i-enochian i-hak i-klingon i-lux i-mingo i-navajo i-pwn i-tao i-tay i-tsu sgn-be-fr sgn-be-nl sgn-ch-de";
    if LEGACY.split_whitespace().any(|x| x == lower) {
        return true;
    }
    if lower
        .split('-')
        .any(|s| s.is_empty() || s.len() > 8 || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return false;
    }
    let mut parts = lower.split('-').peekable();
    let alpha = |s: &str| s.bytes().all(|b| b.is_ascii_alphabetic());
    let first = parts.next().unwrap_or_default();
    if first == "x" {
        return parts.next().is_some();
    }
    if first.len() < 2 || !alpha(first) {
        return false;
    }
    if first.len() <= 3 {
        for _ in 0..3 {
            if parts.next_if(|s| s.len() == 3 && alpha(s)).is_none() {
                break;
            }
        }
    }
    parts.next_if(|s| s.len() == 4 && alpha(s));
    parts.next_if(|s| {
        s.len() == 2 && alpha(s) || s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit())
    });
    let mut seen = BTreeSet::new();
    while let Some(x) =
        parts.next_if(|s| s.len() >= 5 || s.len() == 4 && s.as_bytes()[0].is_ascii_digit())
    {
        if !seen.insert(x) {
            return false;
        }
    }
    while let Some(x) = parts.next() {
        if x == "x" {
            return parts.next().is_some();
        }
        if x.len() != 1 || !seen.insert(x) || parts.next_if(|s| s.len() > 1).is_none() {
            return false;
        }
        while parts.next_if(|s| s.len() > 1).is_some() {}
    }
    true
}
