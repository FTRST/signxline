//! Reading an HTML source into the resolved document (Plan 2.4, spec §4).
//! What was read is shown through `html()`, the reflowed form.
use signxline_templates::*;

fn settings() -> HtmlSettings {
    HtmlSettings {
        title: "Doc".into(),
        language: "en".into(),
        page: Page {
            size: PageSize::Letter,
            margin: 72.,
            font: Font::Serif,
            font_size: 11.,
        },
        remove_empty_tags: Vec::new(),
    }
}

fn signer(id: &str, role: &str) -> HtmlRecipient {
    HtmlRecipient {
        id: id.into(),
        role_name: Some(role.into()),
        signer: true,
        names: None,
        roles: None,
    }
}

fn read(source: &str) -> Result<HtmlDocument, Problems> {
    read_html(source, &settings(), &[signer("1", "Signer")], &[])
}

/// The body of the reflowed HTML of what was read.
fn shown(source: &str) -> String {
    let doc = read(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
    let out = html(&doc.filled).unwrap();
    out.strip_prefix("<div lang=\"en\">")
        .and_then(|s| s.strip_suffix("</div>"))
        .unwrap_or(&out)
        .to_owned()
}

/// The problems' places, codes and texts, joined for `contains`.
fn problems(r: Result<HtmlDocument, Problems>) -> String {
    match r {
        Ok(d) => panic!("read, {} blocks", d.filled.body.len()),
        Err(p) => p
            .first
            .iter()
            .map(|p| format!("{} {} {}", p.place, p.code.as_str(), p.text))
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn refused(source: &str, text: &str) {
    let p = problems(read(source));
    assert!(p.contains(text), "{source}: {p}");
}

#[test]
fn kept_tags() {
    for t in [
        "p",
        "div",
        "blockquote",
        "section",
        "article",
        "header",
        "footer",
        "main",
        "nav",
        "aside",
        "figure",
        "figcaption",
        "address",
        "center",
        "dl",
        "dt",
        "dd",
    ] {
        assert_eq!(shown(&format!("<{t}>x</{t}>")), "<p>x</p>", "{t}");
    }
    assert_eq!(shown("<pre>a  b\nc</pre>"), "<p>a  b<br>c</p>");
    for (t, h) in [
        ("h1", 1),
        ("h2", 2),
        ("h3", 3),
        ("h4", 3),
        ("h5", 3),
        ("h6", 3),
    ] {
        assert_eq!(shown(&format!("<{t}>x</{t}>")), format!("<h{h}>x</h{h}>"));
    }
    for t in ["b", "strong"] {
        assert_eq!(shown(&format!("<{t}>x</{t}>")), "<p><b>x</b></p>");
    }
    for t in ["i", "em"] {
        assert_eq!(shown(&format!("<{t}>x</{t}>")), "<p><i>x</i></p>");
    }
    assert_eq!(shown("<u>x</u>"), "<p><u>x</u></p>");
    for t in [
        "span", "a", "abbr", "acronym", "bdi", "big", "cite", "code", "data", "dfn", "font", "ins",
        "kbd", "label", "mark", "q", "samp", "small", "time", "tt", "var",
    ] {
        assert_eq!(
            shown(&format!("<p>a<{t}>x</{t}>b</p>")),
            "<p>axb</p>",
            "{t}"
        );
    }
    assert_eq!(shown("<a href=\"https://x\">link</a>"), "<p>link</p>");
    assert_eq!(shown("a<br>b<hr>c"), "<p>a<br>b</p><hr><p>c</p>");
    assert_eq!(shown("a<wbr>b"), "<p>ab</p>");
    for t in ["ul", "menu", "dir"] {
        assert_eq!(
            shown(&format!(
                "<{t}><li>x</li><li>y<ol><li>z</li></ol></li></{t}>"
            )),
            "<ul><li><p>x</p></li><li><p>y</p><ol><li><p>z</p></li></ol></li></ul>",
            "{t}"
        );
    }
    assert_eq!(
        shown("<ol start=\"3\" type=\"a\"><li>x</li></ol>"),
        "<ol start=\"3\" type=\"a\"><li><p>x</p></li></ol>"
    );
    assert_eq!(
        shown(
            "<table><caption>Cap</caption><colgroup><col></colgroup><thead><tr><th>h</th></tr></thead>\
             <tbody><tr><td colspan=\"1\">c</td></tr></tbody><tfoot><tr><td>f</td></tr></tfoot></table>"
        ),
        "<p>Cap</p><table><tr><th><p>h</p></th></tr><tr><td><p>c</p></td></tr><tr><td><p>f</p></td></tr></table>"
    );
}

#[test]
fn text_as_a_browser_shows_it() {
    assert_eq!(shown("<p>  a \n\t b  </p>"), "<p>a b</p>");
    assert_eq!(shown("<p>a <b> b </b> c</p>"), "<p>a <b>b </b>c</p>");
    assert_eq!(shown("a<div>b</div>c"), "<p>a</p><p>b</p><p>c</p>");
    assert_eq!(shown("<b><i>x</i></b>"), "<p><b><i>x</i></b></p>");
    assert_eq!(shown("<p>&lt;b&gt; &amp;</p>"), "<p>&lt;b&gt; &amp;</p>");
    assert_eq!(shown("<h1>a<p>b</p></h1>"), "<h1>a<br>b</h1>");
    // An empty list item or cell keeps its place.
    assert_eq!(shown("<ul><li></li></ul>"), "<ul><li><p></p></li></ul>");
    // A short row gets an empty cell.
    assert_eq!(
        shown("<table><tr><td>a</td><td>b</td></tr><tr><td>c</td></tr></table>"),
        "<table><tr><td><p>a</p></td><td><p>b</p></td></tr><tr><td><p>c</p></td><td><p></p></td></tr></table>"
    );
    let doc = read("<html lang=\"fr\"><p>x</p></html>").unwrap();
    assert_eq!(doc.filled.language, "fr");
    assert_eq!(doc.filled.title, "Doc");
    let doc = read("<html lang=\"not a tag\"><p>x</p></html>").unwrap();
    assert_eq!(doc.filled.language, "en");
}

#[test]
fn refused_tags_named() {
    for t in ["sub", "sup", "s", "strike", "del", "details", "summary"] {
        refused(&format!("<p>a<{t}>x</{t}></p>"), &format!("<{t}>"));
    }
    for t in [
        "textarea", "button", "form", "fieldset", "legend", "datalist", "output", "meter",
        "progress", "map", "ruby", "script", "iframe", "object", "video", "audio", "canvas",
        "template", "noscript", "marquee",
    ] {
        refused(&format!("<p>a<{t}>x</{t}></p>"), &format!("<{t}>"));
    }
    for t in ["input", "img", "area", "embed", "keygen"] {
        refused(&format!("<p>a<{t}></p>"), &format!("<{t}>"));
    }
    refused("<select><option>x</option></select>", "<select>");
    refused("<p><svg><circle/></svg></p>", "<svg>");
    refused("<p><math><mi>x</mi></math></p>", "<math>");
    refused("<p>a<x-custom>b</x-custom></p>", "<x-custom>");
    // The place names the element.
    refused(
        "<div><p>a</p><p>b<sup>2</sup></p></div>",
        "/html[1]/body[1]/div[1]/p[2]/sup[1]",
    );
}

#[test]
fn merged_cells_and_hidden_text_refused() {
    for span in ["0", "13", "2x", "", "1.5", "+2", "002"] {
        refused(
            &format!("<table><tr><td colspan=\"{span}\">x</td></tr></table>"),
            "colspan must be a whole number from 1 to 12",
        );
    }
    for span in ["0", "13", "2x", "", "1.5", "+2", "002"] {
        refused(
            &format!("<table><tr><td rowspan=\"{span}\">x</td></tr></table>"),
            "rowspan must be a whole number from 1 to 12",
        );
    }
    for style in [
        "display:none",
        "DISPLAY : NONE !important",
        "display:none ! important",
        "visibility:hidden!IMPORTANT",
        "display:/* x */none",
        "visibility: hidden",
        "visibility: collapse",
        "opacity: 0",
        "font-size: 0px",
        "content-visibility: hidden",
    ] {
        refused(
            &format!("<p style=\"{style}\">x</p>"),
            "would show text the sender hid",
        );
    }
    for style in [
        "text-decoration: line-through",
        "TEXT-DECORATION: underline line-through red",
        "text-decoration-line: line-through !important",
        "vertical-align: sub",
        "vertical-align: SUPER",
    ] {
        refused(
            &format!("<p style=\"{style}\">x</p>"),
            "would change what the text says",
        );
    }
    refused("<p style=\"displ\\61y: none\">x</p>", "escapes");
    refused("<p hidden>x</p>", "hidden");
    // Other declarations are dropped, the text kept, and listed.
    let doc = read("<p style=\"color: red; font-size: 12pt\">x</p>").unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>x</p></div>"
    );
    assert!(doc.ignored.contains("style color"), "{:?}", doc.ignored);
    // The log gets names of a fixed list only, never the sender's text.
    let doc = read(
        "<p style=\"secret-x: 1; text-decoration: underline; vertical-align: top\" \
         class=\"c\" token-abc=\"1\">x</p>",
    )
    .unwrap();
    let ignored: Vec<_> = doc.ignored.iter().map(String::as_str).collect();
    assert_eq!(
        ignored,
        [
            "class",
            "other attributes",
            "style other",
            "style text-decoration",
            "style vertical-align"
        ]
    );
}

#[test]
fn ignored_and_listed() {
    let doc = read(
        "<html><head><title>T</title><meta charset=\"utf-8\"><style>p{display:none}</style>\
         <link rel=\"stylesheet\" href=\"x.css\"></head><body><p class=\"c\" id=\"i\" data-x=\"1\">x</p></body></html>",
    )
    .unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>x</p></div>"
    );
    for i in [
        "<style>", "<title>", "<meta>", "<link>", "class", "id", "data-*",
    ] {
        assert!(doc.ignored.contains(i), "{i}: {:?}", doc.ignored);
    }
}

#[test]
fn lists_and_ordering() {
    refused("<ol reversed><li>x</li></ol>", "reversed");
    refused("<ol type=\"x\"><li>x</li></ol>", "type \"x\"");
    refused("<ol start=\"0\"><li>x</li></ol>", "start");
    refused("<ol start=\"-2\"><li>x</li></ol>", "start");
    refused(
        "<ol type=\"i\" start=\"3999\"><li>x</li><li>y</li></ol>",
        "Roman",
    );
    shown("<ol type=\"i\" start=\"3999\"><li>x</li></ol>");
    refused("<ul>text<li>x</li></ul>", "directly in a list");
    // Headings, rules and tables stand only at the top, as laid out.
    refused("<ul><li><h1>x</h1></li></ul>", "can't be inside a list");
    refused("<ul><li>a<hr>b</li></ul>", "can't be inside a list");
    refused(
        "<table><tr><td><table><tr><td>x</td></tr></table></td></tr></table>",
        "inside a table cell",
    );
    refused(
        "<table><tr><td><h2>x</h2></td></tr></table>",
        "inside a table cell",
    );
    refused("<h1>a<ul><li>b</li></ul></h1>", "inside a heading");
}

#[test]
fn remove_empty_tags() {
    let source = "<p>a</p><p> </p><div><span></span></div>\
                  <table><tr><td></td><td>x</td></tr></table><ul><li></li><li>y</li></ul>";
    assert_eq!(
        shown(source),
        "<p>a</p><table><tr><td><p></p></td><td><p>x</p></td></tr></table>\
         <ul><li><p></p></li><li><p>y</p></li></ul>"
    );
    let mut s = settings();
    s.remove_empty_tags = vec!["td".into(), "li".into()];
    let doc = read_html(source, &s, &[signer("1", "Signer")], &[]).unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>a</p><table><tr><td><p>x</p></td></tr></table><ul><li><p>y</p></li></ul></div>"
    );
    // A field is content: its cell stays.
    let doc = read_html(
        "<table><tr><td><input data-ds-type=\"text\"></td></tr></table>",
        &s,
        &[signer("1", "Signer")],
        &[],
    )
    .unwrap();
    assert_eq!(doc.tabs.len(), 1);
    s.remove_empty_tags = vec!["span".into()];
    let p = problems(read_html("<p>a</p>", &s, &[], &[]));
    assert!(p.contains("removeEmptyTags/0"), "{p}");
}

