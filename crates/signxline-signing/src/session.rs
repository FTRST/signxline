//! A session on the wire: its cookie, who comes with it, and the step they
//! are at.

use std::sync::Arc;

use axum::extract::rejection::PathRejection;
use axum::extract::{FromRequestParts, Path, Request, State as Shared};
use axum::http::request::Parts;
use axum::http::{HeaderMap, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use signxline_api::ApiError;
use signxline_api::disclosure;
use signxline_api::entry;
use signxline_api::write::{Fresh, HostStep, InPerson, SignerView, Target, Writer};
use signxline_core::Secret;
use signxline_core::envelope::{EnvelopeStatus, RecipientStatus};
use signxline_core::mail::own_or;
use signxline_oauth::random;
use signxline_store::{RecipientRow, SigningSessionRow};
use time::format_description::well_known::Rfc3339;
use uuid::Uuid;

use crate::error::{Over, SigningError, over_with};
use crate::state::{Document, Envelope, Sender, SigningConfig, SigningState, State, Step};

/// The cookie's name over HTTPS. `__Secure-` keeps plain HTTP from setting it;
/// `__Host-` would need the path `/`.
const COOKIE: &str = "__Secure-signxline_signing";
/// Browsers refuse the prefix without `Secure`.
const PLAIN_COOKIE: &str = "signxline_signing";

fn cookie_name(config: &SigningConfig) -> &'static str {
    if config.plain_http() {
        PLAIN_COOKIE
    } else {
        COOKIE
    }
}

/// The `Set-Cookie` of a new session. Its path is the session's own, so that
/// two envelopes in two tabs don't disturb each other. A page in a frame of
/// another site gets `Lax` cookies never, so it needs `None`; over plain HTTP a
/// browser takes no such cookie, and there both pages are on loopback.
pub(crate) fn cookie(config: &SigningConfig, id: Uuid, secret: &Secret, framed: bool) -> String {
    let scope = if config.plain_http() {
        "HttpOnly; SameSite=Lax"
    } else if framed {
        "Secure; HttpOnly; SameSite=None; Partitioned"
    } else {
        "Secure; HttpOnly; SameSite=Lax"
    };
    format!(
        "{}={}; Path=/signing/api/sessions/{id}; {scope}",
        cookie_name(config),
        secret.expose()
    )
}

/// An explicit credential always takes precedence, even if malformed.
fn secret_hash(config: &SigningConfig, headers: &HeaderMap) -> Option<[u8; 32]> {
    let mut authorization = headers.get_all(header::AUTHORIZATION).iter();
    if let Some(value) = authorization.next() {
        let (scheme, secret) = value.to_str().ok()?.split_once(' ')?;
        return (authorization.next().is_none()
            && scheme.eq_ignore_ascii_case("Bearer")
            && !secret.is_empty())
        .then(|| random::hash(secret));
    }
    let name = cookie_name(config);
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(given, _)| *given == name)
        .map(|(_, secret)| random::hash(secret))
}

/// A signer whose session holds, wherever they are on their way.
pub(crate) struct Visit {
    pub(crate) writer: Writer,
    view: SignerView,
    brand: Option<Box<signxline_store::Brand>>,
    disclosure: Option<disclosure::Shown>,
}

impl Visit {
    /// Who comes with the request's secret to the session `id`.
    pub(crate) async fn enter(
        state: &SigningState,
        headers: &HeaderMap,
        id: Uuid,
    ) -> Result<Visit, SigningError> {
        let secret = secret_hash(&state.config, headers).ok_or(SigningError::NoCookie)?;
        // Check before resume can renew the session.
        if headers.contains_key(header::AUTHORIZATION)
            && state
                .api
                .store
                .session_frame_ancestors(id)
                .await
                .map_err(fault)?
                .is_empty()
        {
            return Err(SigningError::NoCookie);
        }
        let writer = entry::resume(&state.api, id, secret).await?;
        Visit::of(state, writer, headers).await
    }

