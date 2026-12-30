//! A decision uses the fields and immutable images read under the envelope lock.
use crate::{
    Signer, SigningError as Error, SigningState,
    content::hex,
    routes::Peer,
    session::{Visit, screen},
    state::{State, Step},
    values::{fields_of, validate},
};
use axum::{
    Json,
    extract::{State as Shared, rejection::JsonRejection},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::json;
use signxline_api::{
    ApiError,
    write::{Change, Fresh, Retry, SessionChange, SigningChange, Target, write_envelope},
};
use signxline_core::{
    envelope::{Action, Transition, apply},
    fields::{self, Value},
};
use signxline_store::RecipientRow;
use std::{collections::BTreeMap, sync::Arc};
use uuid::Uuid;

#[derive(Deserialize)]
pub(crate) struct Final {
    revision: String,
    #[serde(deserialize_with = "unique_answers")]
    values: BTreeMap<Uuid, Option<serde_json::Value>>,
}

// A map collected by serde would silently overwrite an earlier answer.
fn unique_answers<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<BTreeMap<Uuid, Option<serde_json::Value>>, D::Error> {
    struct AnswersVisitor;
    impl<'de> serde::de::Visitor<'de> for AnswersVisitor {
        type Value = BTreeMap<Uuid, Option<serde_json::Value>>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("one answer per field")
        }
        fn visit_map<M: serde::de::MapAccess<'de>>(
            self,
            mut map: M,
        ) -> Result<Self::Value, M::Error> {
            let mut answers = BTreeMap::new();
            while let Some((id, value)) = map.next_entry()? {
                if answers.insert(id, value).is_some() {
                    return Err(serde::de::Error::custom("duplicate field"));
                }
            }
            Ok(answers)
        }
    }
    d.deserialize_map(AnswersVisitor)
}
#[derive(Deserialize)]
pub(crate) struct Decline {
    reason: String,
}

enum Problem {
    Missing(Vec<Uuid>),
    Error(Error),
}
impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        Self::Error(e)
    }
}
type Answers = BTreeMap<Uuid, Value>;
fn answers(
    body: &Final,
    f: &Fresh,
    r: &mut RecipientRow,
    grant: signxline_store::SessionGrant,
) -> Result<Answers, Problem> {
    if !f.signing_access_complete() {
        return Err(Error::Conflict.into());
    }
    let (revision, fields) = fields_of(f, grant)?;
    if body.revision != hex(revision) {
        return Err(Error::Conflict.into());
    }
    let mut values = Answers::new();
    let mut images = BTreeMap::new();
    let mut invalid = Vec::new();
    let mut omitted = Vec::new();
    let mut pending = body.values.clone();
    for field in &fields {
        let id = field.id;
        let supplied = pending.remove(&id);
        if supplied.is_none()
            && !field.locked
            && (f.signing_values.iter().any(|(key, _, _)| *key == id)
                || match &field.initial {
                    Some(Value::Text(t)) => {
                        !t.is_empty()
                            || matches!(
                                field.kind,
                                fields::FieldKind::RadioGroup | fields::FieldKind::List
                            )
                    }
                    Some(Value::Checked(true) | Value::Adopted(_)) => true,
                    _ => false,
                })
        {
            omitted.push(id);
        }
        let value = if field.locked {
            let Some(v) = field.initial.clone() else {
                continue;
            };
            v
        } else if let Some(v) = supplied.flatten() {
            let Ok(v) = serde_json::from_value(v) else {
                invalid.push(id);
                continue;
            };
            if validate(f, field, &v).is_err() {
                invalid.push(id);
                continue;
            }
            v
        } else {
            // The final map replaces the entire editable draft, including sender defaults.
            Value::Clear
        };
        if let Value::Adopted(image) = value {
            let a = f
                .adopted
                .iter()
                .find(|a| a.id == image)
                .ok_or(Error::InvalidValue)?;
            images.insert(image, a.sha256);
        }
        values.insert(id, value);
    }
    invalid.extend(pending.into_keys());
    if !invalid.is_empty() {
        return Err(Error::InvalidFields(invalid).into());
    }
    let mut missing = fields::missing(&fields, &values);
    for id in omitted {
        if !missing.contains(&id) {
            missing.push(id);
        }
    }
    if !missing.is_empty() {
        return Err(Problem::Missing(missing));
    }
    r.signed_hash = Some(fields::signed_hash(&revision, &values, &images));
    Ok(values)
}

pub(crate) async fn finish(
    Shared(state): Shared<Arc<SigningState>>,
    peer: Peer,
    headers: HeaderMap,
    s: Signer,
    body: Result<Json<Final>, JsonRejection>,
) -> Result<Response, Error> {
    decide(
        state,
        peer,
        headers,
        s,
        Ok(body.map_err(|_| Error::InvalidValue)?.0),
    )
    .await
}
pub(crate) async fn decline(
    Shared(state): Shared<Arc<SigningState>>,
    peer: Peer,
    headers: HeaderMap,
    s: Signer,
    body: Result<Json<Decline>, JsonRejection>,
) -> Result<Response, Error> {
    let reason = body.map_err(|_| Error::InvalidValue)?.0.reason;
    if reason.trim().is_empty() || reason.contains('\0') || reason.chars().count() > 1000 {
        return Err(Error::InvalidValue);
    }
    decide(state, peer, headers, s, Err(reason)).await
}

