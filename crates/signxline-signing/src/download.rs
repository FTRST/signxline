//! A fixed lifetime cookie, separate from the signing session.
use crate::{
    access::{self, Code},
    state::Document,
};
use crate::{error::SigningError as Error, routes::Peer, session::fault, state::SigningState};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use signxline_api::{
    entry::CodeEntry,
    write::{Target, Writer},
};
use signxline_core::{Secret, UserId, envelope::EnvelopeStatus};
use signxline_oauth::random;
use signxline_store::{
    DownloadKind, DownloadSession, DownloadTarget, RecipientAt, SessionGrant, Viewer,
};
use std::sync::Arc;
use time::Duration;
use uuid::Uuid;

fn name(s: &SigningState) -> &'static str {
    if s.config.plain_http() {
        "signxline_download"
    } else {
        "__Secure-signxline_download"
    }
}
pub(crate) fn cookie(s: &SigningState, secret: &Secret) -> String {
    format!(
        "{}={}; Path=/signing/api/download; HttpOnly; SameSite=Lax; Max-Age=1200{}",
        name(s),
        secret.expose(),
        if s.config.plain_http() {
            ""
        } else {
            "; Secure"
        }
    )
}
fn key(s: &SigningState, h: &HeaderMap) -> Result<[u8; 32], Error> {
    h.get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|v| v.trim().split_once('='))
        .find(|(k, _)| *k == name(s))
        .map(|(_, v)| random::hash(v))
        .ok_or(Error::NoCookie)
}

#[derive(Serialize)]
pub(crate) struct PhonePage {
    #[serde(flatten)]
    challenge: signxline_api::entry::phone::Challenge,
    #[serde(skip_serializing_if = "Option::is_none")]
    brand: Option<crate::state::PageBrand>,
}

#[derive(Serialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub(crate) enum Page {
    AccessCode,
    Phone(Box<PhonePage>),
    PhoneCode(Box<PhonePage>),
    #[serde(rename = "locked")]
    PhoneLock {
        #[serde(rename = "lockedUntil")]
        locked_until: String,
        #[serde(rename = "lockSeconds")]
        lock_seconds: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        redirect: Option<String>,
    },
    Locked {
        #[serde(rename = "lockSeconds")]
        lock_seconds: i64,
    },
    OwnCopy,
    Ready {
        #[serde(rename = "canCombine")]
        can_combine: bool,
        subject: String,
        documents: Vec<Document>,
    },
}

struct Visit {
    session: DownloadSession,
    writer: Writer,
    page: Page,
    logo: Option<signxline_store::Logo>,
}