#[test]
fn field_elements() {
    let two = [signer("1", "Buyer"), signer("2", "Seller")];
    let doc = read_html(
        "<p>Item: <input data-ds-type=\"text\" name=\"item\" data-ds-recipient-id=\"1\" title=\"The item\" \
         value=\"Chair\" readonly maxlength=\"20\" required=\"false\" width=\"120\"></p>\
         <p><span data-ds-type=\"checkbox\" data-ds-role=\"Seller\" checked></span></p>\
         <ds-signature data-ds-role=\"Seller\"/> after",
        &settings(),
        &two,
        &[],
    )
    .unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>Item: <span data-ds-type=\"text\" data-ds-role=\"Buyer\" data-tab-label=\"item\">The item</span></p>\
         <p><span data-ds-type=\"checkbox\" data-ds-role=\"Seller\" data-tab-label=\"checkbox_1\"></span></p>\
         <p><span data-ds-type=\"sign\" data-ds-role=\"Seller\" data-tab-label=\"sign_1\"></span> after</p></div>"
    );
    let t = &doc.tabs[0];
    assert_eq!(
        (t.spot.as_str(), t.kind, t.recipient_id.as_str()),
        ("item", SpotKind::Text, "1")
    );
    assert_eq!(t.marker, None);
    let i = &t.input;
    assert_eq!(i.tab_label.as_deref(), Some("item"));
    assert_eq!(i.tooltip.as_deref(), Some("The item"));
    assert_eq!(i.value.as_deref(), Some("Chair"));
    assert_eq!(i.locked.as_deref(), Some("true"));
    assert_eq!(i.max_length.as_deref(), Some("20"));
    assert_eq!(i.required.as_deref(), Some("false"));
    assert_eq!(doc.tabs[1].input.selected.as_deref(), Some("true"));
    let Block::Paragraph { content, .. } = &doc.filled.body[0] else {
        panic!()
    };
    let FilledInline::Spot { attrs } = &content[1] else {
        panic!()
    };
    assert_eq!((attrs.width, attrs.required), (Some(120), Some(false)));
    // The roles are the recipients with fields, in order of first field.
    let roles: Vec<_> = doc
        .filled
        .roles
        .iter()
        .map(|r| (&*r.id, &*r.name))
        .collect();
    assert_eq!(roles, [("1", "Buyer"), ("2", "Seller")]);
    // Every kind of the ten.
    for k in [
        "sign", "initial", "date", "name", "title", "company", "email", "text", "number",
        "checkbox",
    ] {
        let doc = read(&format!("<span data-ds-type=\"{k}\"></span>")).unwrap();
        assert_eq!(doc.tabs[0].kind.name(), k);
    }
    refused(
        "<span data-ds-type=\"radioGroup\"></span>",
        "A radioGroup field is an <input",
    );
    refused(
        "<span data-ds-type=\"list\"></span>",
        "A list field is a <select>",
    );
    refused(
        "<span data-ds-type=\"note\"></span>",
        "A note field needs its text",
    );
    refused(
        "<ds-signature data-ds-type=\"text\"></ds-signature>",
        "contradicts",
    );
}

#[test]
fn field_recipients() {
    let two = [signer("1", "Buyer"), signer("2", "Seller")];
    let read2 = |s: &str| read_html(s, &settings(), &two, &[]);
    // Neither attribute: the only signer.
    assert_eq!(
        read("<ds-signature></ds-signature>").unwrap().tabs[0].recipient_id,
        "1"
    );
    let p = problems(read2("<ds-signature></ds-signature>"));
    assert!(
        p.contains("/ds-signature[1]") && p.contains("exactly one signer"),
        "{p}"
    );
    let p = problems(read2(
        "<ds-signature data-ds-role=\"Buyer\" data-ds-recipient-id=\"1\"></ds-signature>",
    ));
    assert!(p.contains("not both"), "{p}");
    assert!(
        problems(read2(
            "<ds-signature data-ds-role=\"Nobody\"></ds-signature>"
        ))
        .contains("\"Nobody\"")
    );
    assert!(
        problems(read2(
            "<ds-signature data-ds-recipient-id=\"9\"></ds-signature>"
        ))
        .contains("\"9\"")
    );
    let same = [signer("1", "Buyer"), signer("2", "Buyer")];
    let p = problems(read_html(
        "<ds-signature data-ds-role=\"Buyer\"></ds-signature>",
        &settings(),
        &same,
        &[],
    ));
    assert!(p.contains("Several recipients"), "{p}");
    let cc = HtmlRecipient {
        id: "3".into(),
        role_name: Some("Copy".into()),
        signer: false,
        names: None,
        roles: None,
    };
    let p = problems(read_html(
        "<ds-signature data-ds-role=\"Copy\"></ds-signature>",
        &settings(),
        &[signer("1", "Buyer"), cc.clone()],
        &[],
    ));
    assert!(p.contains("doesn't sign"), "{p}");
    // A copy recipient doesn't count as a signer.
    let doc = read_html(
        "<ds-signature></ds-signature>",
        &settings(),
        &[cc, signer("1", "B")],
        &[],
    )
    .unwrap();
    assert_eq!(doc.tabs[0].recipient_id, "1");
}

