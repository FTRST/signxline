use Block::*;
use signxline_fonts::Fonts;
use signxline_templates::*;
use time::OffsetDateTime;
const DATE: OffsetDateTime = OffsetDateTime::UNIX_EPOCH;
fn fonts() -> Fonts {
    Fonts::load(Some(std::path::Path::new(
        "../signxline-fonts/tests/fixtures",
    )))
    .unwrap()
}
fn example() -> Template {
    parse(include_bytes!(
        "../../../docs/template-format/example.sxl.json"
    ))
    .unwrap()
}
fn filled() -> Filled {
    example()
        .fill(&Values::from([
            ("a".into(), "Cedar".into()),
            ("b".into(), "Birch".into()),
        ]))
        .unwrap()
}
fn text(t: &str) -> FilledInline {
    FilledInline::Text {
        text: t.into(),
        marks: vec![],
    }
}
fn para(t: &str) -> FilledBlock {
    Block::Paragraph {
        attrs: Default::default(),
        content: vec![text(t)],
    }
}
fn save(name: &str, data: &[u8]) {
    if let Some(path) = std::env::var_os("P22_REPORTS") {
        std::fs::write(std::path::PathBuf::from(path).join(name), data).unwrap()
    }
}
#[test]
fn letter() {
    let r = render(&filled(), &fonts(), DATE).unwrap();
    assert_eq!((r.pages, r.spots.len()), (1, 4));
    save("p22-example.pdf", &r.pdf);
    let pdf = lopdf::Document::load_mem(&r.pdf).unwrap();
    assert_eq!(pdf.get_pages().len(), 1);
    assert!(pdf.catalog().unwrap().has(b"StructTreeRoot"));
    assert!(pdf.extract_text(&[1]).unwrap().contains("Cedar"));
    let doc = signxline_pdf::Document::open(r.pdf).unwrap();
    assert_eq!((doc.pages()[0].width, doc.pages()[0].height), (612., 792.));
    let page = pdf.get_pages()[&1];
    let stream = String::from_utf8_lossy(&pdf.get_page_content(page)).into_owned();
    for spot in r.spots {
        let base = spot.y + spot.height;
        assert!(stream.contains(&format!(
            "{} {}.75 m {} {}.75 l {} {}.25 l",
            spot.x,
            base + 1,
            spot.x + spot.width,
            base + 1,
            spot.x + spot.width,
            base + 2
        )));
    }
}
#[test]
fn boundaries() {
    let mut f = filled();
    let fonts = fonts();
    let keep = f.body.pop().unwrap();
    f.body = vec![para(""); 29];
    f.body.push(keep);
    let r = render(&f, &fonts, DATE).unwrap();
    assert!(r.spots.iter().all(|s| s.page == 2));
    f.body = vec![keep_for_role("duplicate"), keep_for_role("duplicate")];
    assert!(render(&f, &fonts, DATE).is_err());
    f.body = vec![para(&"a".repeat(2 * 1024 * 1024 + 1))];
    assert!(matches!(
        render(&f, &fonts, DATE),
        Err(RenderError::Invalid)
    ));
    f.body = vec![PageBreak; 500];
    assert!(matches!(render(&f, &fonts, DATE), Err(RenderError::Pages)));
    f.body = vec![Table {
        content: vec![TableRow { content: vec![] }],
    }];
    assert!(render(&f, &fonts, DATE).is_err());
    f.body = vec![para("x")];
    f.page.margin = f64::NAN;
    assert!(render(&f, &fonts, DATE).is_err());
}
fn row(t: &str, header: bool) -> FilledBlock {
    let content = vec![para(t)];
    TableRow {
        content: vec![if header {
            TableHeader {
                attrs: Default::default(),
                content,
            }
        } else {
            TableCell {
                attrs: Default::default(),
                content,
            }
        }],
    }
}
#[test]
fn all() {
    let mut f = filled();
    f.page.size = PageSize::A4;
    f.body.truncate(1);
    f.body.push(para("علي   Agreement   علي"));
    f.body.push(HorizontalRule);
    for kind in [
        SpotKind::Sign,
        SpotKind::Initial,
        SpotKind::Name,
        SpotKind::Company,
        SpotKind::Title,
        SpotKind::Email,
        SpotKind::Checkbox,
        SpotKind::Text,
        SpotKind::Date,
    ] {
        let label = format!("{kind:?}");
        f.body.push(KeepTogether {
            content: vec![Block::Paragraph {
                attrs: Default::default(),
                content: vec![
                    text(&format!("{label}   ")),
                    FilledInline::Spot {
                        attrs: Spot {
                            id: label.to_lowercase(),
                            role: "a".into(),
                            kind,
                            label: matches!(kind, SpotKind::Text | SpotKind::Checkbox)
                                .then_some(label),
                            required: None,
                            width: None,
                        },
                    },
                ],
            }],
        });
    }
    let content: Vec<_> = (1..36)
        .map(|n| ListItem {
            content: vec![para(&format!("Review item {n}"))],
        })
        .collect();
    f.body.push(BulletList {
        content: content.clone(),
    });
    f.body.push(OrderedList {
        attrs: Default::default(),
        content,
    });
    f.body.push(PageBreak);
    let mut rows = vec![row("Description", true)];
    rows.extend((1..36).map(|i| row(&format!("Service {i}"), false)));
    f.body.push(Table { content: rows });
    let fonts = fonts();
    let r = render(&f, &fonts, DATE).unwrap();
    assert_eq!(r.spots.len(), 9);
    let pdf = lopdf::Document::load_mem(&r.pdf).unwrap();
    for n in r.pages - 1..=r.pages {
        assert!(pdf.extract_text(&[n]).unwrap().contains("Description"))
    }
    let doc = signxline_pdf::Document::open(r.pdf.clone()).unwrap();
    assert_eq!((doc.pages()[0].width, doc.pages()[0].height), (595., 842.));
    assert_eq!(
        pdf.objects
            .values()
            .filter(|o| o
                .as_dict()
                .and_then(|d| d.get(b"S"))
                .and_then(|v| v.as_name())
                .ok()
                == Some(b"TH"))
            .count(),
        1
    );
    save("p22-all.pdf", &r.pdf);
    f.body = vec![Table {
        content: vec![row("Description", true), row(&"word ".repeat(2000), false)],
    }];
    assert!(render(&f, &fonts, DATE).unwrap().pages > 1);
    let mut draft = example().preview(&Values::new()).unwrap();
    draft.body = f.body;
    let pdf = lopdf::Document::load_mem(&render_draft(&draft, &fonts, DATE).unwrap()).unwrap();
    for n in pdf.get_pages().keys() {
        assert!(pdf.extract_text(&[*n]).unwrap().contains("DRAFT"))
    }
}