async fn visit(s: &SigningState, hash: [u8; 32], link: Option<[u8; 32]>) -> Result<Visit, Error> {
    let now = s.api.oauth.clock.now();
    let mut tx = s.api.store.begin().await.map_err(fault)?;
    let mut session = if let Some(token) = link {
        let l = tx
            .download_link(&token)
            .await
            .map_err(fault)?
            .filter(|l| l.expires_at > now)
            .ok_or(Error::UnknownLink)?;
        DownloadSession {
            hash,
            envelope: l.envelope,
            target: l.target,
            kind: DownloadKind::Sealed,
            created_at: now,
            expires_at: now + Duration::minutes(20),
        }
    } else {
        tx.download_session(&hash)
            .await
            .map_err(fault)?
            .filter(|d| d.expires_at > now)
            .ok_or(Error::SessionOver)?
    };
    let id = session.envelope;
    let gone = if link.is_some() {
        Error::UnknownLink
    } else {
        Error::SessionOver
    };
    let a = tx
        .envelope_account(id)
        .await
        .map_err(fault)?
        .ok_or(gone.clone())?;
    if !matches!(session.target, DownloadTarget::Sender { .. })
        && tx
            .suspension(a)
            .await
            .map_err(fault)?
            .is_some_and(|s| s.level == signxline_store::SuspensionLevel::All)
    {
        return Err(Error::Unavailable);
    }
    let account = tx
        .get_account(a)
        .await
        .map_err(fault)?
        .ok_or(gone.clone())?;
    let held = if let DownloadTarget::Sender { user, .. } = &session.target {
        let lock = tx.share_rights(a).await.map_err(fault)?;
        Some(
            tx.rights_of(&lock, *user, *user)
                .await
                .map_err(fault)?
                .ok_or(gone.clone())?,
        )
    } else {
        None
    };
    let viewer = Viewer::new(UserId::new(), true);
    if !tx
        .lock_envelope(a, &viewer, id, signxline_store::EnvelopeKind::Envelope)
        .await
        .map_err(fault)?
    {
        return Err(gone);
    }
    match signxline_api::timers::expire_if_due(&mut *tx, &s.api, a, id).await? {
        signxline_api::timers::Gate::Live => {}
        signxline_api::timers::Gate::Blocked => return Err(gone),
        signxline_api::timers::Gate::Expired => {
            tx.commit().await.map_err(fault)?;
            return Err(gone);
        }
    }
    let now = s.api.oauth.clock.now();
    // A correction may have withdrawn the link or session while we waited.
    let withdrawn = match link {
        Some(token) => tx.download_link(&token).await.map_err(fault)?.is_none(),
        None => tx.download_session(&hash).await.map_err(fault)?.is_none(),
    };
    if withdrawn || session.expires_at <= now {
        return Err(gone);
    }
    let e = tx
        .get_envelope(a, id, &viewer, signxline_store::EnvelopeKind::Envelope)
        .await
        .map_err(fault)?
        .ok_or(gone.clone())?;
    let own = session.kind == DownloadKind::OwnCopy;
    if !(e.status == EnvelopeStatus::Completed
        || own && matches!(e.status, EnvelopeStatus::Sent | EnvelopeStatus::Delivered))
    {
        return Err(gone);
    }
    let mut challenge = None;
    let mut logo = None;
    let member = session.target.member();
    let writer = match &mut session.target {
        DownloadTarget::Sender { user, address } => {
            let u = tx
                .get_user(*user)
                .await
                .map_err(fault)?
                .filter(|u| *user == e.sender_user_id && u.email == *address && !own)
                .ok_or(gone.clone())?;
            Writer::by_link(account, *user, u.name)
        }
        DownloadTarget::Recipient { guid, version }
        | DownloadTarget::Member { guid, version, .. } => {
            let r = tx
                .recipients(a, &viewer, id, signxline_store::EnvelopeKind::Envelope)
                .await
                .map_err(fault)?
                .into_iter()
                .find(|r| r.recipient_id_guid == *guid && r.client_user_id.is_none())
                .ok_or(gone.clone())?;
            if !signxline_api::download::current_recipient(&mut *tx, &r, member)
                .await
                .map_err(fault)?
                || *version
                    != if link.is_some() {
                        r.link_version
                    } else {
                        r.auth_version
                    }
            {
                return Err(gone);
            }
            *version = r.auth_version;
            // The code ledger requires a grant. Its digest is disjoint from the
            // cookie digest and no signing secret is minted or returned.
            let session_id = Uuid::from_bytes(std::array::from_fn(|i| hash[i]));
            let grant = SessionGrant {
                member,
                hold: None,
                session: session_id,
                // A NUL cannot appear in an HTTP Cookie header.
                secret_hash: random::hash(&format!("download\0{session_id}")),
                at: RecipientAt {
                    account: a,
                    envelope: id,
                    recipient: r.recipient_id,
                    guid: *guid,
                    auth_version: *version,
                },
            };
            if !own && (r.access_code_hash.is_some() || r.check.is_some()) {
                if link.is_some() {
                    tx.download_challenge(&grant, now).await.map_err(fault)?;
                }
                let row = tx
                    .challenge_session(&grant, std::time::Duration::from_secs(1200), now)
                    .await
                    .map_err(fault)?
                    .ok_or(Error::SessionOver)?;
                if r.access_code_hash.is_some() && !row.access_ok {
                    challenge = Some(
                        if let Some(end) =
                            tx.code_locked_until(&grant.at, now).await.map_err(fault)?
                        {
                            Page::Locked {
                                lock_seconds: signxline_api::entry::phone::seconds_left(end, now),
                            }
                        } else {
                            Page::AccessCode
                        },
                    );
                }
            }
            if challenge.is_none()
                && let Some(check) = &r.check
                && !tx.download_proved(&hash).await.map_err(fault)?
            {
                if own {
                    return Err(gone);
                }
                let mut c =
                    signxline_api::entry::phone::challenge(&mut *tx, &s.api, &grant, check).await?;
                if c.unavailable {
                    c.sender_name = tx
                        .get_user(e.sender_user_id)
                        .await
                        .map_err(fault)?
                        .map(|u| u.name);
                }
                challenge = Some(if let Some(until) = &c.locked_until {
                    let redirect = if let Some(key) = e.brand {
                        tx.brand(a, key).await.map_err(fault)?.and_then(|b| {
                            b.landing_pages
                                .get(&signxline_store::LandingPage::AuthenticationFailure)
                                .cloned()
                        })
                    } else {
                        None
                    };
                    Page::PhoneLock {
                        locked_until: until.clone(),
                        lock_seconds: c.lock_seconds,
                        redirect,
                    }
                } else {
                    let brand = if let Some(key) = e.brand {
                        tx.brand(a, key).await.map_err(fault)?.map(|b| {
                            logo = b.logos[0].clone();
                            crate::brand::page(&b, &account.name, false)
                        })
                    } else {
                        None
                    };
                    let page = Box::new(PhonePage {
                        challenge: c,
                        brand,
                    });
                    if page.challenge.expires_at.is_some() {
                        Page::PhoneCode(page)
                    } else {
                        Page::Phone(page)
                    }
                });
            }
            let actor = match member {
                Some(id) => Some(tx.member(id).await.map_err(fault)?.ok_or(gone.clone())?),
                None => None,
            };
            Writer::recipient(
                account,
                e.sender_user_id,
                grant,
                actor.as_ref().map_or_else(|| r.person(), Into::into),
            )
        }
    };
    let page = if let Some(c) = challenge {
        c
    } else {
        let t = Target::new(&s.api, &writer, id, None);
        let (rights, mut docs) =
            signxline_api::download::download_listing(&mut *tx, &t, &session).await?;
        if own {
            if !rights.own_copy {
                return Err(gone);
            }
            Page::OwnCopy
        } else {
            docs.sort_by_key(|d| (d.order, d.document_id));
            let docs = docs
                .into_iter()
                .map(|d| Document {
                    id: d.document_id,
                    name: d.name,
                    pages: None,
                    without_text: None,
                })
                .collect();
            Page::Ready {
                can_combine: rights.combined,
                subject: e.email_subject,
                documents: docs,
            }
        }
    };
    if let Some(token) = link {
        tx.insert_download_session(&session).await.map_err(fault)?;
        tx.copy_download_origin(&hash, &token)
            .await
            .map_err(fault)?;
    }
    match held {
        Some(h) => tx.commit_for(h).await,
        None => tx.commit().await,
    }
    .map_err(fault)?;
    Ok(Visit {
        session,
        writer,
        page,
        logo,
    })
}