#[test]
fn field_attributes() {
    for a in [
        "disabled",
        "pattern=\"x\"",
        "data-ds-conditional-parent=\"a\"",
        "data-ds-conditional-value=\"b\"",
        "data-ds-shared=\"true\"",
        "data-ds-shared-require-initial=\"true\"",
    ] {
        let name = a.split('=').next().unwrap();
        refused(
            &format!("<input data-ds-type=\"text\" {a}>"),
            &format!("attribute {name}"),
        );
    }
    refused(
        &format!("<input data-ds-type=\"text\" name=\"{}\">", "n".repeat(61)),
        "name must be",
    );
    shown(&format!(
        "<input data-ds-type=\"text\" name=\"{}\">",
        "n".repeat(60)
    ));
    refused("<input data-ds-type=\"text\" name=\"\">", "name must be");
    refused(
        &format!(
            "<input data-ds-type=\"text\" title=\"{}\">",
            "t".repeat(201)
        ),
        "title must be",
    );
    refused("<input data-ds-type=\"text\" width=\"23\">", "width");
    refused("<input data-ds-type=\"text\" width=\"401\">", "width");
    shown("<input data-ds-type=\"text\" width=\"24\"><input data-ds-type=\"text\" width=\"400\">");
    refused(
        "<input data-ds-type=\"text\" required=\"maybe\">",
        "required",
    );
    refused(
        "<input data-ds-type=\"text\" style=\"display:none\">",
        "sender hid",
    );
    // Generated labels skip the names in use.
    let doc =
        read("<input data-ds-type=\"text\" name=\"text_1\"><input data-ds-type=\"text\">").unwrap();
    let labels: Vec<_> = doc.tabs.iter().map(|t| t.spot.as_str()).collect();
    assert_eq!(labels, ["text_1", "text_2"]);
    refused(
        "<input data-ds-type=\"text\" name=\"a\"><input data-ds-type=\"date\" name=\"a\">",
        "Two fields",
    );
    // A field can't be in a header row, which repeats on each page.
    refused(
        "<table><tr><th><input data-ds-type=\"text\"></th></tr><tr><td>x</td></tr></table>",
        "header rows",
    );
    shown(
        "<table><tr><th>h</th></tr><tr><th><input data-ds-type=\"text\"></th><td>x</td></tr></table>",
    );
}

/// #116, spec §5.1: a `<select data-ds-type="list">` is a drop-down whose
/// `<option>`s are its items; its options are never read as text.
#[test]
fn list_fields() {
    let doc = read(
        "<p>Colour: <select data-ds-type=\"list\" name=\"colour\" title=\"Pick one\">\
         <option value=\"r\">Red</option>\n  <option value=\"g\" selected>  Dark\n green </option>\
         </select> done</p>",
    )
    .unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>Colour: <span data-ds-type=\"list\" data-ds-role=\"Signer\" data-tab-label=\"colour\">Pick one</span> done</p></div>"
    );
    let t = &doc.tabs[0];
    assert_eq!((t.spot.as_str(), t.kind), ("colour", SpotKind::List));
    let items: Vec<_> = t
        .input
        .list_items
        .iter()
        .map(|i| (i.text.as_deref(), i.value.as_deref(), i.selected.as_deref()))
        .collect();
    assert_eq!(
        items,
        [
            (Some("Red"), Some("r"), None),
            (Some("Dark green"), Some("g"), Some("true"))
        ]
    );
    assert_eq!(t.input.required.as_deref(), Some("true"));
    assert!(doc.filled.has_new_field_kinds());
    assert!(
        !read("<p><span data-ds-type=\"text\"></span></p>")
            .unwrap()
            .filled
            .has_new_field_kinds()
    );
    // A list in a table cell is found too.
    assert!(read(
        "<table><tr><td><select data-ds-type=\"list\"><option value=\"a\">A</option></select></td></tr></table>"
    )
    .unwrap()
    .filled
    .has_new_field_kinds());
    let opt = |o: &str| format!("<p><select data-ds-type=\"list\">{o}</select></p>");
    refused(&opt(""), "1 to 100 options");
    refused(
        &opt(&"<option value=\"v\">t</option>".repeat(101)),
        "1 to 100 options",
    );
    read(&opt(&"<option value=\"v\">t</option>".repeat(100))).unwrap();
    refused(
        &opt("<option value=\"a\" selected>A</option><option value=\"b\" selected>B</option>"),
        "At most one option",
    );
    refused(&opt("<option>A</option>"), "needs a value");
    refused(&opt("<option value=\"\">A</option>"), "needs a value");
    refused(
        &opt("<option value=\"a\"> </option>"),
        "text must be 1 to 100",
    );
    refused(
        &opt(&format!("<option value=\"a\">{}</option>", "x".repeat(101))),
        "text must be 1 to 100",
    );
    read(&opt(&format!(
        "<option value=\"{0}\">{0}</option>",
        "x".repeat(100)
    )))
    .unwrap();
    refused(
        &opt(&format!("<option value=\"{}\">A</option>", "x".repeat(101))),
        "needs a value",
    );
    refused(
        &opt("<option value=\"a\" style=\"display:none\">A</option>"),
        "takes only value and selected: style",
    );
    refused(
        &opt("<optgroup label=\"g\"><option value=\"a\">A</option></optgroup>"),
        "<optgroup> isn't read",
    );
    refused(&opt("hello<option value=\"a\">A</option>"), "not text");
    for a in ["value=\"a\"", "checked", "maxlength=\"3\""] {
        refused(
            &format!(
                "<p><select data-ds-type=\"list\" {a}><option value=\"a\">A</option></select></p>"
            ),
            "isn't taken by a list field",
        );
    }
    refused(
        "<p><input data-ds-type=\"list\"></p>",
        "A list field is a <select>",
    );
}

#[test]
fn note_fields() {
    // The text inside is the note's value, never read as text of the page.
    let doc = read(
        "<p>See <span data-ds-type=\"note\" name=\"n\" title=\"Terms\">  Pay\n within  30 days </span> now</p>",
    )
    .unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>See <span data-ds-type=\"note\" data-ds-role=\"Signer\" data-tab-label=\"n\">Terms</span> now</p></div>"
    );
    let t = &doc.tabs[0];
    assert_eq!((t.spot.as_str(), t.kind), ("n", SpotKind::Note));
    assert_eq!(t.input.value.as_deref(), Some("Pay within 30 days"));
    // A note is read-only: its tab says nothing of required.
    assert_eq!(t.input.required, None);
    assert!(doc.filled.has_new_field_kinds());
    // Or its value.
    let doc = read("<p><span data-ds-type=\"note\" value=\"Hello\"></span></p>").unwrap();
    assert_eq!(doc.tabs[0].input.value.as_deref(), Some("Hello"));
    refused(
        "<p><span data-ds-type=\"note\" value=\"a\">b</span></p>",
        "not both",
    );
    refused(
        "<p><span data-ds-type=\"note\">  </span></p>",
        "A note field needs its text",
    );
    refused(
        "<p><span data-ds-type=\"note\" value=\" \"></span></p>",
        "A note field needs its text",
    );
    refused(
        "<p><span data-ds-type=\"note\">a <b>b</b></span></p>",
        "holds only text",
    );
    for a in ["required", "readonly", "maxlength=\"3\"", "checked"] {
        refused(
            &format!("<p><span data-ds-type=\"note\" {a}>x</span></p>"),
            "isn't taken by a note field",
        );
    }
}