async fn decide(
    state: Arc<SigningState>,
    Peer(peer): Peer,
    headers: HeaderMap,
    s: Signer,
    decision: Result<Final, String>,
) -> Result<Response, Error> {
    let ip = peer.map(|p| p.ip().to_string());
    let target = Target::new(&state.api, &s.writer, s.fresh.envelope.id, ip.clone());
    use signxline_oauth::random;
    let secret = random::token();
    let (problem, own, ended) = write_envelope(&target, Retry::Fresh, |f| {
        let unchanged = |value| {
            Ok(Change::new(
                Transition {
                    state: f.state(),
                    effects: vec![],
                },
                (value, false, false),
            ))
        };
        let mut recipient = f
            .recipients
            .iter()
            .find(|r| r.recipient_id_guid == s.recipient.recipient_id_guid)
            .cloned()
            .ok_or(ApiError::EnvelopeInvalidStatus)?;
        let recipient_id = recipient.recipient_id;
        let step = screen(f, &recipient, s.disclosure.as_ref());
        let (action, values) = match &decision {
            Ok(body) if step == Step::Fields => {
                let values = match answers(
                    body,
                    f,
                    &mut recipient,
                    s.writer.signer().ok_or(ApiError::EnvelopeInvalidStatus)?,
                ) {
                    Ok(v) => v,
                    Err(p) => return unchanged(Some(p)),
                };
                (Action::Completed { recipient_id }, Some(values))
            }
            Ok(_) if matches!(step, Step::Done | Step::Voided | Step::Declined) => {
                return unchanged(None);
            }
            Err(reason) if matches!(step, Step::Fields | Step::Overview | Step::Disclosure) => {
                recipient.decline_reason = Some(reason.clone());
                (Action::Declined { recipient_id }, None)
            }
            _ => return unchanged(Some(Error::WrongStep.into())),
        };
        recipient.signing_ip = ip.clone();
        recipient.user_agent = headers
            .get(header::USER_AGENT)
            .and_then(|h| h.to_str().ok())
            .map(str::to_owned);
        let next =
            apply(&f.state(), &action, target.now).map_err(|_| ApiError::EnvelopeInvalidStatus)?;
        let own = values.is_some()
            && s.session.view.is_none()
            // The device is the host's.
            && recipient.host.is_none()
            && signxline_api::download::file_rights(
                f,
                &signxline_store::DownloadTarget::recipient(recipient.recipient_id_guid,recipient.auth_version,s.session.member),
            )
            .own_copy;
        let ended = s.session.member.is_some() && !own;
        let mut change = Change::new(next, (None, own, ended));
        change.signing = Some(SigningChange {
            recipient,
            session: if own {
                SessionChange::OwnCopy(random::hash(secret.expose()))
            } else if ended {
                SessionChange::End
            } else {
                SessionChange::Keep
            },
            values,
        });
        Ok(change)
    })
    .await?;
    match problem {
        Some(Problem::Error(e)) => Err(e),
        Some(Problem::Missing(fields)) => Ok((
            StatusCode::UNPROCESSABLE_ENTITY,
            Json(json!({"error":"missing_values","fields":fields})),
        )
            .into_response()),
        None if own => {
            // The download cookie replaces the signing session.
            let mut done = json!({"step":"done","ownCopy":true,"idleSeconds":1200});
            if let Some(brand) = s.brand {
                done["brand"] = json!(crate::brand::page(&brand, &s.writer.account().name, true));
                if let Some(url) = brand
                    .landing_pages
                    .get(&signxline_store::LandingPage::Completed)
                {
                    done["redirect"] = json!(url);
                }
            }
            Ok((
                [(header::SET_COOKIE, crate::download::cookie(&state, &secret))],
                Json(done),
            )
                .into_response())
        }
        None if ended => {
            // All tabs ended in the decision transaction.
            let (step, page) = if decision.is_ok() {
                (Step::Done, signxline_store::LandingPage::Completed)
            } else {
                (Step::Declined, signxline_store::LandingPage::Decline)
            };
            let mut done = State::only(step, state.api.session_idle);
            if let Some(brand) = s.brand {
                done.brand = Some(crate::brand::page(&brand, &s.writer.account().name, true));
                done.redirect = brand.landing_pages.get(&page).cloned();
            }
            Ok(Json(done).into_response())
        }
        None => Ok(Json(
            Visit::of(&state, s.writer, &headers)
                .await?
                .state(&state)
                .await?,
        )
        .into_response()),
    }
}

pub(crate) async fn later(
    Shared(state): Shared<Arc<SigningState>>,
    visit: Visit,
) -> Result<Json<State>, Error> {
    let grant = visit.writer.signer().ok_or(Error::SessionOver)?;
    if visit.needs_phone() {
        return Err(Error::WrongStep);
    }
    let redirect = visit.redirect(&state, "cancel").await?;
    let target = Target::new(&state.api, &visit.writer, grant.at.envelope, None);
    signxline_api::entry::leave(&target).await?;
    let step = if visit.is_guest() {
        Step::Returned
    } else {
        Step::Later
    };
    Ok(Json(State {
        redirect,
        ..visit.only(step, &state)
    }))
}