#[derive(Deserialize)]
pub(crate) struct Open {
    token: Secret,
}
pub(crate) async fn open(
    State(s): State<Arc<SigningState>>,
    Json(body): Json<Open>,
) -> Result<Response, Error> {
    let secret = random::token();
    let v = visit(
        &s,
        random::hash(secret.expose()),
        Some(random::hash(body.token.expose())),
    )
    .await?;
    Ok((
        [
            (header::SET_COOKIE, cookie(&s, &secret)),
            (
                header::HeaderName::from_static("x-download-session"),
                marker(&v.session.hash),
            ),
        ],
        Json(v.page),
    )
        .into_response())
}

// A reload can tell if another link has replaced the cookie.
fn marker(hash: &[u8; 32]) -> String {
    let digest = random::hash(&format!("download page {hash:?}"));
    Uuid::from_bytes(std::array::from_fn(|i| digest[i])).to_string()
}

pub(crate) async fn logo(
    State(s): State<Arc<SigningState>>,
    h: HeaderMap,
) -> Result<Response, Error> {
    let v = visit(&s, key(&s, &h)?, None).await?;
    crate::session::brand_logo(&s, &v.writer, v.logo.as_ref()).await
}
pub(crate) async fn look(
    State(s): State<Arc<SigningState>>,
    h: HeaderMap,
) -> Result<Json<Page>, Error> {
    let hash = key(&s, &h)?;
    if let Some(id) = h.get("x-download-session")
        && id != marker(&hash).as_str()
    {
        return Err(Error::SessionOver);
    }
    Ok(Json(visit(&s, hash, None).await?.page))
}
pub(crate) async fn code(
    State(s): State<Arc<SigningState>>,
    Peer(peer): Peer,
    h: HeaderMap,
    Json(body): Json<Code>,
) -> Result<Json<Page>, Error> {
    let hash = key(&s, &h)?;
    let v = visit(&s, hash, None).await?;
    if matches!(
        v.page,
        Page::Phone(_) | Page::PhoneCode(_) | Page::PhoneLock { .. }
    ) {
        return Err(Error::WrongStep);
    }
    if !matches!(v.page, Page::AccessCode) {
        return Ok(Json(v.page));
    }
    let result = access::check(&s, peer, v.writer, body).await?;
    let page = visit(&s, hash, None).await?.page;
    if result == CodeEntry::Wrong && matches!(page, Page::AccessCode) {
        return Err(Error::WrongCode);
    }
    Ok(Json(page))
}
#[derive(Deserialize)]
pub(crate) struct FilePath {
    file: String,
}
pub(crate) async fn file(
    State(s): State<Arc<SigningState>>,
    Peer(peer): Peer,
    h: HeaderMap,
    Path(FilePath { file }): Path<FilePath>,
) -> Result<Response, Error> {
    let v = visit(&s, key(&s, &h)?, None).await?;
    let own = v.session.kind == DownloadKind::OwnCopy;
    if matches!(
        v.page,
        Page::Ready {
            can_combine: false,
            ..
        }
    ) && file == "own-copy"
    {
        return Err(signxline_api::ApiError::ResourceNotFound.into());
    }
    if !matches!(v.page, Page::Ready { .. } | Page::OwnCopy) || own != (file == "own-copy") {
        return Err(Error::WrongStep);
    }
    let target = Target::new(
        &s.api,
        &v.writer,
        v.session.envelope,
        peer.map(|p| p.ip().to_string()),
    );
    Ok(signxline_api::download::session_file(target, &v.session, &file).await?)
}