#[test]
fn radio_fields() {
    // The radios of one name are one group; each is a spot of its own.
    let source = "<p>Pay by <input type=\"radio\" data-ds-type=\"radioGroup\" name=\"pay\" value=\"Card\" checked> card \
         or <input type=\"Radio\" data-ds-type=\"radioGroup\" name=\"pay\" value=\"Bank\" title=\"Bank\"> bank</p>";
    let doc = read(source).unwrap();
    assert_eq!(doc.tabs.len(), 2);
    let (a, b) = (&doc.tabs[0], &doc.tabs[1]);
    assert_eq!((a.kind, b.kind), (SpotKind::Radio, SpotKind::Radio));
    assert_ne!(a.spot, b.spot);
    for t in [a, b] {
        assert_eq!(t.input.group_name.as_deref(), Some("pay"));
        assert_eq!(t.input.tab_label, None);
        assert_eq!(t.input.required.as_deref(), Some("true"));
    }
    assert_eq!(a.input.value.as_deref(), Some("Card"));
    assert_eq!(a.input.selected.as_deref(), Some("true"));
    assert_eq!(
        (b.input.value.as_deref(), b.input.selected.as_deref()),
        (Some("Bank"), None)
    );
    assert!(doc.filled.has_new_field_kinds());
    // The group survives the render worker's pipe.
    let wire: HtmlTab = serde_json::from_value(serde_json::to_value(a).unwrap()).unwrap();
    assert_eq!(wire.input.group_name.as_deref(), Some("pay"));
    // Each radio is laid out with a radio's size.
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let r = render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(r.spots.len(), 2);
    assert!(
        r.spots.iter().all(|s| (s.width, s.height) == (12, 12)),
        "{:?}",
        r.spots
    );
    let radio =
        |attrs: &str| format!("<p><input type=\"radio\" data-ds-type=\"radioGroup\" {attrs}></p>");
    refused(&radio("value=\"a\""), "A radio needs a name");
    refused(&radio("name=\"g\""), "A radio's value must be");
    refused(&radio("name=\"g\" value=\" \""), "A radio's value must be");
    refused(
        &radio(&format!("name=\"g\" value=\"{}\"", "a".repeat(101))),
        "A radio's value must be",
    );
    assert!(read(&radio(&format!("name=\"g\" value=\"{}\"", "a".repeat(100)))).is_ok());
    refused(
        &radio("name=\"g\" value=\"a\" maxlength=\"3\""),
        "maxlength isn't taken by a radio",
    );
    refused(
        &radio("name=\"g\" value=\"a\" width=\"40\""),
        "width isn't taken by a radio field",
    );
    refused(
        "<p><span data-ds-type=\"radioGroup\" name=\"g\" value=\"a\"></span></p>",
        "field is an <input type=",
    );
    refused(
        "<p><input type=\"checkbox\" data-ds-type=\"radioGroup\" name=\"g\" value=\"a\"></p>",
        "field is an <input type=",
    );
    refused(
        &format!(
            "{}{}",
            radio("name=\"g\" value=\"a\""),
            radio("name=\"g\" value=\"a\"")
        ),
        "Two radios of the group",
    );
    refused(
        &format!(
            "{}{}",
            radio("name=\"g\" value=\"a\" checked"),
            radio("name=\"g\" value=\"b\" checked")
        ),
        "More than one radio of the group",
    );
    // A group is one recipient's.
    let two = [signer("1", "Buyer"), signer("2", "Seller")];
    let p = problems(read_html(
        &format!(
            "{}{}",
            radio("name=\"g\" value=\"a\" data-ds-role=\"Buyer\""),
            radio("name=\"g\" value=\"b\" data-ds-role=\"Seller\"")
        ),
        &settings(),
        &two,
        &[],
    ));
    assert!(p.contains("are for different recipients"), "{p}");
    // The kind name alone is no field kind of a source.
    refused(
        "<p><input type=\"radio\" data-ds-type=\"radio\" name=\"g\" value=\"a\"></p>",
        "isn't a field kind",
    );
}

fn tab(label: &str, anchor: bool) -> MarkerTab {
    MarkerTab {
        kind: SpotKind::Text,
        recipient_id: "1".into(),
        tab_label: label.into(),
        anchor,
        label: Some("Label".into()),
        required: Some(true),
        width: Some(100),
        group_name: None,
        values: Vec::new(),
    }
}

fn radio_tab(group: &str, values: &[&str]) -> MarkerTab {
    MarkerTab {
        kind: SpotKind::Radio,
        recipient_id: "1".into(),
        tab_label: String::new(),
        anchor: false,
        label: None,
        required: None,
        width: None,
        group_name: Some(group.into()),
        values: values.iter().map(|v| (*v).to_owned()).collect(),
    }
}