#[test]
fn same_bytes_across_processes() {
    use std::{io::Write, process::Command};
    let bytes = render(&filled(), &fonts(), DATE).unwrap().pdf;
    if std::env::var_os("SXL_CHILD_PDF").is_some() {
        std::io::stdout().write_all(&bytes).unwrap();
        return;
    }
    let child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "same_bytes_across_processes", "--nocapture"])
        .env("SXL_CHILD_PDF", "1")
        .output()
        .unwrap();
    assert!(child.status.success());
    let start = child.stdout.windows(5).position(|s| s == b"%PDF-").unwrap();
    assert!(child.stdout[start..].starts_with(&bytes));
}

#[test]
fn mixed_spots_stay_clear() {
    let fonts = fonts();
    let mut f = filled();
    let mut seed = 13241u32;
    let mut next = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as usize
    };
    for n in 0..200 {
        f.page.margin = 36. + (next() % 109) as f64;
        f.footer.page_numbers = false;
        let mut content = vec![];
        for i in 0..4 {
            content.push(text(&"word ".repeat(next() % 9 + 1)));
            let kind = [
                SpotKind::Checkbox,
                SpotKind::Sign,
                SpotKind::Date,
                SpotKind::Initial,
            ][next() / 256 % 4];
            content.push(FilledInline::Spot {
                attrs: Spot {
                    id: format!("field{i}"),
                    role: "a".into(),
                    kind,
                    label: (kind == SpotKind::Checkbox).then(|| "Check".into()),
                    required: None,
                    width: None,
                },
            });
        }
        f.body = vec![Block::Paragraph {
            attrs: signxline_templates::Paragraph {
                text_align: Some([Align::Left, Align::Center, Align::Right][next() % 3]),
            },
            content,
        }];
        let r = render(&f, &fonts, DATE).unwrap_or_else(|e| panic!("{n}: {e}"));
        assert_eq!(r.spots.len(), 4);
        let doc = signxline_pdf::Document::open(r.pdf).unwrap();
        let glyphs = doc.text().unwrap();
        let m = f.page.margin as u32;
        for (i, s) in r.spots.iter().enumerate() {
            assert!(s.x >= m && s.y >= m && s.x + s.width <= 612 - m && s.y + s.height <= 792 - m);
            for other in &r.spots[..i] {
                assert!(
                    s.x + s.width <= other.x
                        || other.x + other.width <= s.x
                        || s.y + s.height <= other.y
                        || other.y + other.height <= s.y
                )
            }
            // A space may hang over the end of its line.
            for g in glyphs[0]
                .glyphs
                .iter()
                .filter(|g| !g.text.trim().is_empty())
            {
                let b = g.bounds;
                assert!(b.x >= f.page.margin - 0.01 && b.x + b.width <= 612.01 - f.page.margin);
                assert!(
                    b.x + b.width <= s.x as f64 + 0.01
                        || b.x + 0.01 >= (s.x + s.width) as f64
                        || b.y + b.height <= s.y as f64 + 0.01
                        || b.y + 0.01 >= (s.y + s.height) as f64
                );
            }
        }
    }
}