    /// The visit of `writer`, read anew.
    pub(crate) async fn of(
        state: &SigningState,
        writer: Writer,
        headers: &HeaderMap,
    ) -> Result<Visit, SigningError> {
        let envelope = writer.signer().as_ref().map(|grant| grant.at.envelope);
        let envelope = envelope.ok_or_else(|| ApiError::internal("signing", &"no session"))?;
        let target = Target::new(&state.api, &writer, envelope, None);
        let view = Fresh::load_for_signer(&target).await?;
        let disclosure = if let SignerView::Envelope(fresh) = &view
            && signer(&writer, fresh)?.disclosure.is_none()
        {
            let langs = preferred_languages(headers);
            let mut tx = member_tx(state, &writer).await?;
            let shown =
                disclosure::preferred(&mut *tx, writer.account(), fresh.envelope.brand, &langs)
                    .await?;
            tx.rollback().await.map_err(fault)?;
            Some(shown)
        } else {
            None
        };
        let account = writer.account().id;
        let key = match &view {
            SignerView::Envelope(f) => f.envelope.brand,
            _ => {
                let mut tx = member_tx(state, &writer).await?;
                let row = tx
                    .get_envelope(
                        account,
                        envelope,
                        &writer.viewer(),
                        signxline_store::EnvelopeKind::Envelope,
                    )
                    .await
                    .map_err(fault)?;
                tx.rollback().await.map_err(fault)?;
                row.and_then(|r| r.brand)
            }
        };
        let brand = if let Some(key) = key {
            let mut tx = member_tx(state, &writer).await?;
            let brand = tx.brand(account, key).await.map_err(fault)?;
            tx.rollback().await.map_err(fault)?;
            brand.map(Box::new)
        } else {
            None
        };
        Ok(Visit {
            brand,
            writer,
            view,
            disclosure,
        })
    }

    /// The step they are at, by the table of the spec (§6), and what belongs to
    /// it.
    pub(crate) async fn state(&self, state: &SigningState) -> Result<State, SigningError> {
        let only = |step| self.only(step, state);
        let fresh = match &self.view {
            SignerView::Phone(c) => {
                if let Some(until) = &c.locked_until {
                    return Ok(State {
                        locked_until: Some(until.clone()),
                        lock_seconds: c.lock_seconds,
                        redirect: self.redirect(state, "access_code_failed").await?,
                        ..only(Step::Locked)
                    });
                }
                let step = if c.expires_at.is_some() {
                    Step::PhoneCode
                } else {
                    Step::Phone
                };
                let mut phone = c.clone();
                if phone.unavailable {
                    phone.sender_name = Some(self.sender(state).await?.name);
                }
                return Ok(State {
                    phone: Some(phone),
                    ..only(step)
                });
            }
            SignerView::Held => return Ok(State::only(Step::Held, state.api.session_idle)),
            SignerView::Waiting => return Ok(only(Step::Waiting)),
            SignerView::AccessCode { locked_until: None } => return Ok(only(Step::AccessCode)),
            SignerView::AccessCode {
                locked_until: Some(until),
            } => {
                let lock_seconds = Some(signxline_api::entry::phone::seconds_left(
                    *until,
                    state.api.oauth.clock.now(),
                ));
                let until = until
                    .format(&Rfc3339)
                    .map_err(|e| ApiError::internal("signing", &e))?;
                return Ok(State {
                    locked_until: Some(until),
                    lock_seconds,
                    redirect: self.redirect(state, "access_code_failed").await?,
                    ..only(Step::Locked)
                });
            }
            SignerView::Host(people, at) => {
                let (step, event) = match at {
                    HostStep::Waiting => return Ok(only(Step::Waiting)),
                    HostStep::Present => (Step::HostPresence, None),
                    HostStep::Over(RecipientStatus::Completed) => {
                        (Step::Returned, Some("signing_complete"))
                    }
                    HostStep::Over(RecipientStatus::Declined) => (Step::Returned, Some("decline")),
                    HostStep::Over(_) => (Step::Returned, Some("exception")),
                };
                let redirect = match event {
                    Some(event) => self.redirect(state, event).await?,
                    None => None,
                };
                return Ok(State {
                    redirect,
                    sender: Some(self.sender(state).await?),
                    in_person: Some(people.clone().into()),
                    ..only(step)
                });
            }
            SignerView::Guest(people) => {
                return Ok(State {
                    sender: Some(self.sender(state).await?),
                    in_person: Some(people.clone().into()),
                    ..only(Step::GuestIdentity)
                });
            }
            SignerView::Envelope(fresh) => fresh,
        };
        let recipient = signer(&self.writer, fresh)?;
        let step = screen(fresh, recipient, self.disclosure.as_ref());
        let event = match step {
            Step::Done => Some("signing_complete"),
            Step::Declined if recipient.status == RecipientStatus::Declined => Some("decline"),
            // Someone else ended it.
            Step::Declined | Step::Voided => Some("exception"),
            _ => None,
        };
        let redirect = match event {
            Some(event) => self.redirect(state, event).await?,
            None => None,
        };
        let grant = self.writer.signer().ok_or(SigningError::SessionOver)?;
        let documents = crate::content::visible_content(fresh, grant)?.documents;
        let mut listed = Vec::new();
        for doc in documents {
            let mut item = Document {
                id: doc.document_id,
                name: doc.name.clone(),
                pages: None,
                without_text: None,
            };
            if step == Step::Overview {
                item.pages = match signxline_api::pages::page_list_of(
                    &state.api,
                    self.writer.account(),
                    grant,
                    doc.document_id,
                )
                .await
                {
                    Ok(p) => Some(p.len()),
                    Err(signxline_api::pages::Failed::SessionOver) => {
                        return Err(SigningError::SessionOver);
                    }
                    Err(_) => None,
                };
            }
            listed.push(item);
        }
        Ok(State {
            redirect,
            sender: Some(self.sender(state).await?),
            // The device goes back to the host.
            envelope: (event.is_none() || recipient.host.is_none()).then(|| Envelope {
                subject: own_or(&recipient.email_subject, &fresh.envelope.email_subject),
                message: own_or(&recipient.email_body, &fresh.envelope.email_blurb),
                documents: listed,
            }),
            in_person: InPerson::of(recipient).map(Into::into),
            ..only(step)
        })
    }