#[test]
fn radio_markers() {
    let s = settings();
    let one = [signer("1", "Signer")];
    // Each radio of a request group is placed by its own marker.
    let doc = read_html(
        "<p>{{\"groupName\": \"pay\", \"value\": \"Card\"}} card or \
         {{ \"value\": \"Bank\", \"groupName\": \"pay\" }} bank</p>",
        &s,
        &one,
        &[radio_tab("pay", &["Card", "Bank"])],
    )
    .unwrap_or_else(|e| panic!("{e:?}"));
    let placed: Vec<_> = doc
        .tabs
        .iter()
        .map(|t| {
            (
                t.kind,
                t.marker,
                t.input.group_name.as_deref(),
                t.input.value.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        placed,
        [
            (SpotKind::Radio, Some(0), Some("pay"), Some("Card")),
            (SpotKind::Radio, Some(0), Some("pay"), Some("Bank")),
        ]
    );
    assert_ne!(doc.tabs[0].spot, doc.tabs[1].spot);
    assert!(doc.filled.has_new_field_kinds());
    // The value survives the render worker's pipe.
    let wire: HtmlTab =
        serde_json::from_value(serde_json::to_value(&doc.tabs[1]).unwrap()).unwrap();
    assert_eq!(wire.input.value.as_deref(), Some("Bank"));
    let card = "{{\"groupName\": \"pay\", \"value\": \"Card\"}}";
    let pay = [radio_tab("pay", &["Card", "Bank"])];
    // A radio without its marker.
    let p = problems(read_html(&format!("<p>{card}</p>"), &s, &one, &pay));
    assert!(
        p.contains("tabs/0 missing") && p.contains("\"Bank\""),
        "{p}"
    );
    // Two markers for one radio.
    let p = problems(read_html(&format!("<p>{card}{card}</p>"), &s, &one, &pay));
    assert!(p.contains("more than one marker"), "{p}");
    // A value or a group the request hasn't got.
    let p = problems(read_html(
        "<p>{{\"groupName\": \"pay\", \"value\": \"Cash\"}}</p>",
        &s,
        &one,
        &pay,
    ));
    assert!(p.contains("no radio with the value \"Cash\""), "{p}");
    let p = problems(read_html(&format!("<p>{card}</p>"), &s, &one, &[]));
    assert!(
        p.contains("No radio group") && p.contains("reference"),
        "{p}"
    );
    let p = problems(read_html(
        &format!("<p>{card}</p>"),
        &s,
        &one,
        &[radio_tab("pay", &["Card"]), radio_tab("pay", &["Card"])],
    ));
    assert!(p.contains("Several radio groups"), "{p}");
    // A tabLabel marker doesn't name a radio group.
    let p = problems(read_html(
        "<p>{{\"tabLabel\": \"\"}}</p>",
        &s,
        &one,
        &[radio_tab("pay", &["Card"])],
    ));
    assert!(p.contains("No tab of this document"), "{p}");
    // A marker with other keys.
    let p = problems(read_html(
        "<p>{{\"groupName\": \"pay\", \"value\": \"Card\", \"x\": 1}}</p>",
        &s,
        &one,
        &pay,
    ));
    assert!(p.contains("must be"), "{p}");
    // A radio tag can't join a request group.
    let p = problems(read_html(
        &format!(
            "<p>{card} <input type=\"radio\" data-ds-type=\"radioGroup\" name=\"pay\" value=\"Bank\"></p>"
        ),
        &s,
        &one,
        &pay,
    ));
    assert!(p.contains("radio tags name a group of their own"), "{p}");
}

#[test]
fn markers() {
    let s = settings();
    let one = [signer("1", "Signer")];
    let doc = read_html(
        "<p>Name: <b>{{\"tabLabel\": \"A\"}}</b> and {{ \"tabLabel\":\"B\" }}. Not {{this}}.</p>",
        &s,
        &one,
        &[tab("A", false), tab("B", true)],
    )
    .unwrap();
    assert_eq!(
        html(&doc.filled).unwrap(),
        "<div lang=\"en\"><p>Name: <span data-ds-type=\"text\" data-ds-role=\"Signer\" data-tab-label=\"A\">Label</span> and \
         <span data-ds-type=\"text\" data-ds-role=\"Signer\" data-tab-label=\"B\">Label</span>. Not {{this}}.</p></div>"
    );
    let placed: Vec<_> = doc
        .tabs
        .iter()
        .map(|t| (t.spot.as_str(), t.marker))
        .collect();
    assert_eq!(placed, [("A", Some(0)), ("B", Some(1))]);
    // A tab without a marker; with an anchorString the message says why.
    let p = problems(read_html("<p>x</p>", &s, &one, &[tab("A", false)]));
    assert!(
        p.contains("tabs/0 missing") && p.contains("\"A\"") && !p.contains("anchorString"),
        "{p}"
    );
    let p = problems(read_html("<p>x</p>", &s, &one, &[tab("A", true)]));
    assert!(p.contains("anchorString"), "{p}");
    let p = problems(read_html("<p>{{\"tabLabel\": \"Z\"}}</p>", &s, &one, &[]));
    assert!(p.contains("\"Z\"") && p.contains("reference"), "{p}");
    let p = problems(read_html(
        "<p>{{\"tabLabel\": \"A\"}}</p>",
        &s,
        &one,
        &[tab("A", false), tab("A", false)],
    ));
    assert!(p.contains("Several tabs"), "{p}");
    let p = problems(read_html(
        "<p>{{\"tabLabel\": \"A\"}}{{\"tabLabel\": \"A\"}}</p>",
        &s,
        &one,
        &[tab("A", false)],
    ));
    assert!(p.contains("more than one marker"), "{p}");
    let p = problems(read_html(
        "<p>{{\"tabLabel\": \"A\"</p>",
        &s,
        &one,
        &[tab("A", false)],
    ));
    assert!(p.contains("isn't closed"), "{p}");
    let p = problems(read_html("<p>{{\"tabLabel\": 3}}</p>", &s, &one, &[]));
    assert!(p.contains("must be"), "{p}");
    // A generated label doesn't take a marker tab's label.
    let doc = read_html(
        "<input data-ds-type=\"text\">{{\"tabLabel\": \"text_1\"}}",
        &s,
        &one,
        &[tab("text_1", false)],
    )
    .unwrap();
    let labels: Vec<_> = doc.tabs.iter().map(|t| t.spot.as_str()).collect();
    assert_eq!(labels, ["text_2", "text_1"]);
}

#[test]
fn limits_just_under_and_over() {
    // The source: 2 MiB.
    let fill = |n: usize| format!("<p>{}</p>", "a".repeat(n - 7));
    shown(&fill(2 * 1024 * 1024));
    refused(&fill(2 * 1024 * 1024 + 1), "2 MiB");
    // Nodes: html, head, body and the text, then the breaks.
    shown(&format!("x{}", "<br>".repeat(20_000 - 4)));
    refused(&format!("x{}", "<br>".repeat(20_000 - 3)), "20,000 nodes");
    // Depth: html and body, then the spans.
    let nest = |n: usize| format!("{}x{}", "<span>".repeat(n), "</span>".repeat(n));
    shown(&nest(30));
    refused(&nest(31), "32 deep");
    // Lists inside lists.
    let lists = |n: usize| format!("{}x{}", "<ul><li>".repeat(n), "</li></ul>".repeat(n));
    shown(&lists(6));
    refused(&lists(7), "six levels");
    // Fields.
    shown(&"<input data-ds-type=\"text\">".repeat(1000));
    refused(
        &"<input data-ds-type=\"text\">".repeat(1001),
        "1,000 fields",
    );
    // Nothing to show.
    refused("<!-- x -->", "no text");
    refused("<p>  </p>", "no text");
}

#[test]
fn read_documents_lay_out() {
    // What the reader makes is what the layout takes.
    let doc = read(
        "<h1>T</h1><p>a <b>b</b><br>c <input data-ds-type=\"text\"></p><hr>\
         <ol type=\"I\"><li>x<ul><li>y</li></ul></li><li></li></ol>\
         <table><caption>c</caption><tr><th>h</th><th>i</th></tr><tr><td>1</td></tr></table>\
         <pre>p\nq</pre><ds-signature></ds-signature>",
    )
    .unwrap();
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let r = render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH)
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert_eq!(r.spots.len(), 2);
}

#[test]
fn large_sources_stop_the_parser_early() {
    // The parser spends time in proportion to the depth on each tag, and
    // sets no limit: the reader stops it, and never recurses down a source.
    let n = 2 * 1024 * 1024 / 11;
    refused(
        &format!("{}x{}", "<div>".repeat(n), "</div>".repeat(n)),
        "32 deep",
    );
    refused(
        &format!("{}x", "<b>".repeat(2 * 1024 * 1024 / 3 - 1)),
        "32 deep",
    );
    let source = format!(
        "<div>{}x{}</div>",
        "<span>".repeat(40),
        "</span>".repeat(40)
    );
    refused(&source, "32 deep");
    // Tags moved out of a table, each before it.
    refused(
        &format!("<table>{}</table>", "<i></i>".repeat(30_000)),
        "20,000 nodes",
    );
}

/// Review round 5: a field is never lost without a word. One on a tag the
/// reader passes over or on a list's or table's own tags is refused by
/// name; removing empty tags keeps a field.
#[test]
fn fields_never_vanish() {
    refused(
        "<ul><li data-ds-type=\"sign\">x</li></ul>",
        "can't be on <li>",
    );
    refused(
        "<table><tr><td data-ds-type=\"sign\">x</td></tr></table>",
        "can't be on <td>",
    );
    refused(
        "<table><tr><th data-ds-type=\"text\">x</th><td>y</td></tr></table>",
        "can't be on <th>",
    );
    refused(
        "<table><tr data-ds-type=\"sign\"><td>x</td></tr></table>",
        "can't be on <tr>",
    );
    refused(
        "<table><tbody data-ds-type=\"sign\"><tr><td>x</td></tr></tbody></table>",
        "can't be on <tbody>",
    );
    refused(
        "<table><caption data-ds-type=\"sign\">c</caption><tr><td>x</td></tr></table>",
        "can't be on <caption>",
    );
    refused(
        "<table><colgroup data-ds-type=\"sign\"></colgroup><tr><td>x</td></tr></table>",
        "can't be on <colgroup>",
    );
    refused(
        "<ul><style data-ds-type=\"sign\"></style><li>x</li></ul>",
        "can't be on <style>",
    );
    // The field on a cell's own span stays.
    let doc = read("<table><tr><td><span data-ds-type=\"sign\"></span></td></tr></table>").unwrap();
    assert_eq!(doc.tabs.len(), 1);
    let mut s = settings();
    s.remove_empty_tags = vec!["div".into(), "p".into()];
    let doc = read_html(
        "<p>a</p><div data-ds-type=\"sign\"></div><p data-ds-type=\"text\" name=\"t\"></p>",
        &s,
        &[signer("1", "Signer")],
        &[],
    )
    .unwrap();
    assert_eq!(doc.tabs.len(), 2);
    let out = html(&doc.filled).unwrap();
    assert!(out.contains("data-tab-label=\"t\""), "{out}");
    assert!(out.contains("data-tab-label=\"sign_1\""), "{out}");
}

/// Review round 5: what would renumber a list, hide text in a shorthand or
/// break a limit of the layout is refused by name, not as a layout failure.
#[test]
fn layout_limits_named() {
    refused(
        "<ol><li value=\"5\">a</li></ol>",
        "value isn't offered on <li>",
    );
    refused(
        "<ul><li type=\"square\">a</li></ul>",
        "type isn't offered on <li>",
    );
    refused("<p style=\"font: 0 serif\">a</p>", "font: 0 serif");
    refused(
        "<p style=\"font: italic 0px/1.2 serif\">a</p>",
        "would show text",
    );
    assert_eq!(
        shown("<p style=\"font: italic 12px/1.2 serif\">a</p>"),
        "<p>a</p>"
    );
    // A name: 60 characters, and 64 bytes as the layout's field IDs.
    let field = |name: &str| format!("<p><input data-ds-type=\"text\" name=\"{name}\"></p>");
    shown(&field(&"\u{3042}".repeat(21)));
    refused(&field(&"\u{3042}".repeat(22)), "64 bytes");
    shown(&field(&"a".repeat(60)));
    refused(&field(&"a".repeat(61)), "1 to 60");
    let titled = |title: &str| format!("<p><input data-ds-type=\"text\" title=\"{title}\"></p>");
    shown(&titled(&"t".repeat(200)));
    refused(&titled(&"t".repeat(201)), "title must be");
    refused(&titled("a\u{202e}b"), "direction characters");
    // Tables: 12 columns.
    let table = |n: usize| format!("<table><tr>{}</tr></table>", "<td>x</td>".repeat(n));
    shown(&table(12));
    refused(&table(13), "12 columns");
    // A marker's tabLabel: 64 bytes.
    let marked = |label: &str| {
        read_html(
            &format!("<p>{{{{\"tabLabel\": \"{label}\"}}}}</p>"),
            &settings(),
            &[signer("1", "Signer")],
            &[tab(label, false)],
        )
    };
    marked(&"m".repeat(64)).unwrap();
    assert!(problems(marked(&"m".repeat(65))).contains("64 bytes"));
}

/// PR #124 review, finding 2: an `<li>` (or a table's part) in a heading is
/// a line of it, never lost.
#[test]
fn heading_keeps_every_line() {
    let out = shown("<h1>Pay $100<li>unless cancelled</li>Today</h1>");
    assert_eq!(
        out, "<h1>Pay $100<br>unless cancelled<br>Today</h1>",
        "{out}"
    );
    let out = shown("<h1>Only<li>items</li></h1><p>x</p>");
    assert_eq!(out, "<h1>Only<br>items</h1><p>x</p>", "{out}");
    let out = shown("<h2><li>first</li><li>second</li></h2>");
    assert_eq!(out, "<h2>first<br>second</h2>", "{out}");
}

/// PR #124 review, finding 3: a field attribute doesn't make a refused tag
/// acceptable; form controls stay possible as fields.
#[test]
fn refused_tags_stay_refused_as_fields() {
    for tag in [
        "del", "s", "strike", "sup", "sub", "details", "summary", "img", "ruby",
    ] {
        refused(
            &format!("<p>Pay <{tag} data-ds-type=\"checkbox\">$100</{tag}></p>"),
            &format!("<{tag}>"),
        );
    }
    refused(
        "<p>Pay <foo data-ds-type=\"checkbox\">$100</foo></p>",
        "isn't among the tags",
    );
    for tag in ["input", "select", "textarea", "button"] {
        shown(&format!(
            "<p>Pay <{tag} data-ds-type=\"checkbox\"></{tag}></p>"
        ));
    }
    shown("<p>Sign <ds-signature></ds-signature></p>");
}

/// PR #124 review, finding 4: comments are read as CSS reads them, and a
/// value that can't be read is refused where it could hide text.
#[test]
fn styles_read_as_css_reads_them() {
    for style in [
        "font-family:'/*';display:none",
        "font-family:&quot;/*&quot;;display:none",
        "background:url(/*);display:none",
        "font-size:calc(0px)",
        "font-size:var(--x)",
        "font-size:tiny",
        "opacity:calc(0)",
        "font:calc(0px) serif",
        "display:var(--d)",
        "visibility:var(--v)",
    ] {
        refused(
            &format!("<p style=\"{style}\">Additional fee</p>"),
            "The style",
        );
    }
    // A real comment is still dropped, and quoted text isn't a declaration.
    shown("<p style=\"/* display:none */ color:red\">x</p>");
    shown("<p style=\"font-family:'a;display:none'\">x</p>");
    shown("<p style=\"font-size:small;opacity:0.5;font-size:12pt\">x</p>");
}

/// PR #124 review 2, finding 4: an unquoted `url(…)` takes its quotes as
/// text, comments count inside brackets, a line break ends a string, and a
/// style with a quote, comment or bracket never closed can't be read.
#[test]
fn styles_are_tokenized_as_css_tokenizes_them() {
    for style in [
        "background:url(a'b);display:none",
        "background:URL( a\"b );display:none",
        "color:rgb(/*'*/0,0,0);display:none",
        "background:url('a)b');display:none",
    ] {
        refused(
            &format!(
                "<p style=\"{}\">Additional fee</p>",
                style.replace('"', "&quot;")
            ),
            "The style display: none",
        );
    }
    // A line break ends a string unclosed.
    for style in [
        "font-family:'x\n;display:none",
        "font-family:'a\nb';color:red",
        "font-family:&quot;x\r;display:none",
        "font-family:'x",
        "color:rgb(0,0,0",
        "color:red;/* display:none",
        "background:url(a",
        "color:rgb(0,0,0];display:none",
        "color:red)",
        "grid-area:[a;display:none",
        "x:{a;display:none",
    ] {
        refused(
            &format!("<p style=\"{style}\">Additional fee</p>"),
            "never closed",
        );
    }
    // A function whose name ends in "url" isn't a URL, so its quote opens a
    // string; `url("…")` is a function like any other.
    refused(
        "<p style=\"x:myurl(a'b);display:none\">x</p>",
        "never closed",
    );
    // After `#` or `@`, `url` is a hash or an at-keyword: the bracket is an
    // ordinary one and the quote in it opens a string (PR #124 review 3.2).
    // The review's examples end in a string never closed, which is refused
    // on its own; without that end, `display: none` is what is read.
    for style in [
        "color:#url(a')');display:none;a:'",
        "color:@url(a')');display:none;a:'",
    ] {
        refused(
            &format!("<p style=\"{style}\">Additional fee</p>"),
            "never closed",
        );
    }
    for style in [
        "color:#url(a')');display:none",
        "color:@url(a')');display:none",
        "color:#URL(a')');display:none",
    ] {
        refused(
            &format!("<p style=\"{style}\">Additional fee</p>"),
            "The style display: none",
        );
    }
    // A `;` or comment inside `url(…)` is its own text: only the picture
    // is refused (spec §3.4), never a declaration read out of it.
    for style in [
        "background:url('a;display:none');color:red",
        "background:url(a/*;display:none*/c);color:red",
    ] {
        let p = problems(read(&format!("<p style=\"{style}\">x</p>")));
        assert!(
            p.contains("The style background shows a picture") && !p.contains("display"),
            "{style}: {p}"
        );
    }
    shown("<p style=\"font-family:'a)b';color:rgb(0,0,0)\">x</p>");
}

#[test]
fn merged_rows_kept() {
    // A cell spans its rows; the cells of the rows below go in the first
    // columns it doesn't cover, and a short row is filled at its end.
    assert_eq!(
        shown(
            "<table><tr><th>a</th><th>b</th><th>c</th></tr>\
             <tr><td rowspan=\"2\">x</td><td>y</td><td>z</td></tr>\
             <tr><td>v</td></tr>\
             <tr><td colspan=\"2\" rowspan=\"2\">w</td><td>u</td></tr>\
             <tr><td>t</td></tr></table>"
        ),
        "<table><tr><th><p>a</p></th><th><p>b</p></th><th><p>c</p></th></tr>\
         <tr><td rowspan=\"2\"><p>x</p></td><td><p>y</p></td><td><p>z</p></td></tr>\
         <tr><td><p>v</p></td><td><p></p></td></tr>\
         <tr><td colspan=\"2\" rowspan=\"2\"><p>w</p></td><td><p>u</p></td></tr>\
         <tr><td><p>t</p></td></tr></table>"
    );
    // A row without cells counts when a cell spans rows, as in a browser.
    assert_eq!(
        shown("<table><tr><td rowspan=\"2\">x</td><td>y</td></tr><tr></tr></table>"),
        "<table><tr><td rowspan=\"2\"><p>x</p></td><td><p>y</p></td></tr>\
         <tr><td><p></p></td></tr></table>"
    );
    // The reflowed tree carries the span, and the stored form too.
    let doc = read("<table><tr><td rowspan=\"2\">x</td><td>y</td></tr><tr><td>z</td></tr></table>")
        .unwrap();
    let tree = reflow_tree(&doc.filled, |_| None).unwrap().to_string();
    assert!(tree.contains(r#""rowspan":2"#), "{tree}");
    assert_eq!(tree.matches("rowspan").count(), 1, "{tree}");
    assert!(doc.filled.has_merged_cells());
    // What was read is laid out, a field in a cell spanning rows too.
    let doc = read(
        "<table><tr><td rowspan=\"2\">x <ds-signature></ds-signature></td><td>a</td></tr>\
         <tr><td>b</td></tr></table>",
    )
    .unwrap();
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let r = render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH).unwrap();
    assert_eq!(r.spots.len(), 1);
}

#[test]
fn merged_rows_must_fit_the_grid() {
    // A cell of a row below that runs into a cell coming down.
    refused(
        "<table><tr><td>a</td><td rowspan=\"2\">b</td></tr>\
         <tr><td colspan=\"2\">c</td></tr></table>",
        "/html[1]/body[1]/table[1]/tbody[1]/tr[2] invalid Row 2 of the table \
         has a cell that overlaps one coming down from a row above.",
    );
    // A span below the last row.
    refused(
        "<table><tr><td>a</td></tr><tr><td rowspan=\"2\">b</td></tr></table>",
        "Row 2 of the table has a rowspan that reaches below the table's last row.",
    );
    // An empty column before one a cell from above covers.
    refused(
        "<table><tr><td>a</td><td>b</td><td rowspan=\"2\">c</td></tr>\
         <tr><td>d</td></tr></table>",
        "Row 2 of the table leaves column 2 empty before a cell coming down from a row above.",
    );
    // Columns a span brings down count toward the 12.
    refused(
        "<table><tr><td colspan=\"11\">a</td><td rowspan=\"2\">b</td></tr>\
         <tr><td colspan=\"11\">c</td><td>d</td></tr></table>",
        "at most 12 columns",
    );
}

#[test]
fn merged_columns_kept() {
    // A cell spans its columns; a short row is filled at its end.
    assert_eq!(
        shown(
            "<table><tr><th>a</th><th>b</th><th>c</th></tr>\
             <tr><td colspan=\"2\">x</td><td>y</td></tr>\
             <tr><td colspan=\" 3 \">z</td></tr><tr><td>w</td></tr></table>"
        ),
        "<table><tr><th><p>a</p></th><th><p>b</p></th><th><p>c</p></th></tr>\
         <tr><td colspan=\"2\"><p>x</p></td><td><p>y</p></td></tr>\
         <tr><td colspan=\"3\"><p>z</p></td></tr>\
         <tr><td><p>w</p></td><td><p></p></td><td><p></p></td></tr></table>"
    );
    // The reflowed tree carries the span, and leaves out a span of one.
    let doc =
        read("<table><tr><td colspan=\"2\">x</td></tr><tr><td colspan=\"1\">y</td></tr></table>")
            .unwrap();
    let tree = reflow_tree(&doc.filled, |_| None).unwrap().to_string();
    assert!(tree.contains(r#""colspan":2"#), "{tree}");
    assert_eq!(tree.matches("colspan").count(), 1, "{tree}");
    // The stored form of a document without merged cells is unchanged.
    let plain = read("<table><tr><td>x</td></tr></table>").unwrap();
    let json = serde_json::to_string(&plain.filled).unwrap();
    assert!(!json.contains("colspan"), "{json}");
    // Spans count toward the 12 columns.
    refused(
        "<table><tr><td colspan=\"12\">x</td><td>y</td></tr></table>",
        "at most 12 columns",
    );
    // What was read is laid out, a field in a merged cell too.
    let doc = read(
        "<table><tr><th>a</th><th>b</th></tr>\
         <tr><td colspan=\"2\">x <ds-signature></ds-signature></td></tr></table>",
    )
    .unwrap();
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let r = render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH).unwrap();
    assert_eq!(r.spots.len(), 1);
}

#[test]
fn a_row_covered_from_above_is_kept() {
    // Every column of the second row comes down from the first: the row
    // stays, empty, as in a browser, and the document lays out.
    let source = "<table><tr><td rowspan=\"2\">x</td><td rowspan=\"2\">y</td></tr><tr></tr>\
                  <tr><td>a</td><td>b</td></tr></table>";
    assert_eq!(
        shown(source),
        "<table><tr><td rowspan=\"2\"><p>x</p></td><td rowspan=\"2\"><p>y</p></td></tr>\
         <tr></tr><tr><td><p>a</p></td><td><p>b</p></td></tr></table>"
    );
    let doc = read(source).unwrap();
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH).unwrap();
}

/// A `data:` URL of a `w` × `h` PNG.
fn png_url(w: u32, h: u32) -> String {
    use base64::Engine;
    let image =
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(w, h, image::Rgb([9, 99, 199])));
    let mut out = std::io::Cursor::new(Vec::new());
    image.write_to(&mut out, image::ImageFormat::Png).unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    )
}