#[test]
fn page_edges() {
    let mut f = filled();
    let fonts = fonts();
    f.footer.page_numbers = false;
    let heading = f.body.remove(0);
    for (before, expected) in [(40, 2), (41, 2), (42, 2)] {
        let mut content = vec![text("first")];
        for t in ["second", "third", "fourth"] {
            content.extend([FilledInline::HardBreak, text(t)])
        }
        f.body = vec![
            Block::Paragraph {
                attrs: Default::default(),
                content: vec![FilledInline::HardBreak; before - 1],
            },
            Block::Paragraph {
                attrs: Default::default(),
                content,
            },
        ];
        let r = render(&f, &fonts, DATE).unwrap();
        let pdf = lopdf::Document::load_mem(&r.pdf).unwrap();
        let second = pdf.extract_text(&[2]).unwrap();
        assert_eq!(r.pages, expected);
        assert!(!second.contains("fourth") || second.contains("third"));
        assert_eq!(second.contains("first"), second.contains("second"));
        f.body.insert(1, heading.clone());
        let pdf = lopdf::Document::load_mem(&render(&f, &fonts, DATE).unwrap().pdf).unwrap();
        let first = pdf.extract_text(&[1]).unwrap();
        assert!(!first.contains("Mutual") || first.contains("second"));
    }
}

#[test]
fn tags_follow_cells_not_paint_order() {
    fn visit(doc: &lopdf::Document, obj: &lopdf::Object, ids: &mut Vec<i64>) {
        match obj {
            lopdf::Object::Reference(id) => visit(doc, doc.get_object(*id).unwrap(), ids),
            lopdf::Object::Dictionary(d) => visit(doc, d.get(b"K").unwrap(), ids),
            lopdf::Object::Array(kids) => {
                for kid in kids {
                    visit(doc, kid, ids)
                }
            }
            lopdf::Object::Integer(i) => ids.push(*i),
            _ => panic!("unexpected structure child"),
        }
    }
    let mut f = filled();
    f.footer.page_numbers = false;
    let cell = |s: &str, t: &str| TableCell {
        attrs: Default::default(),
        content: vec![Block::Paragraph {
            attrs: Default::default(),
            content: vec![text(s), FilledInline::HardBreak, text(t)],
        }],
    };
    f.body = vec![Table {
        content: vec![TableRow {
            content: vec![cell("A", "B"), cell("C", "D")],
        }],
    }];
    let pdf = lopdf::Document::load_mem(&render(&f, &fonts(), DATE).unwrap().pdf).unwrap();
    let mut ids = vec![];
    visit(
        &pdf,
        pdf.catalog().unwrap().get(b"StructTreeRoot").unwrap(),
        &mut ids,
    );
    let painted: Vec<_> = pdf
        .extract_text(&[1])
        .unwrap()
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    assert_eq!(painted.len(), 4);
    assert_eq!(
        ids.iter().map(|i| painted[*i as usize]).collect::<String>(),
        "ABCD"
    );
}

#[test]
fn malformed_and_extreme() {
    let mut f = filled();
    let fonts = fonts();
    for b in [
        Block::Heading {
            attrs: signxline_templates::Heading {
                level: 0,
                text_align: None,
            },
            content: vec![],
        },
        KeepTogether {
            content: vec![KeepTogether {
                content: vec![para("x")],
            }],
        },
        para(&format!("a{}", "\u{301}".repeat(5000))),
        Table {
            content: vec![TableRow {
                content: vec![TableCell {
                    attrs: Cell {
                        colwidth: Some(vec![0]),
                        colspan: 1,
                        rowspan: 1,
                    },
                    content: vec![para("x")],
                }],
            }],
        },
    ] {
        f.body = vec![b];
        let decoded: Filled = serde_json::from_value(serde_json::to_value(&f).unwrap()).unwrap();
        assert!(render(&decoded, &fonts, DATE).is_err());
    }
}

#[test]
fn nested_lists_and_long_markers() {
    let fonts = fonts();
    let mut f = filled();
    f.page.font_size = 16.;
    let mut inner = OrderedList {
        attrs: Ordered {
            start: Some(3888),
            style: Some("I".into()),
        },
        content: vec![ListItem {
            content: vec![para("end")],
        }],
    };
    for _ in 0..5 {
        inner = BulletList {
            content: vec![ListItem {
                content: vec![para("item"), inner],
            }],
        }
    }
    f.body = vec![inner];
    let pdf = lopdf::Document::load_mem(&render(&f, &fonts, DATE).unwrap().pdf).unwrap();
    let text = pdf.extract_text(&[1]).unwrap();
    for marker in ["•", "◦", "▪", "MMMDCCCLXXXVIII."] {
        assert!(text.contains(marker), "{text}")
    }
}