    pub(crate) fn only(&self, step: Step, state: &SigningState) -> State {
        let mut out = State::only(step, state.api.session_idle);
        out.abuse_url = state.api.abuse_url.as_ref().map(ToString::to_string);
        if let Some(b) = &self.brand {
            let links = !matches!(
                self.view,
                SignerView::Phone(_) | SignerView::AccessCode { .. } | SignerView::Waiting
            );
            out.brand = Some(crate::brand::page(b, &self.writer.account().name, links));
            if let SignerView::Envelope(f) = &self.view
                && !self.is_guest()
                && f.session.as_ref().is_some_and(|s| s.view.is_none())
            {
                out.timeout_page = b
                    .landing_pages
                    .get(&signxline_store::LandingPage::Timeout)
                    .cloned();
            }
        }
        out
    }

    pub(crate) async fn retry(
        self,
        state: &SigningState,
        headers: &HeaderMap,
    ) -> Result<Self, SigningError> {
        if !matches!(self.view, SignerView::Held) {
            return Ok(self);
        }
        let grant = self.writer.signer().ok_or(SigningError::SessionOver)?;
        let writer = entry::retry_hold(&state.api, grant).await?;
        Self::of(state, writer, headers).await
    }

    pub(crate) fn needs_phone(&self) -> bool {
        matches!(self.view, SignerView::Phone(_))
    }
    pub(crate) fn is_host(&self) -> bool {
        matches!(self.view, SignerView::Host(..))
    }

    /// The device can be handed over.
    pub(crate) fn is_host_present(&self) -> bool {
        matches!(self.view, SignerView::Host(_, HostStep::Present))
    }

    /// The guest still has to say who they are.
    pub(crate) fn is_unnamed_guest(&self) -> bool {
        matches!(self.view, SignerView::Guest(_))
    }

    /// The device is a guest's now.
    pub(crate) fn is_guest(&self) -> bool {
        match &self.view {
            SignerView::Guest(_) => true,
            SignerView::Envelope(fresh) => {
                signer(&self.writer, fresh).is_ok_and(|r| r.host.is_some())
            }
            _ => false,
        }
    }

    async fn sender(&self, state: &SigningState) -> Result<Sender, SigningError> {
        let mut tx = member_tx(state, &self.writer).await?;
        let user = tx
            .get_user(self.writer.viewer().owner)
            .await
            .map_err(fault)?;
        tx.rollback().await.map_err(fault)?;
        let user = user.ok_or_else(|| ApiError::internal("signing", &"no sender"))?;
        Ok(Sender {
            name: user.name,
            email: user.email,
            company: self.brand.as_ref().map_or_else(
                || self.writer.account().name.clone(),
                |b| crate::brand::company(b, &self.writer.account().name).to_owned(),
            ),
        })
    }