fn figure(doc: &HtmlDocument) -> Vec<Figure> {
    doc.filled.pictures().into_iter().cloned().collect()
}

#[test]
fn pictures_are_blocks_of_their_own() {
    let src = png_url(30, 20);
    // In a paragraph, a picture ends the text before it and starts a block.
    let doc = read(&format!(
        "<p>Before <img src=\"{src}\" alt=\" Our logo \"> after</p>"
    ))
    .unwrap();
    assert!(doc.filled.has_pictures());
    let out = html(&doc.filled).unwrap();
    assert!(
        out.starts_with("<div lang=\"en\"><p>Before</p><img alt=\"Our logo\" width=\"30\" height=\"20\" src=\"data:image/png;base64,"),
        "{out}"
    );
    assert!(out.ends_with("\"><p>after</p></div>"), "{out}");
    let f = &figure(&doc)[0];
    assert_eq!(
        (f.format, f.pixel_width, f.pixel_height, f.alt.as_deref()),
        (PictureFormat::Png, 30, 20, Some("Our logo"))
    );
    // The ratio is kept from one of width and height.
    let doc = read(&format!("<p><img src=\"{src}\" width=\"90\"></p>")).unwrap();
    assert_eq!((figure(&doc)[0].width, figure(&doc)[0].height), (90, 60));
    let doc = read(&format!("<p><img src=\"{src}\" height=\"10\"></p>")).unwrap();
    assert_eq!((figure(&doc)[0].width, figure(&doc)[0].height), (15, 10));
    let doc = read(&format!(
        "<p><img src=\"{src}\" width=\"5\" height=\"50\"></p>"
    ))
    .unwrap();
    assert_eq!((figure(&doc)[0].width, figure(&doc)[0].height), (5, 50));
    // Kept from the ratio past 10000, both shrink together.
    let tall = png_url(1, 400);
    let doc = read(&format!("<p><img src=\"{tall}\" width=\"100\"></p>")).unwrap();
    assert_eq!(
        (figure(&doc)[0].width, figure(&doc)[0].height),
        (25, 10_000)
    );
    // Without alt, or with a blank one, it only decorates.
    let doc = read(&format!("<p><img src=\"{src}\" alt=\"  \"></p>")).unwrap();
    assert_eq!(figure(&doc)[0].alt, None);
    assert!(html(&doc.filled).unwrap().contains("<img alt=\"\" width"));
    // In a list item and a table cell, and alone in an element
    // removeEmptyTags names.
    let doc = read(&format!(
        "<ul><li><img src=\"{src}\">x</li></ul><table><tr><td><img src=\"{src}\"></td></tr></table>"
    ))
    .unwrap();
    assert_eq!(figure(&doc).len(), 2);
    let doc = read_html(
        &format!("<p>a</p><div><img src=\"{src}\"></div>"),
        &HtmlSettings {
            remove_empty_tags: vec!["div".into()],
            ..settings()
        },
        &[signer("1", "Signer")],
        &[],
    )
    .unwrap();
    assert_eq!(figure(&doc).len(), 1);
    // Without pictures, nothing changes.
    assert!(!read("<p>a</p>").unwrap().filled.has_pictures());
    // The signing app's tree numbers them in order.
    let doc = read(&format!(
        "<p><img src=\"{src}\" alt=\"A\"></p><ul><li><img src=\"{src}\" width=\"6\"></li></ul>"
    ))
    .unwrap();
    let tree = reflow_tree(&doc.filled, |_| None).unwrap();
    assert_eq!(
        tree[0],
        serde_json::json!({"type": "image", "ref": 0, "width": 30, "height": 20, "alt": "A"})
    );
    assert_eq!(
        tree[1]["content"][0]["content"][0],
        serde_json::json!({"type": "image", "ref": 1, "width": 6, "height": 4, "alt": ""})
    );
    // pictures() keeps the same order, the one the route fetches by.
    let widths: Vec<u32> = doc.filled.pictures().iter().map(|f| f.width).collect();
    assert_eq!(widths, [30, 6]);
}