#[test]
fn adjacent_rows_move_with_their_header() {
    let fonts = fonts();
    let mut f = filled();
    let table = Table {
        content: vec![row("Header", true), row("Data", false)],
    };
    for (n, page) in [(40, 1), (41, 2)] {
        f.body = vec![
            Block::Paragraph {
                attrs: Default::default(),
                content: vec![FilledInline::HardBreak; n - 1],
            },
            table.clone(),
        ];
        let r = render(&f, &fonts, DATE).unwrap();
        let pdf = lopdf::Document::load_mem(&r.pdf).unwrap();
        let t = pdf.extract_text(&[page]).unwrap();
        assert!(t.contains("Header") && t.contains("Data"), "{n} {t}");
    }
}

fn keep_for_role(id: &str) -> FilledBlock {
    Block::Paragraph {
        attrs: Default::default(),
        content: vec![FilledInline::Spot {
            attrs: Spot {
                id: id.into(),
                role: "a".into(),
                kind: SpotKind::Sign,
                label: None,
                required: None,
                width: None,
            },
        }],
    }
}

/// A paragraph of short lines: "a1", "a2" and so on.
fn tall(name: &str, lines: usize) -> FilledBlock {
    let mut content = vec![text(&format!("{name}1"))];
    for n in 2..=lines {
        content.extend([FilledInline::HardBreak, text(&format!("{name}{n}"))]);
    }
    Block::Paragraph {
        attrs: Default::default(),
        content,
    }
}

fn cell(content: Vec<FilledBlock>, header: bool) -> FilledBlock {
    let attrs = Cell::default();
    if header {
        TableHeader { attrs, content }
    } else {
        TableCell { attrs, content }
    }
}

/// The words of each page, in the order of drawing.
fn words(f: &Filled) -> Vec<Vec<String>> {
    let done = render(f, &fonts(), DATE).unwrap();
    let pdf = lopdf::Document::load_mem(&done.pdf).unwrap();
    (1..=done.pages)
        .map(|n| pdf.extract_text(&[n]).unwrap())
        .map(|t| t.split_whitespace().map(str::to_owned).collect())
        .collect()
}

/// A Letter page with 72 points around, no page numbers, and this text size.
fn sized(size: f64, body: Vec<FilledBlock>) -> Filled {
    let mut f = filled();
    f.footer.page_numbers = false;
    f.page.margin = 72.;
    f.page.font_size = size;
    f.body = body;
    f
}

#[test]
fn a_heading_goes_with_all_that_its_lines_take_along() {
    let heading = Block::Heading {
        attrs: signxline_templates::Heading {
            level: 3,
            text_align: None,
        },
        content: vec![text("Signatures")],
    };
    let keep = KeepTogether {
        content: vec![tall("k", 3), keep_for_role("s")],
    };
    let table = Table {
        content: vec![TableRow {
            content: vec![cell(vec![tall("t", 6)], false)],
        }],
    };
    for next in [keep, table] {
        for before in 30..=46 {
            let f = sized(10., vec![tall("b", before), heading.clone(), next.clone()]);
            let pages = words(&f);
            let last = pages.last().unwrap();
            let together = last.contains(&"Signatures".into())
                == (last.contains(&"k1".into()) || last.contains(&"t1".into()));
            assert!(together, "{before}: {pages:?}");
        }
    }
}

#[test]
fn a_row_that_fits_a_page_stays_whole() {
    let rows = |header, body| Table {
        content: vec![
            TableRow {
                content: vec![cell(vec![tall("h", header)], true)],
            },
            TableRow {
                content: vec![cell(vec![tall("r", body)], false)],
            },
        ],
    };
    // Not with its header: then that isn't repeated.
    let pages = words(&sized(10., vec![rows(8, 40)]));
    assert_eq!((pages.len(), pages[0].len(), pages[1].len()), (2, 8, 40));
    // A header that fills the page, and one that is higher than it.
    for header in [47, 60] {
        let pages = words(&sized(10., vec![rows(header, 1)]));
        assert_eq!(pages.concat().len(), header + 1, "{pages:?}");
        assert_eq!(pages.last().unwrap().last().unwrap(), "r1");
    }
    // A row higher than a page has its header on each.
    let pages = words(&sized(10., vec![rows(2, 100)]));
    assert!(pages.len() > 2 && pages.iter().all(|p| p[..2] == ["h1", "h2"]));
}

#[test]
fn what_fits_exactly_fits() {
    // 40 lines of 16.2 points are 648, all that the margins leave.
    for (lines, count) in [(40, 1), (41, 2)] {
        let body = vec![KeepTogether {
            content: vec![tall("a", lines)],
        }];
        assert_eq!(words(&sized(12., body)).len(), count);
    }
}

