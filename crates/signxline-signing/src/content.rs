//! Reading and accepting a disclosure, delivery, and the signer's documents.
use crate::{
    Signer, SigningError as Error, SigningState,
    routes::Peer,
    session::Visit,
    state::{State, Step},
};
use axum::{
    Json,
    extract::{Path, Query, State as Shared},
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use signxline_api::{
    ApiError, pages,
    write::{Change, Fresh, Retry, SessionChange, SigningChange, Target, Writer, write_envelope},
};
use signxline_core::{
    envelope::{Action, Effect, RecipientKind, apply},
    geometry::PageBox,
};
use signxline_core::{
    fields::{Field, FieldKind as Kind, Place, PlacedField, Value as Answer, effective},
    tabs::numerical::stored_text,
};
use signxline_store::{TabKind, TabRow};
use std::{collections::BTreeMap, sync::Arc};
use time::format_description::well_known::Rfc3339;

pub(crate) fn hex(bytes: [u8; 32]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn shown(s: &Signer) -> Result<Value, Error> {
    let d = s
        .disclosure
        .as_ref()
        .filter(|_| s.step == Step::Disclosure)
        .ok_or(Error::WrongStep)?;
    if d.text.trim().is_empty() {
        tracing::error!("required signing disclosure is blank");
        return Err(Error::Fault(StatusCode::INTERNAL_SERVER_ERROR));
    }
    Ok(json!(d))
}

pub(crate) async fn disclosure(s: Signer) -> Result<Json<Value>, Error> {
    shown(&s).map(Json)
}

#[derive(Deserialize)]
pub(crate) struct Acceptance {
    hash: String,
}

pub(crate) async fn accept(
    Shared(state): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    s: Signer,
    body: Result<Json<Acceptance>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<State>, Error> {
    let d = shown(&s)?;
    if d["hash"] != body.map_err(|_| Error::InvalidValue)?.hash {
        return Err(Error::Conflict);
    }
    let ip = peer.map(|p| p.ip().to_string());
    let target = Target::new(&state.api, &s.writer, s.fresh.envelope.id, ip.clone());
    let time = target
        .now
        .format(&Rfc3339)
        .map_err(|_| Error::InvalidValue)?;
    write_envelope(
        &target,
        Retry::Never {
            version: s.fresh.envelope.version,
        },
        |fresh| {
            let mut recipient = s.recipient.clone();
            recipient.disclosure =
                Some(json!({"time":time,"ip":ip,"hash":d["hash"],"language":d["language"],"company":d["company"]}));
            let mut change = fresh.unchanged();
            change.events.push((
                Effect::Audit {
                    action: "disclosure_accepted",
                    details: BTreeMap::from([(
                        "recipient_id".into(),
                        recipient.recipient_id.to_string(),
                    )]),
                },
                fresh.envelope.status,
            ));
            change.signing = Some(SigningChange {
                recipient,
                session: SessionChange::Keep,
                values: None,
            });
            Ok(change)
        },
    )
    .await?;
    Ok(Json(
        Visit::of(&state, s.writer, &headers)
            .await?
            .state(&state)
            .await?,
    ))
}

pub(crate) async fn go(
    Shared(state): Shared<Arc<SigningState>>,
    Peer(peer): Peer,
    headers: HeaderMap,
    s: Signer,
) -> Result<Json<State>, Error> {
    if s.step == Step::Overview {
        let ip = peer.map(|p| p.ip().to_string());
        let target = Target::new(&state.api, &s.writer, s.fresh.envelope.id, ip.clone());
        let result = write_envelope(
            &target,
            Retry::Never {
                version: s.fresh.envelope.version,
            },
            |fresh| {
                let mut recipient = s.recipient.clone();
                recipient.delivery_ip = ip.clone();
                recipient.user_agent = headers
                    .get(header::USER_AGENT)
                    .and_then(|h| h.to_str().ok())
                    .map(str::to_owned);
                let action = Action::Delivered {
                    recipient_id: recipient.recipient_id,
                };
                let next = apply(&fresh.state(), &action, target.now)
                    .map_err(|_| ApiError::EnvelopeInvalidStatus)?;
                let mut change = Change::new(next, ());
                let session = if recipient.kind == RecipientKind::CertifiedDelivery {
                    SessionChange::ReadOnly
                } else {
                    SessionChange::Keep
                };
                change.signing = Some(SigningChange {
                    recipient,
                    session,
                    values: None,
                });
                Ok(change)
            },
        )
        .await;
        if !matches!(result, Err(signxline_api::write::WriteError::Lost)) {
            result?;
        }
    } else if s.step != Step::Fields
        && !(s.step == Step::ReadOnly && s.recipient.kind == RecipientKind::CertifiedDelivery)
    {
        return Err(Error::WrongStep);
    }
    Ok(Json(
        Visit::of(&state, s.writer, &headers)
            .await?
            .state(&state)
            .await?,
    ))
}

use signxline_core::visibility::Audience;
use signxline_store::{DocumentRow, SessionGrant};

pub(crate) struct VisibleContent<'a> {
    pub documents: Vec<&'a DocumentRow>,
    pub hashes: Vec<(u32, [u8; 32])>,
    pub fields: Vec<PlacedField>,
}

impl VisibleContent<'_> {
    // A directory rename leaves the holder's work valid. The signed values
    // still include the name printed at completion.
    pub(crate) fn revision(&self, member: Option<signxline_store::MemberId>) -> [u8; 32] {
        let mut fields = std::borrow::Cow::Borrowed(self.fields.as_slice());
        if let Some(id) = member {
            for (i, p) in self.fields.iter().enumerate() {
                if matches!(
                    p.field.kind,
                    Kind::FullName | Kind::FirstName | Kind::LastName
                ) {
                    fields.to_mut()[i].field.initial = Some(Answer::Text(id.0.to_string()));
                }
            }
        }
        signxline_core::fields::content_revision(&self.hashes, &fields)
    }

    pub(crate) fn require_visible(&self, id: u32) -> Result<(), Error> {
        if self.documents.iter().any(|d| d.document_id == id) {
            Ok(())
        } else {
            Err(Error::Fault(StatusCode::NOT_FOUND))
        }
    }
}

pub(crate) fn visible_content(f: &Fresh, grant: SessionGrant) -> Result<VisibleContent<'_>, Error> {
    let at = grant.at;
    if at.account != f.envelope.account_id
        || at.envelope != f.envelope.id
        || !f.session.as_ref().is_some_and(|s| {
            s.id == grant.session
                && s.member == grant.member
                && s.hold == grant.hold
                && s.guid == at.guid
                && s.auth_version == at.auth_version
        })
    {
        return Err(Error::SessionOver);
    }
    let r = f
        .recipients
        .iter()
        .find(|r| {
            r.recipient_id_guid == at.guid
                && r.recipient_id == at.recipient
                && r.auth_version == at.auth_version
        })
        .ok_or(Error::SessionOver)?;
    let documents = f.visible_documents(Audience::Recipient(at.guid, at.auth_version));
    let hashes = documents
        .iter()
        .map(|d| {
            (
                d.document_id,
                *f.working_hashes.get(&d.document_id).unwrap_or(&d.sha256),
            )
        })
        .collect::<Vec<_>>();
    let fields = project(f, r, &hashes);
    Ok(VisibleContent {
        documents,
        hashes,
        fields,
    })
}
fn failed(e: pages::Failed) -> Error {
    match e {
        pages::Failed::SessionOver => Error::SessionOver,
        pages::Failed::Busy => Error::Busy,
        pages::Failed::Api(e) => e.into(),
    }
}
pub(crate) async fn pages(
    state: &SigningState,
    writer: &Writer,
    visible: &VisibleContent<'_>,
    id: u32,
) -> Result<(Vec<PageBox>, Vec<String>), Error> {
    visible.require_visible(id)?;
    let grant = writer.signer().ok_or(Error::SessionOver)?;
    let pages = pages::page_list_of(&state.api, writer.account(), grant, id)
        .await
        .map_err(failed)?;
    let text =
        match pages::document_text(&state.api, writer.account(), grant, id, pages.len()).await {
            Ok(text) => text,
            Err(pages::Failed::SessionOver) => return Err(Error::SessionOver),
            Err(_) => {
                tracing::warn!(document = id, "no text for the pages of a document");
                vec![String::new(); pages.len()]
            }
        };
    Ok((pages, text))
}
pub(crate) fn readable(s: &Signer) -> Result<(), Error> {
    if matches!(s.step, Step::Fields | Step::ReadOnly) {
        Ok(())
    } else {
        Err(Error::WrongStep)
    }
}
#[derive(Deserialize)]
pub(crate) struct Page {
    doc: u32,
    page: u32,
}
#[derive(Deserialize)]
pub(crate) struct Width {
    width: u32,
}