/// A picture taller than the page is made smaller, also for a cell's space.
#[test]
fn a_tall_picture_fits_the_page_and_a_cell() {
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let src = png_url(100, 1000);
    for source in [
        format!("<p><img src=\"{src}\"></p>"),
        format!("<table><tr><td><img src=\"{src}\"></td></tr></table>"),
    ] {
        let doc = read(&source).unwrap();
        let r = render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH);
        assert!(r.is_ok(), "{}", source.replace(&src, ""));
    }
}

/// Spec §3.4: a style that shows a picture is refused by name, since
/// dropping it would hide the picture; quoted text isn't a function.
#[test]
fn pictures_in_styles_refused_by_name() {
    for (style, function) in [
        ("background-image:url(a.png)", "url"),
        ("background:#fff URL('a.png') no-repeat", "url"),
        ("list-style-image:url(data:image/png;base64,AA==)", "url"),
        ("border-image:url(a.png) 30 round", "url"),
        ("content:url(a.png)", "url"),
        ("cursor:url(a.cur), auto", "url"),
        ("mask:url(#m)", "url"),
        ("background-image:image-set('a.png' 1x)", "image-set"),
        (
            "background-image:-webkit-image-set(url(a.png) 1x)",
            "-webkit-image-set",
        ),
        (
            "background-image:cross-fade(url(a.png), url(b.png))",
            "cross-fade",
        ),
        ("background-image:element(#logo)", "element"),
        ("background-image:image('a.png')", "image"),
        ("background-image:src('a.png') !important", "src"),
        ("color:red;/* x */background:url(a.png)", "url"),
    ] {
        refused(
            &format!("<p style=\"{}\">Logo</p>", style.replace('"', "&quot;")),
            &format!("shows a picture with {function}(…)"),
        );
    }
    refused(
        "<table><tr><td style=\"background:url(a.png)\">x</td></tr></table>",
        "The style background shows a picture",
    );
    // Quoted text, a function that only ends in \"url\" and a gradient
    // aren't pictures of the sender's: they are dropped like other looks.
    shown("<p style=\"font-family:'url(x)'\">x</p>");
    shown("<p style=\"font-family:&quot;image(a)&quot;\">x</p>");
    shown("<p style=\"x:myurl(a)\">x</p>");
    shown("<p style=\"x:#url(a);y:@url(a)\">x</p>");
    shown("<p style=\"background:linear-gradient(red, blue)\">x</p>");
}