#[test]
fn a_split_row_keeps_two_lines_of_its_paragraph() {
    let table = Table {
        content: vec![TableRow {
            content: vec![cell(vec![tall("t", 60)], false)],
        }],
    };
    for before in 38..=47 {
        let pages = words(&sized(10., vec![tall("b", before), table.clone()]));
        for page in &pages {
            let lines = page.iter().filter(|w| w.starts_with('t')).count();
            assert_ne!(lines, 1, "{before}: {pages:?}");
        }
    }
}

#[test]
fn stored_documents_are_bounded_before_any_layout() {
    let breaks = |n| Block::Paragraph {
        attrs: Default::default(),
        content: vec![FilledInline::HardBreak; n],
    };
    let draw = |body| render(&sized(10., body), &fonts(), DATE);
    assert!(matches!(
        draw(vec![breaks(100_001)]),
        Err(RenderError::Invalid)
    ));
    assert!(matches!(
        draw(vec![breaks(49_000), breaks(49_000)]),
        Err(RenderError::Pages)
    ));
}

#[test]
fn a_header_cell_beside_values_names_its_row() {
    let table = Table {
        content: vec![
            TableRow {
                content: vec![cell(vec![para("Field")], true), cell(vec![para("V")], true)],
            },
            TableRow {
                content: vec![cell(vec![para("Sum")], true), cell(vec![para("5")], false)],
            },
        ],
    };
    let done = render(&sized(10., vec![table]), &fonts(), DATE).unwrap();
    let pdf = lopdf::Document::load_mem(&done.pdf).unwrap();
    let scopes = |name: &str| {
        let all = pdf.objects.values().filter_map(|o| o.as_dict().ok());
        all.filter(|d| {
            let direct = |a: &lopdf::Object| {
                a.as_dict()
                    .and_then(|a| a.get(b"Scope"))
                    .and_then(|s| s.as_name())
                    .is_ok_and(|s| s == name.as_bytes())
            };
            d.get(b"A").is_ok_and(|a| match a {
                lopdf::Object::Array(list) => list.iter().any(direct),
                other => direct(other),
            })
        })
        .count()
    };
    assert_eq!((scopes("Column"), scopes("Row")), (2, 1));
}

fn heading(t: &str) -> FilledBlock {
    Block::Heading {
        attrs: signxline_templates::Heading {
            level: 3,
            text_align: None,
        },
        content: vec![text(t)],
    }
}

fn page_of(pages: &[Vec<String>], word: &str) -> usize {
    pages
        .iter()
        .position(|p| p.iter().any(|w| w == word))
        .unwrap()
}

#[test]
fn a_heading_that_ends_a_group_has_its_lines_too() {
    for before in 36..=47 {
        let group = KeepTogether {
            content: vec![para("group"), heading("Title")],
        };
        let f = sized(10., vec![tall("b", before), group, tall("k", 4)]);
        let pages = words(&f);
        let at = |w| page_of(&pages, w);
        assert_eq!(at("group"), at("Title"), "{before}: {pages:?}");
        assert_eq!(at("Title"), at("k2"), "{before}: {pages:?}");
    }
}

#[test]
fn a_heading_doesnt_move_for_a_row_that_leaves_it_anyway() {
    // The row fills a page, so that the heading can't be on it.
    let table = Table {
        content: vec![TableRow {
            content: vec![cell(vec![tall("t", 47)], false)],
        }],
    };
    let pages = words(&sized(10., vec![tall("b", 40), heading("Title"), table]));
    assert_eq!(pages.len(), 2, "{pages:?}");
    assert_eq!(page_of(&pages, "Title"), 0);
}

#[test]
fn all_pages_of_a_row_have_the_header_or_none() {
    let mut content = vec![tall("r", 70)];
    content.push(keep_for_role("s"));
    content.push(tall("q", 70));
    for header in 1..=30 {
        let table = Table {
            content: vec![
                TableRow {
                    content: vec![cell(vec![tall("h", header)], true)],
                },
                TableRow {
                    content: vec![cell(content.clone(), false)],
                },
            ],
        };
        let pages = words(&sized(10., vec![table]));
        let with = pages[1..].iter().filter(|p| p[0] == "h1").count();
        assert!(with == 0 || with == pages.len() - 1, "{header}: {pages:?}");
        assert!(header > 10 || with > 0);
        assert!(header < 25 || with == 0);
    }
}

#[test]
fn debugging_shows_nothing_of_the_contract() {
    let done = render(&sized(10., vec![para("Zebra")]), &fonts(), DATE).unwrap();
    let shown = format!("{done:?}");
    assert!(shown.contains("pages: 1") && shown.len() < 80, "{shown}");
}

fn spanning(content: Vec<FilledBlock>, colspan: u16) -> FilledBlock {
    TableCell {
        attrs: Cell {
            colwidth: None,
            colspan,
            rowspan: 1,
        },
        content,
    }
}