pub(crate) async fn image(
    Shared(state): Shared<Arc<SigningState>>,
    s: Signer,
    Path(p): Path<Page>,
    Query(width): Query<Width>,
) -> Result<Response, Error> {
    readable(&s)?;
    let grant = s.writer.signer().ok_or(Error::SessionOver)?;
    visible_content(&s.fresh, grant)?.require_visible(p.doc)?;
    pages::page_image_of(
        &state.api,
        s.writer.account(),
        grant,
        p.doc,
        p.page,
        width.width,
    )
    .await
    .map_err(failed)
}
pub(crate) async fn text(
    Shared(state): Shared<Arc<SigningState>>,
    s: Signer,
    Path(p): Path<Page>,
) -> Result<Json<Value>, Error> {
    readable(&s)?;
    let visible = visible_content(&s.fresh, s.writer.signer().ok_or(Error::SessionOver)?)?;
    let (_, texts) = pages(&state, &s.writer, &visible, p.doc).await?;
    let t = texts
        .get(p.page.wrapping_sub(1) as usize)
        .ok_or(Error::Fault(StatusCode::NOT_FOUND))?;
    Ok(Json(json!({"text":t})))
}

pub(crate) async fn content(
    Shared(state): Shared<Arc<SigningState>>,
    s: Signer,
) -> Result<Json<Value>, Error> {
    readable(&s)?;
    let grant = s.writer.signer().ok_or(Error::SessionOver)?;
    let visible = visible_content(&s.fresh, grant)?;
    let mut documents = vec![];
    for d in &visible.documents {
        let (sizes, texts) = pages(&state, &s.writer, &visible, d.document_id).await?;
        let list = sizes
            .iter()
            .zip(texts)
            .map(|(p, t)| json!({"width":p.width,"height":p.height,"hasText":t.chars().any(|c| !c.is_whitespace() && c != char::REPLACEMENT_CHARACTER)}))
            .collect::<Vec<_>>();
        let mut item = json!({"id":d.document_id,"name":d.name,"pages":list});
        // Its tree is fetched when the document opens (Plan 2.4, spec §6).
        if let Some(reflow) = &d.reflow {
            item["reflow"] = crate::reflow::settings(&reflow.settings);
        }
        documents.push(item);
    }
    let signed = s.recipient.signed_hash.is_some();
    let revision = hex(visible.revision(grant.member));
    let placed = visible.fields;
    let mut adopted = json!({});
    if signed {
        for p in &placed {
            if let Some(Answer::Adopted(id)) = &p.field.initial {
                adopted[if p.field.kind == Kind::InitialHere {
                    "initials"
                } else {
                    "signature"
                }] = json!(id);
            }
        }
    } else {
        for a in s.fresh.adopted.iter().rev() {
            adopted[if a.initials { "initials" } else { "signature" }] = json!(a.id);
        }
    }
    let (fields, values) = wire(&s.fresh, &placed, signed)?;
    Ok(Json(
        json!({"documents":documents,"fields":fields,"values":values,"adopted":adopted,"revision":revision}),
    ))
}