use signxline_api::entry::phone::{self, Choice, Request};
pub(crate) async fn phone(
    State(s): State<Arc<SigningState>>,
    Peer(peer): Peer,
    h: HeaderMap,
    body: Result<Json<Choice>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Page>, Error> {
    let Ok(Json(body)) = body else {
        return Err(Error::InvalidValue);
    };
    challenge(&s, h, peer.map(|p| p.ip().to_string()), Request::Send(body)).await
}
pub(crate) async fn phone_code(
    State(s): State<Arc<SigningState>>,
    Peer(peer): Peer,
    h: HeaderMap,
    body: Result<Json<Code>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<Page>, Error> {
    let Ok(Json(body)) = body else {
        return Err(Error::InvalidValue);
    };
    challenge(
        &s,
        h,
        peer.map(|p| p.ip().to_string()),
        Request::Check(body.code),
    )
    .await
}
async fn challenge(
    s: &SigningState,
    h: HeaderMap,
    ip: Option<String>,
    request: Request,
) -> Result<Json<Page>, Error> {
    let hash = key(s, &h)?;
    let v = visit(s, hash, None).await?;
    if !matches!(
        v.page,
        Page::Phone(_) | Page::PhoneCode(_) | Page::PhoneLock { .. }
    ) {
        return Err(Error::WrongStep);
    }
    let result = phone::enter(&s.api, &v.writer, Some(hash), request, ip).await?;
    let page = visit(s, hash, None).await?.page;
    if result == CodeEntry::Wrong && matches!(page, Page::PhoneCode(_)) {
        return Err(Error::WrongCode);
    }
    Ok(Json(page))
}