    /// A view takes the signer back to its caller. A mailed link can have a landing page.
    pub(crate) async fn redirect(
        &self,
        state: &SigningState,
        event: &str,
    ) -> Result<Option<String>, SigningError> {
        let Some(grant) = self.writer.signer() else {
            return Ok(None);
        };
        let (id, secret) = (grant.session, grant.secret_hash);
        let back = entry::way_back(&state.api, id, secret, Some(event)).await?;
        if back.is_some() || self.is_host() || self.is_guest() {
            return Ok(back);
        }
        let Some(brand) = &self.brand else {
            return Ok(None);
        };
        let read_only = match &self.view {
            SignerView::Phone(c) if c.locked_until.is_some() && event == "access_code_failed" => {
                false
            }
            SignerView::Envelope(f) => f.session.as_ref().is_some_and(|s| s.read_only),
            SignerView::AccessCode {
                locked_until: Some(_),
            } if event == "access_code_failed" => {
                // A guest can be challenged before their identity step.
                let mut tx = member_tx(state, &self.writer).await?;
                let rows = tx
                    .recipients(
                        grant.at.account,
                        &self.writer.viewer(),
                        grant.at.envelope,
                        signxline_store::EnvelopeKind::Envelope,
                    )
                    .await
                    .map_err(fault)?;
                tx.rollback().await.map_err(fault)?;
                if !rows
                    .iter()
                    .any(|r| r.recipient_id_guid == grant.at.guid && r.host.is_none())
                {
                    return Ok(None);
                }
                false
            }
            _ => return Ok(None),
        };
        Ok(crate::brand::landing(event, read_only)
            .and_then(|key| brand.landing_pages.get(&key).cloned()))
    }
}

fn signer<'a>(writer: &Writer, fresh: &'a Fresh) -> Result<&'a RecipientRow, ApiError> {
    let guid = writer.signer().map(|grant| grant.at.guid);
    fresh
        .recipients
        .iter()
        .find(|r| Some(r.recipient_id_guid) == guid)
        .ok_or_else(|| ApiError::internal("signing", &"a session without its recipient"))
}

pub(crate) fn fault(e: signxline_store::StoreError) -> SigningError {
    signxline_api::envelopes::store_error(e).into()
}

/// The signer of a request below `/signing/api/sessions/{id}`, for the steps
/// after the access code. Before it, this is `wrong_step`, and nothing of the
/// envelope reaches the handler.
pub struct Signer {
    pub(crate) brand: Option<Box<signxline_store::Brand>>,
    pub(crate) step: Step,
    pub(crate) disclosure: Option<disclosure::Shown>,
    pub session: SigningSessionRow,
    pub writer: Writer,
    pub fresh: Fresh,
    pub recipient: RecipientRow,
}

impl FromRequestParts<Arc<SigningState>> for Signer {
    type Rejection = SigningError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<SigningState>,
    ) -> Result<Signer, SigningError> {
        let visit = Visit::from_request_parts(parts, state).await?;
        let SignerView::Envelope(fresh) = visit.view else {
            return Err(SigningError::WrongStep);
        };
        let recipient = signer(&visit.writer, &fresh)?.clone();
        let session = fresh.session.clone().ok_or(SigningError::SessionOver)?;
        Ok(Signer {
            brand: visit.brand,
            step: screen(&fresh, &recipient, visit.disclosure.as_ref()),
            disclosure: visit.disclosure,
            session,
            writer: visit.writer,
            fresh: *fresh,
            recipient,
        })
    }
}

/// By name: the router around this one has a parameter of its own.
#[derive(Deserialize)]
pub(crate) struct At {
    pub(crate) id: Uuid,
}

/// Around every route of a session: an answer `session_over` gets the way back,
/// wherever the end was noticed. Whoever hasn't the session's secret gets none.
pub(crate) async fn with_way_back(
    Shared(state): Shared<Arc<SigningState>>,
    at: Result<Path<At>, PathRejection>,
    req: Request,
    next: Next,
) -> Response {
    let secret = secret_hash(&state.config, req.headers());
    let answer = next.run(req).await;
    let (Some(_), Ok(Path(At { id })), Some(secret)) =
        (answer.extensions().get::<Over>(), at, secret)
    else {
        return answer;
    };
    match entry::way_back(&state.api, id, secret, None).await {
        Ok(Some(to)) => over_with(to),
        Ok(None) => answer,
        Err(e) => SigningError::from(e).into_response(),
    }
}

impl FromRequestParts<Arc<SigningState>> for Visit {
    type Rejection = SigningError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<SigningState>,
    ) -> Result<Visit, SigningError> {
        // An ID that is none has no session.
        let Ok(Path(At { id })) = Path::<At>::from_request_parts(parts, state).await else {
            return Err(SigningError::SessionOver);
        };
        Visit::enter(state, &parts.headers, id).await
    }
}