fn place(f: &Fresh, tab: &TabRow) -> Option<Place> {
    let p = tab.position?;
    let area = f.areas.get(&tab.tab_id.0);
    Some(Place {
        document: tab.document_id?,
        page: p.page,
        x: area.map_or(p.x as f64, |a| a.x.into()),
        y: area.map_or(p.y as f64, |a| a.y.into()),
        width: area.map_or(p.width.into(), |a| a.width.into()),
        // The area of one line goes down to the page's edge.
        height: area.map_or(p.height.into(), |a| {
            let height = f64::from(a.height);
            if a.one_line {
                height.min(p.height.into())
            } else {
                height
            }
        }),
        option: (tab.tab_type == TabKind::Radio).then(|| tab.tab_id.to_string()),
    })
}

/// Project once. The wire representation and revision must agree even
/// when option labels change without a change to the submitted values.
pub(crate) fn project(
    f: &Fresh,
    recipient: &signxline_store::RecipientRow,

    docs: &[(u32, [u8; 32])],
) -> Vec<PlacedField> {
    let mut result = vec![];
    let tabs = &f.tabs;
    let mut children = BTreeMap::new();
    for tab in tabs
        .iter()
        .filter(|t| t.recipient_id == recipient.recipient_id)
    {
        if let Some(parent) = tab.parent_tab_id {
            children.entry(parent.0).or_insert_with(Vec::new).push(tab);
        }
    }
    let order = |p: &Place| {
        (
            docs.iter().position(|d| d.0 == p.document),
            p.page,
            p.y as i64,
            p.x as i64,
        )
    };
    for t in tabs
        .iter()
        .filter(|t| t.recipient_id == recipient.recipient_id)
    {
        let TabKind::Tab(kind) = t.tab_type else {
            continue;
        };
        let radios = children.remove(&t.tab_id.0).unwrap_or_default();
        // Never expose a partial set of choices or its shared answer.
        if radios
            .iter()
            .any(|r| !docs.iter().any(|d| Some(d.0) == r.document_id))
        {
            continue;
        }
        let mut places = if kind == Kind::RadioGroup {
            radios
                .iter()
                .filter_map(|r| place(f, r))
                .collect::<Vec<_>>()
        } else {
            place(f, t).into_iter().collect()
        };
        places.retain(|p| docs.iter().any(|d| d.0 == p.document));
        places.sort_by_key(order);
        let Some(first) = places.first() else {
            continue;
        };
        let items = &t.props.list_items;
        let options = if kind == Kind::RadioGroup {
            radios.iter().map(|r| r.tab_id.to_string()).collect()
        } else {
            (0..items.len()).map(|index| index.to_string()).collect()
        };
        // Keep both labels and sender values in the revision, even when IDs stay fixed.
        let option_texts = items
            .iter()
            .map(|i| i.text.clone())
            .chain(items.iter().map(|i| i.value.clone()))
            .chain(radios.iter().map(|r| r.value.clone()))
            .collect();
        let locked = radios.iter().any(|r| r.locked == Some(true))
            || t.locked.unwrap_or(false)
            || matches!(
                kind,
                Kind::FullName
                    | Kind::FirstName
                    | Kind::LastName
                    | Kind::EmailAddress
                    | Kind::Note
                    | Kind::DateSigned
            );
        let required = radios.iter().any(|r| r.required == Some(true))
            || t.required
                .or_else(|| t.props.optional.map(|o| !o))
                .unwrap_or(matches!(kind, Kind::SignHere | Kind::InitialHere));
        let text = |v: &str| Some(Answer::Text(v.to_owned()));
        let initial = match kind {
            Kind::FullName
            | Kind::FirstName
            | Kind::LastName
            | Kind::EmailAddress
            | Kind::DateSigned
                if recipient.signed_hash.is_some() =>
            {
                text(&t.value)
            }
            Kind::SignHere | Kind::InitialHere if recipient.signed_hash.is_some() => {
                t.value.parse().ok().map(Answer::Adopted)
            }
            Kind::FullName => text(recipient.person().name),
            Kind::FirstName => text(
                recipient
                    .person()
                    .name
                    .split_whitespace()
                    .next()
                    .unwrap_or_default(),
            ),
            Kind::LastName => text(
                {
                    let mut words = recipient.person().name.split_whitespace();
                    words.next();
                    words.next_back()
                }
                .unwrap_or_default(),
            ),
            Kind::EmailAddress => text(recipient.person().email),
            Kind::DateSigned => text(&f.signing_date),
            Kind::Numerical => t
                .props
                .numerical
                .as_ref()
                .and_then(|n| n.value)
                .map(|a| Answer::Text(stored_text(a).replace(',', ""))),
            Kind::Checkbox => Some(Answer::Checked(t.props.selected.unwrap_or(false))),
            Kind::SignHere | Kind::InitialHere => None,
            Kind::RadioGroup => radios
                .iter()
                .find(|r| r.props.selected == Some(true))
                .map(|r| Answer::Text(r.tab_id.to_string())),
            Kind::List => items
                .iter()
                .position(|i| i.selected)
                .or_else(|| {
                    items
                        .iter()
                        .position(|i| !t.value.is_empty() && i.value == t.value)
                })
                .map(|index| Answer::Text(index.to_string())),
            _ => text(&t.value),
        };
        // Keep the question in the revision the signer accepts. The stored
        // tab label still identifies the field to the sender.
        let label = if !locked && !t.props.tooltip.trim().is_empty() {
            t.props.tooltip.clone()
        } else if t.label.is_empty() {
            format!(
                "{} (document {}, page {})",
                kind.type_name(),
                first.document,
                first.page
            )
        } else {
            t.label.clone()
        };
        let field = Field {
            id: t.tab_id.0,
            kind,
            locked,
            required,
            options,
            initial,
            max_length: t.props.max_length,
            numerical: t.props.numerical.clone(),
        };
        result.push(PlacedField {
            field,
            label,
            option_texts,
            places,
        });
    }
    result.sort_by_key(|p| order(&p.places[0]));
    result
}