#[test]
fn a_merged_cell_spans_its_columns() {
    // Long text in a cell of four columns takes about a quarter of the
    // lines it takes in a cell of one, so the paragraph after it comes
    // pages earlier.
    let long = vec![para(&"word ".repeat(400))];
    let header = || TableRow {
        content: ["A", "B", "C", "D"]
            .iter()
            .map(|t| cell(vec![para(t)], true))
            .collect(),
    };
    let table = |merged: bool| Table {
        content: vec![
            header(),
            TableRow {
                content: if merged {
                    vec![spanning(long.clone(), 4)]
                } else {
                    let mut row = vec![spanning(long.clone(), 1)];
                    row.extend((0..3).map(|_| cell(vec![para("")], false)));
                    row
                },
            },
        ],
    };
    let end = |merged| page_of(&words(&sized(10., vec![table(merged), para("End")])), "End");
    let (merged, single) = (end(true), end(false));
    assert!(merged == 0 && single >= 2, "{merged} {single}");
}

#[test]
fn a_merged_cell_is_tagged_with_its_span() {
    // A screen reader learns from the tag which columns a merged cell covers.
    let table = Table {
        content: vec![
            TableRow {
                content: vec![cell(vec![para("A")], true), cell(vec![para("B")], true)],
            },
            TableRow {
                content: vec![spanning(vec![para("x")], 2)],
            },
        ],
    };
    let done = render(&sized(10., vec![table]), &fonts(), DATE).unwrap();
    let pdf = lopdf::Document::load_mem(&done.pdf).unwrap();
    let spans: Vec<i64> = pdf
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter_map(|d| d.get(b"A").ok())
        .flat_map(|a| match a {
            lopdf::Object::Array(list) => list.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|a| a.as_dict().ok()?.get(b"ColSpan").ok()?.as_i64().ok())
        .collect();
    assert_eq!(spans, vec![2]);
}

#[test]
fn merged_cells_must_fill_the_grid() {
    let fonts = fonts();
    let two = TableRow {
        content: vec![cell(vec![para("a")], false), cell(vec![para("b")], false)],
    };
    let with = |second: Vec<FilledBlock>| {
        sized(
            10.,
            vec![Table {
                content: vec![two.clone(), TableRow { content: second }],
            }],
        )
    };
    // Two columns, filled by one cell spanning both: laid out.
    assert!(render(&with(vec![spanning(vec![para("x")], 2)]), &fonts, DATE).is_ok());
    // Spanning more or fewer columns than the table has, or none.
    for span in [0, 1, 3] {
        assert!(render(&with(vec![spanning(vec![para("x")], span)]), &fonts, DATE).is_err());
    }
    // A width for each spanned column, no more and no fewer.
    let widths = |w: Vec<u32>| TableCell {
        attrs: Cell {
            colwidth: Some(w),
            colspan: 2,
            rowspan: 1,
        },
        content: vec![para("x")],
    };
    assert!(render(&with(vec![widths(vec![1, 2])]), &fonts, DATE).is_ok());
    assert!(render(&with(vec![widths(vec![1])]), &fonts, DATE).is_err());
    assert!(render(&with(vec![widths(vec![1, 2, 3])]), &fonts, DATE).is_err());
    // More than 12 columns through spans.
    let wide = sized(
        10.,
        vec![Table {
            content: vec![TableRow {
                content: vec![spanning(vec![para("x")], 12), spanning(vec![para("y")], 1)],
            }],
        }],
    );
    assert!(render(&wide, &fonts, DATE).is_err());
}

fn down(content: Vec<FilledBlock>, rowspan: u16) -> FilledBlock {
    TableCell {
        attrs: Cell {
            rowspan,
            ..Default::default()
        },
        content,
    }
}

fn tr(content: Vec<FilledBlock>) -> FilledBlock {
    TableRow { content }
}

#[test]
fn rows_joined_by_a_merged_cell_stay_on_one_page() {
    // Three rows joined by a cell spanning them never start on one page
    // and end on the next, wherever the table falls.
    let table = Table {
        content: vec![
            tr(vec![
                down(vec![tall("s", 3)], 3),
                cell(vec![para("r1")], false),
            ]),
            tr(vec![cell(vec![para("r2")], false)]),
            tr(vec![cell(vec![para("r3")], false)]),
        ],
    };
    let mut split = false;
    for before in 36..=48 {
        let pages = words(&sized(10., vec![tall("b", before), table.clone()]));
        let at = |w| page_of(&pages, w);
        assert!(
            at("r1") == at("r3") && at("s1") == at("s3"),
            "{before}: {pages:?}"
        );
        split |= at("r1") > at("b1");
    }
    // Some of those positions had to move the rows to the next page.
    assert!(split);
}

#[test]
fn a_cell_spanning_rows_adds_lines_to_its_last_row() {
    // A long cell spanning two short rows pushes what follows the table
    // down, as far as its text reaches.
    let table = |lines| Table {
        content: vec![
            tr(vec![
                down(vec![tall("s", lines)], 2),
                cell(vec![para("r1")], false),
            ]),
            tr(vec![cell(vec![para("r2")], false)]),
        ],
    };
    let end = |lines| {
        let body = vec![tall("b", 5), table(lines), para("End")];
        page_of(&words(&sized(10., body)), "End")
    };
    let (short, long) = (end(2), end(40));
    assert!(short == 0 && long == 1, "{short} {long}");
}

#[test]
fn spans_must_fit_the_grid_exactly() {
    let fonts = fonts();
    let draw =
        |rows: Vec<FilledBlock>| render(&sized(10., vec![Table { content: rows }]), &fonts, DATE);
    let c = |t: &str| cell(vec![para(t)], false);
    // | a | b |
    // |   | c |
    assert!(
        draw(vec![
            tr(vec![down(vec![para("a")], 2), c("b")]),
            tr(vec![c("c")])
        ])
        .is_ok()
    );
    // A span below the last row.
    assert!(draw(vec![tr(vec![down(vec![para("a")], 2), c("b")])]).is_err());
    // The row below has one cell too many: it would stick out.
    assert!(
        draw(vec![
            tr(vec![down(vec![para("a")], 2), c("b")]),
            tr(vec![c("c"), c("d")])
        ])
        .is_err()
    );
    // A cell across two columns would overlap the span coming down into
    // the second.
    let wide = TableCell {
        attrs: Cell {
            colspan: 2,
            ..Default::default()
        },
        content: vec![para("x")],
    };
    assert!(
        draw(vec![
            tr(vec![c("a"), down(vec![para("b")], 2), c("c")]),
            tr(vec![wide, c("y")]),
        ])
        .is_err()
    );
    // A hole: the row below has no cell beside the span.
    assert!(draw(vec![tr(vec![down(vec![para("a")], 2), c("b")]), tr(vec![])]).is_err());
    // A row covered entirely from above is fine.
    assert!(
        draw(vec![
            tr(vec![down(vec![para("a")], 2), down(vec![para("b")], 2)]),
            tr(vec![]),
            tr(vec![c("c"), c("d")]),
        ])
        .is_ok()
    );
    // A span of none.
    assert!(draw(vec![tr(vec![down(vec![para("a")], 0), c("b")])]).is_err());
}

#[test]
fn rows_joined_taller_than_a_page_are_refused() {
    let fonts = fonts();
    let table = |lines| Table {
        content: vec![
            tr(vec![
                down(vec![tall("s", lines)], 2),
                cell(vec![para("r1")], false),
            ]),
            tr(vec![cell(vec![para("r2")], false)]),
        ],
    };
    assert!(render(&sized(10., vec![table(40)]), &fonts, DATE).is_ok());
    assert!(matches!(
        render(&sized(10., vec![table(120)]), &fonts, DATE),
        Err(RenderError::Invalid)
    ));
}

#[test]
fn a_cell_spanning_rows_is_tagged_with_its_span() {
    let table = Table {
        content: vec![
            tr(vec![down(vec![para("a")], 2), cell(vec![para("b")], false)]),
            tr(vec![cell(vec![para("c")], false)]),
        ],
    };
    let done = render(&sized(10., vec![table]), &fonts(), DATE).unwrap();
    let pdf = lopdf::Document::load_mem(&done.pdf).unwrap();
    let spans: Vec<(i64, bool)> = pdf
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter_map(|d| d.get(b"A").ok())
        .flat_map(|a| match a {
            lopdf::Object::Array(list) => list.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|a| {
            let a = a.as_dict().ok()?;
            Some((a.get(b"RowSpan").ok()?.as_i64().ok()?, a.has(b"ColSpan")))
        })
        .collect();
    assert_eq!(spans, vec![(2, false)]);
}

/// A small random number source, the same on every run.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn random_grids_keep_every_cell_and_each_joined_group_on_one_page() {
    // Tables of random cells spanning columns and rows, after paragraphs of
    // random length so that they fall across page ends: each cell's text is
    // drawn once, and the rows a cell spans are on one page.
    let mut dice = Dice(0x5eed_1160);
    let mut repeats = 0;
    for round in 0..150 {
        let (columns, rows) = (1 + dice.roll(5), 1 + dice.roll(10));
        // Where each cell starts and how far it reaches.
        let mut placed = vec![];
        let mut taken = vec![vec![false; columns]; rows];
        let mut table = vec![];
        // Some tables have a header row, repeated on the pages it reaches.
        let header = rows > 1 && dice.roll(2) == 0;
        for r in 0..rows {
            let mut row = vec![];
            let mut c = 0;
            while c < columns {
                if taken[r][c] {
                    c += 1;
                    continue;
                }
                let free = (c..columns).take_while(|&k| !taken[r][k]).count();
                let across = 1 + dice.roll(free.min(3));
                let down = if header && r == 0 {
                    1
                } else {
                    1 + dice.roll((rows - r).min(3))
                };
                for line in &mut taken[r..r + down] {
                    line[c..c + across].fill(true)
                }
                let name = format!("t{r}x{c}y");
                let lines = 1 + dice.roll(3);
                let attrs = Cell {
                    colwidth: None,
                    colspan: across as u16,
                    rowspan: down as u16,
                };
                let content = vec![tall(&name, lines)];
                row.push(if header && r == 0 {
                    TableHeader { attrs, content }
                } else {
                    TableCell { attrs, content }
                });
                placed.push((r, down, name, lines));
                c += across
            }
            table.push(tr(row))
        }
        let before = dice.roll(60);
        let mut body = vec![Table { content: table }];
        if before > 0 {
            body.insert(0, tall("b", before))
        }
        let pages = words(&sized(10., body));
        let all: Vec<&String> = pages.iter().flatten().collect();
        let mut page = std::collections::HashMap::new();
        let mut repeated = 0;
        for (row, _, name, lines) in &placed {
            for n in 1..=*lines {
                let word = format!("{name}{n}");
                let times = all.iter().filter(|w| ***w == word).count();
                if header && *row == 0 {
                    // Once on the first page of the table, once more on
                    // some of the pages after it.
                    assert!(times >= 1, "round {round}: {word} in {pages:?}");
                } else {
                    assert_eq!(times, 1, "round {round}: {word} in {pages:?}");
                }
                page.insert(word.clone(), page_of(&pages, &word));
            }
        }
        // The groups of rows joined by spans, as in the layout.
        let mut first = 0;
        while first < rows {
            let mut last = first + 1;
            let mut r = first;
            while r < last {
                for (row, down, ..) in &placed {
                    if *row == r {
                        last = last.max(r + down)
                    }
                }
                r += 1
            }
            if last - first > 1 {
                let on: std::collections::HashSet<usize> = placed
                    .iter()
                    .filter(|(row, ..)| (first..last).contains(row))
                    .flat_map(|(_, _, name, lines)| {
                        (1..=*lines)
                            .map(|n| page[&format!("{name}{n}")])
                            .collect::<Vec<_>>()
                    })
                    .collect();
                assert_eq!(on.len(), 1, "round {round}: rows {first}..{last} {pages:?}");
            }
            first = last
        }
        // A small header is drawn again on each page the rows reach.
        if header {
            let heads: Vec<String> = placed
                .iter()
                .filter(|(row, ..)| *row == 0)
                .flat_map(|(_, _, name, lines)| (1..=*lines).map(move |n| format!("{name}{n}")))
                .collect();
            let start = page[&heads[0]];
            let end = page.values().copied().max().unwrap();
            for (n, words) in pages.iter().enumerate().take(end + 1).skip(start + 1) {
                assert!(
                    heads.iter().all(|h| words.contains(h)),
                    "round {round}: page {n} {pages:?}"
                );
                repeated += 1
            }
        }
        repeats += repeated;
    }
    // Some tables with a header went on to another page.
    assert!(repeats >= 5, "{repeats}");
}

#[test]
fn random_spans_are_laid_out_or_refused() {
    // Any numbers of cells and spans, fitting or not: the layout never stops
    // the process, and what it lays out has each cell's text once.
    let fonts = fonts();
    let mut dice = Dice(0x0bad_5a11);
    let mut laid = 0;
    for round in 0..2000 {
        let rows = 1 + dice.roll(5);
        let mut names = vec![];
        let table: Vec<FilledBlock> = (0..rows)
            .map(|r| {
                tr((0..dice.roll(5))
                    .map(|c| {
                        let name = format!("t{r}x{c}y");
                        names.push(name.clone());
                        TableCell {
                            attrs: Cell {
                                colwidth: match dice.roll(6) {
                                    0 => Some(
                                        (0..dice.roll(4)).map(|_| dice.roll(3) as u32).collect(),
                                    ),
                                    _ => None,
                                },
                                // Mostly spans that can fit, some that can't.
                                colspan: [1, 1, 1, 2, 3, 0][dice.roll(6)],
                                rowspan: [1, 1, 1, 2, 3, 0][dice.roll(6)],
                            },
                            content: vec![para(&name)],
                        }
                    })
                    .collect())
            })
            .collect();
        let f = sized(10., vec![Table { content: table }]);
        let Ok(done) = render(&f, &fonts, DATE) else {
            continue;
        };
        laid += 1;
        let pdf = lopdf::Document::load_mem(&done.pdf).unwrap();
        let text: Vec<String> = (1..=done.pages)
            .flat_map(|n| {
                let t = pdf.extract_text(&[n]).unwrap();
                t.split_whitespace().map(str::to_owned).collect::<Vec<_>>()
            })
            .collect();
        for name in &names {
            assert_eq!(
                text.iter().filter(|w| *w == name).count(),
                1,
                "round {round}: {name} in {text:?}"
            );
        }
    }
    // Some of them fit.
    assert!(laid > 20, "{laid}");
}