pub(crate) async fn after_refusal(
    state: &SigningState,
    writer: Writer,
    headers: &HeaderMap,
) -> Result<Response, SigningError> {
    let current = Visit::of(state, writer, headers)
        .await?
        .state(state)
        .await?;
    if current.step == Step::Fields {
        return Err(SigningError::SessionOver);
    }
    Ok(axum::response::IntoResponse::into_response(axum::Json(
        current,
    )))
}

fn preferred_languages(headers: &HeaderMap) -> Vec<String> {
    let mut ranked = Vec::new();
    for entry in headers
        .get_all(header::ACCEPT_LANGUAGE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
    {
        let mut parts = entry.split(';');
        let Ok(lang) = disclosure::canonical_lang(parts.next().unwrap_or_default().trim()) else {
            continue;
        };
        let q = parts.next().map_or(1.0, |v| {
            v.trim()
                .strip_prefix("q=")
                .and_then(|q| q.parse::<f32>().ok())
                .unwrap_or(0.0)
        });
        if q > 0. && q <= 1.0 {
            ranked.push((q, lang));
        }
    }
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut langs = Vec::new();
    for (_, lang) in ranked.into_iter().take(32) {
        let base = lang.split_once('-').map(|(base, _)| base.to_owned());
        langs.push(lang);
        langs.extend(base);
    }
    langs
}

pub(crate) fn screen(
    fresh: &Fresh,
    recipient: &RecipientRow,
    disclosure: Option<&disclosure::Shown>,
) -> Step {
    let read_only = fresh.session.as_ref().is_some_and(|s| s.read_only);
    if read_only {
        Step::ReadOnly
    } else if fresh.envelope.status == EnvelopeStatus::Declined {
        Step::Declined
    } else if fresh.envelope.status == EnvelopeStatus::Voided {
        Step::Voided
    } else if recipient.status == RecipientStatus::Completed {
        Step::Done
    } else if disclosure.is_some_and(|d| d.required) {
        Step::Disclosure
    } else if recipient.status == RecipientStatus::Delivered {
        Step::Fields
    } else {
        Step::Overview
    }
}

pub(crate) async fn logo(
    Shared(state): Shared<Arc<SigningState>>,
    visit: Visit,
) -> Result<Response, SigningError> {
    brand_logo(
        &state,
        &visit.writer,
        visit.brand.as_ref().and_then(|b| b.logos[0].as_ref()),
    )
    .await
}

pub(crate) async fn brand_logo(
    state: &SigningState,
    writer: &Writer,
    image: Option<&signxline_store::Logo>,
) -> Result<Response, SigningError> {
    let Some(image) = image else {
        return Ok(axum::http::StatusCode::NOT_FOUND.into_response());
    };
    let account = writer.account();
    let mut tx = member_tx(state, writer).await?;
    let meta = tx
        .get_blob_meta(account.id, image.blob)
        .await
        .map_err(fault)?;
    tx.rollback().await.map_err(fault)?;
    let Some(meta) = meta else {
        return Ok(axum::http::StatusCode::NOT_FOUND.into_response());
    };
    let bytes = state
        .api
        .blobs
        .get(account, &meta)
        .await
        .map_err(|e| ApiError::internal("read logo", &e))?;
    Ok((
        [
            ("content-type", image.content_type.as_str()),
            ("x-content-type-options", "nosniff"),
        ],
        bytes,
    )
        .into_response())
}

// Extra reads after extraction (including branding before the code).
pub(crate) async fn member_tx<'a>(
    state: &'a SigningState,
    writer: &Writer,
) -> Result<Box<dyn signxline_store::Tx + 'a>, SigningError> {
    let mut tx = state.api.store.begin().await.map_err(fault)?;
    if let Some(g) = writer.signer()
        && g.member.is_some()
    {
        let now = state.api.oauth.clock.now();
        let idle = state.api.session_idle;
        if g.hold.is_some() {
            tx.granted_session(&g, idle, now)
                .await
                .map_err(fault)?
                .ok_or(SigningError::SessionOver)?;
        } else {
            tx.challenge_session(&g, idle, now)
                .await
                .map_err(fault)?
                .ok_or(SigningError::SessionOver)?;
        }
    }
    Ok(tx)
}