fn wire(f: &Fresh, placed: &[PlacedField], signed: bool) -> Result<(Vec<Value>, Value), Error> {
    let mut values = json!({});
    let mut fields = Vec::new();
    let answers = f
        .signing_values
        .iter()
        .map(|v| (v.0, v))
        .collect::<BTreeMap<_, _>>();
    for p in placed {
        let field = &p.field;
        let (seq, saved) = match answers.get(&field.id).copied().filter(|_| !signed) {
            Some((_, seq, v)) => (
                *seq,
                Some(
                    v.clone()
                        .map(serde_json::from_value::<Answer>)
                        .transpose()
                        .map_err(|_| Error::Fault(StatusCode::INTERNAL_SERVER_ERROR))?,
                ),
            ),
            None => (0, None),
        };
        values[field.id.to_string()] = json!({"value":effective(field,saved.as_ref()),"seq":seq});
        let places = p
            .places
            .iter()
            .map(|x| {
                let mut item = json!({
                    "document": x.document, "page": x.page, "x": x.x, "y": x.y,
                    "width": x.width, "height": x.height
                });
                if let Some(option) = &x.option {
                    item["option"] = json!(option);
                    // What the button is called; its ID means nothing to a signer.
                    let named = field.options.iter().zip(&p.option_texts);
                    let text = named.into_iter().find(|(id, _)| *id == option);
                    item["text"] = json!(text.map(|(_, text)| text));
                }
                item
            })
            .collect::<Vec<_>>();
        let mut item = json!({
            "id": field.id, "kind": field.kind.type_name(), "places": places,
            "label": p.label, "required": field.required, "locked": field.locked
        });
        if let Some(saved) = f.laid.iter().find(|v| v.tab.0 == field.id) {
            item["lines"] = json!(
                saved
                    .laid
                    .lines
                    .iter()
                    .map(|l| l.text())
                    .collect::<Vec<_>>()
            );
            item["size"] = json!(saved.laid.size);
        }
        if field.kind == Kind::List {
            item["options"] = Value::Array(
                field
                    .options
                    .iter()
                    .zip(&p.option_texts)
                    .map(|(v, t)| json!({"value":v,"text":t}))
                    .collect(),
            );
        }
        if field.kind == Kind::RadioGroup {
            item["options"] = json!(field.options);
        }
        if let Some(max) = field.max_length {
            item["maxLength"] = json!(max);
        }
        if let Some(n) = &field.numerical {
            item["numerical"] = json!({"min":stored_text(n.min).replace(',',""),"max":stored_text(n.max).replace(',',""),"currency":n.currency_code,"locale":n.policy.culture});
            if let Some(locale) = &n.policy.culture {
                item["locale"] = json!(locale);
            }
        }
        fields.push(item);
    }
    Ok((fields, values))
}