#[test]
fn pictures_refused_by_name() {
    let src = png_url(4, 4);
    refused("<p><img></p>", "<img> needs a src");
    refused(
        "<p><img src=\"https://example.com/a.png\"></p>",
        "must be a data: URL of a PNG, JPEG or GIF",
    );
    refused(
        "<p><img src=\"data:image/png;base64,%%\"></p>",
        "isn't valid base64",
    );
    refused(
        &format!(
            "<p><img src=\"{}\"></p>",
            src.replace("image/png", "image/jpeg")
        ),
        "can't be read as the format",
    );
    for bad in ["0", "10001", "1.5", "+4", "12px", ""] {
        refused(
            &format!("<p><img src=\"{src}\" width=\"{bad}\"></p>"),
            "The attribute width of <img> must be a whole number",
        );
        refused(
            &format!("<p><img src=\"{src}\" height=\"{bad}\"></p>"),
            "The attribute height of <img> must be a whole number",
        );
    }
    refused(
        &format!("<p><img src=\"{src}\" alt=\"{}\"></p>", "a".repeat(201)),
        "at most 200 characters",
    );
    refused(
        &format!("<p><img src=\"{src}\" alt=\"a\u{202e}b\"></p>"),
        "without control or direction characters",
    );
    for style in [
        "width: 10px",
        "MAX-WIDTH:100%",
        "transform: scale(2)",
        "object-fit: cover",
    ] {
        refused(
            &format!("<p><img src=\"{src}\" style=\"{style}\"></p>"),
            "of <img> isn't read: size it with its width and height attributes",
        );
    }
    refused(
        &format!("<h1>T <img src=\"{src}\"></h1>"),
        "<img> can't be inside a heading",
    );
    refused(
        &format!("<p><img src=\"{src}\" data-ds-type=\"text\"></p>"),
        "A field can't be on <img>",
    );
    for t in ["map", "picture"] {
        refused(
            &format!("<p>a<{t}>x</{t}></p>"),
            "use <img> with a data: URL",
        );
    }
    // 100 pictures are read; the 101st is a limit.
    let many = format!("<p><img src=\"{src}\"></p>").repeat(100);
    assert_eq!(figure(&read(&many).unwrap()).len(), 100);
    let p = problems(read(&format!("{many}<p><img src=\"{src}\"></p>")));
    assert!(
        p.contains("/html[1]/body[1]/p[101]/img[1] limit The source has more than 100 images."),
        "{p}"
    );
    // A picture too large is a limit found from its header.
    refused(
        &format!("<p><img src=\"{}\"></p>", png_url(4097, 1)),
        "larger than 4096 pixels a side",
    );
}

#[test]
fn pictures_lay_out() {
    let src = png_url(30, 20);
    let doc = read(&format!(
        "<p>a</p><p><img src=\"{src}\" alt=\"Logo\"></p><ul><li><img src=\"{src}\"></li></ul>\
         <table><tr><td>x <img src=\"{src}\"> y</td><td>z</td></tr></table>"
    ))
    .unwrap();
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH)
        .unwrap_or_else(|e| panic!("{e:?}"));
}

/// The spot below a picture, the PDF's Figure tags' alt texts, and for each
/// picture drawn on page 1 whether it is drawn as an artifact.
fn below_picture(attrs: &str) -> (PlacedSpot, Vec<String>, Vec<bool>) {
    let src = png_url(40, 30);
    let doc = read(&format!(
        "<p><img src=\"{src}\" {attrs}></p><p><input data-ds-type=\"text\" name=\"t\"></p>"
    ))
    .unwrap();
    let fonts = signxline_fonts::Fonts::load(None).unwrap();
    let r = render(&doc.filled, &fonts, time::OffsetDateTime::UNIX_EPOCH).unwrap();
    let pdf = lopdf::Document::load_mem(&r.pdf).unwrap();
    let alts = pdf
        .objects
        .values()
        .filter_map(|o| o.as_dict().ok())
        .filter(|d| d.get(b"S").ok().and_then(|s| s.as_name().ok()) == Some(b"Figure"))
        .map(|d| {
            let alt = d.get(b"Alt").unwrap().as_str().unwrap();
            String::from_utf8_lossy(alt).into_owned()
        })
        .collect();
    let page = *pdf.get_pages().get(&1).unwrap();
    let content = lopdf::content::Content::decode(&pdf.get_page_content(page)).unwrap();
    let (mut open, mut drawn) = (vec![], vec![]);
    for op in content.operations {
        match op.operator.as_str() {
            "BDC" | "BMC" => open.push(op.operands[0].as_name().unwrap().to_vec()),
            "EMC" => {
                open.pop();
            }
            "Do" => drawn.push(open.last().map(Vec::as_slice) == Some(b"Artifact")),
            _ => (),
        }
    }
    (r.spots.into_iter().next().unwrap(), alts, drawn)
}

#[test]
fn pictures_are_drawn_at_their_size_or_smaller() {
    // Letter, one-inch margins: a column 468 points wide, 648 high.
    let (spot, alts, drawn) = below_picture("width=\"400\" height=\"300\" alt=\"Logo\"");
    assert_eq!(spot.page, 1);
    assert!((372..402).contains(&spot.y), "{spot:?}");
    assert_eq!(alts, vec!["Logo".to_owned()]);
    assert_eq!(drawn, vec![false], "a Figure's content");
    // Wider than the column: 468 × 234.
    let (spot, _, _) = below_picture("width=\"2000\" height=\"1000\"");
    assert!((306..336).contains(&spot.y), "{spot:?}");
    // Taller than a page: 324 × 648, and the text goes on the next page.
    let (spot, _, _) = below_picture("width=\"1000\" height=\"2000\"");
    assert_eq!(spot.page, 2);
    assert!(spot.y < 110, "{spot:?}");
    // Without alt, a picture is no Figure: it only decorates.
    let (_, alts, drawn) = below_picture("");
    assert!(alts.is_empty());
    assert_eq!(drawn, vec![true], "drawn as an artifact");
}

/// A PNG of two rows of noise, one after the other: small as sent, since
/// the sender's encoder finds each row again, but written again by the
/// worker's encoder it is about as large as its pixels.
fn noisy_png_url(w: u32, h: u32) -> String {
    use base64::Engine;
    use image::ImageEncoder;
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    let mut seed: u32 = 7;
    let mut noise = || {
        seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (seed >> 24) as u8
    };
    let rows: Vec<Vec<u8>> = (0..2)
        .map(|_| (0..w * 3).map(|_| noise()).collect())
        .collect();
    let raw: Vec<u8> = (0..h)
        .flat_map(|y| rows[(y % 2) as usize].clone())
        .collect();
    let mut out = std::io::Cursor::new(Vec::new());
    PngEncoder::new_with_quality(&mut out, CompressionType::Best, FilterType::NoFilter)
        .write_image(&raw, w, h, image::ExtendedColorType::Rgb8)
        .unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(out.into_inner())
    )
}

#[test]
fn pictures_of_a_source_share_their_limits() {
    // 64 MiB of decoded pixels for the whole source: four pictures of
    // 2048 x 2048 take it all, a fifth is a limit.
    let big = format!("<p><img src=\"{}\"></p>", png_url(2048, 2048));
    assert_eq!(figure(&read(&big.repeat(4)).unwrap()).len(), 4);
    let p = problems(read(&big.repeat(5)));
    assert!(
        p.contains("/html[1]/body[1]/p[5]/img[1] limit The image is larger than 4096 pixels a side or 16 million pixels, or the source's images take more than 64 MiB once decoded."),
        "{p}"
    );
    // 8 MiB of rewritten bytes for the whole source: one noisy picture of
    // about 3 MiB passes, the third is a limit.
    let noisy = format!("<p><img src=\"{}\"></p>", noisy_png_url(1024, 1024));
    assert!(noisy.len() < 200_000, "{}", noisy.len());
    let one = figure(&read(&noisy).unwrap());
    let kept = one[0].data.len() * 3 / 4;
    assert!((2_900_000..4_100_000).contains(&kept), "{kept}");
    assert_eq!(figure(&read(&noisy.repeat(2)).unwrap()).len(), 2);
    let p = problems(read(&noisy.repeat(3)));
    assert!(
        p.contains("/html[1]/body[1]/p[3]/img[1] limit The source's images take more than 8 MiB once written again."),
        "{p}"
    );
}
