use super::*;
use base64::prelude::*;
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_core::tabs::{TabType, default_size};

#[derive(Clone, Default, Serialize)]
pub(crate) struct View {
    pub revision: u64,
    pub entries: Option<Entries>,
    pub unsaved: bool,
    pub sent: bool,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Entries {
    signers: Vec<Signer>,
    in_order: bool,
    subject: String,
    message: String,
}
#[derive(Clone, Deserialize, Serialize)]
struct Signer {
    name: String,
    email: String,
    fields: Vec<Field>,
}
#[derive(Clone, Deserialize, Serialize)]
struct Field {
    page: u32,
    x: i32,
    y: i32,
    kind: Kind,
}
#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
enum Kind {
    Signature,
    Initials,
    DateSigned,
    FullName,
}
impl Kind {
    fn tab(self) -> TabType {
        match self {
            Self::Signature => TabType::SignHere,
            Self::Initials => TabType::InitialHere,
            Self::DateSigned => TabType::DateSigned,
            Self::FullName => TabType::FullName,
        }
    }
}
impl Entries {
    pub(crate) fn recipients(&self, pages: &[crate::items::PageSize]) -> Result<Value, Error> {
        if !(1..=20).contains(&self.signers.len())
            || self.subject.trim().is_empty()
            || self.subject.chars().count() > 100
            || self.message.chars().count() > 10000
        {
            return Err(Error::Stale);
        }
        let mut signers = vec![];
        for (i, s) in self.signers.iter().enumerate() {
            if s.name.trim().is_empty()
                || !signxline_core::email::email_is_valid(&s.email)
                || !s.fields.iter().any(|f| f.kind == Kind::Signature)
            {
                return Err(Error::Stale);
            }
            let mut tabs = std::collections::BTreeMap::new();
            for f in &s.fields {
                let t = f.kind.tab();
                let (w, h) = default_size(t, None, None, (None, None)).ok_or(Error::Unexpected)?;
                let page = pages
                    .get(f.page.checked_sub(1).ok_or(Error::Stale)? as usize)
                    .ok_or(Error::Stale)?;
                if f.x < 0
                    || f.y < 0
                    || f.x as f64 + w as f64 > page.width
                    || f.y as f64 + h as f64 > page.height
                {
                    return Err(Error::Stale);
                }
                tabs.entry(t.list_name())
                    .or_insert_with(Vec::new)
                    .push(json!({
                        "documentId": "1", "pageNumber": f.page.to_string(),
                        "xPosition": f.x.to_string(), "yPosition": f.y.to_string()
                    }));
            }
            let order = if self.in_order { i + 1 } else { 1 };
            signers.push(json!({
                "recipientId": (i+1).to_string(), "routingOrder": order.to_string(),
                "name": s.name, "email": s.email, "tabs": tabs
            }));
        }
        Ok(json!({"signers":signers}))
    }
    /// The file goes straight into the text of the request: as a value of `serde_json` it
    /// would be in memory several times, and it can have 256 MiB.
    pub fn body(&self, recipients: Value, name: &str, pdf: Vec<u8>) -> bytes::Bytes {
        const MARK: &str = "@";
        const CONTENT: &str = "\"documentBase64\":\"";
        let document = json!({
            "documentId": "1", "name": name, "fileExtension": "pdf", "documentBase64": MARK
        })
        .to_string();
        let start = json!({
            "status": "created", "emailSubject": self.subject, "emailBlurb": self.message,
            "recipients": recipients
        })
        .to_string();
        // A quote in a name is escaped, so the first of these is the property itself.
        let (before, after) = document
            .split_once(&format!("{CONTENT}{MARK}"))
            .unwrap_or_default();
        let start = start.strip_suffix('}').unwrap_or_default();
        let size = start.len() + document.len() + 4 * pdf.len().div_ceil(3) + 32;
        let mut text = String::with_capacity(size);
        text.push_str(start);
        text.push_str(",\"documents\":[");
        text.push_str(before);
        text.push_str(CONTENT);
        BASE64_STANDARD.encode_string(pdf, &mut text);
        text.push_str(after);
        text.push_str("]}");
        text.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::items::PageSize;
    use signxline_core::tabs::{TabContext, TabInput, check_tab};
    fn page() -> PageSize {
        PageSize {
            width: 200.,
            height: 200.,
            rotation: 0,
        }
    }
    fn entries() -> Entries {
        serde_json::from_value(json!({"signers":[{"name":"A","email":"a@example.org","fields":[{"kind":"signature","page":1,"x":60,"y":160}]}],"subject":"S","message":"","inOrder":false})).unwrap()
    }
    #[test]
    fn draft_contains_the_copy_and_no_path() {
        let e = entries();
        let recipients = e.recipients(&[page()]).unwrap();
        let name = r#"a","documentBase64":"@.pdf"#;
        let bytes = e.body(recipients.clone(), name, b"%PDF-".to_vec());
        let request: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            request,
            json!({
                "status":"created","emailSubject":"S","emailBlurb":"","recipients":recipients,
                "documents":[{"documentId":"1","name":name,"fileExtension":"pdf","documentBase64":"JVBERi0="}]
            })
        );
    }
    #[test]
    fn sizes_and_wire_tabs() {
        let types = include_str!("../../../src/server/types.ts");
        let mut e = entries();
        for kind in [
            Kind::Signature,
            Kind::Initials,
            Kind::DateSigned,
            Kind::FullName,
        ] {
            let t = kind.tab();
            let (w, h) = default_size(t, None, None, (None, None)).unwrap();
            let key = serde_json::to_value(kind).unwrap();
            assert!(types.contains(&format!(
                "{}: {{ width: {w}, height: {h} }}",
                key.as_str().unwrap()
            )));
            e.signers[0].fields.push(Field {
                page: 1,
                x: 1,
                y: 2,
                kind,
            });
            let recipients = e.recipients(&[page()]).unwrap();
            let v = &recipients["signers"][0]["tabs"][t.list_name()][0];
            let field = |k: &str| Some(v[k].as_str().unwrap().to_owned());
            let input = TabInput {
                document_id: field("documentId"),
                page_number: field("pageNumber"),
                x_position: field("xPosition"),
                y_position: field("yPosition"),
                ..Default::default()
            };
            check_tab(
                t,
                &input,
                &TabContext {
                    holder: 1,
                    documents: &[1],
                    pages: None,
                    index: 0,
                },
            )
            .unwrap();
        }
    }
    #[test]
    fn limits_and_order() {
        let mut e = entries();
        e.subject = "é".repeat(100);
        e.message = "a".repeat(10000);
        e.signers.resize(20, e.signers[0].clone());
        for ordered in [true, false] {
            e.in_order = ordered;
            let r = e.recipients(&[page()]).unwrap();
            assert_eq!(
                r["signers"][19]["routingOrder"],
                if ordered { "20" } else { "1" }
            );
        }
        let invalid = |change: fn(&mut Entries)| {
            let mut v = e.clone();
            change(&mut v);
            assert!(v.recipients(&[page()]).is_err())
        };
        invalid(|v| v.subject.clear());
        invalid(|v| v.subject.push('a'));
        invalid(|v| v.message.push('a'));
        invalid(|v| v.signers.clear());
        invalid(|v| v.signers.push(v.signers[0].clone()));
        invalid(|v| v.signers[0].name.clear());
        invalid(|v| v.signers[0].email = "a@".into());
        invalid(|v| v.signers[0].fields.clear());
        invalid(|v| v.signers[0].fields[0].x += 1);
        invalid(|v| v.signers[0].fields[0].page = 0);
    }
}
