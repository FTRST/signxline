use super::*;
use crate::{
    authorize::{Param, continue_request, param},
    login,
    session::{SESSION_LIFETIME, set_cookies_first},
};
use axum::extract::ConnectInfo;
use signxline_core::{AccountId, UserId};
use signxline_store::{AccountChange, Identity, LoginSession, User, UserStatus};
use tokio::time::{Instant, timeout_at};

pub(super) async fn callback(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Result<Response, PageError> {
    let (req, _) = req.into_parts();
    let deadline = Instant::now() + std::time::Duration::from_secs(20);
    // Each provider has a callback address of its own.
    let account = req
        .uri
        .path()
        .strip_prefix(PATHS[1])
        .and_then(|rest| rest.strip_prefix('/'));
    let b = Browser::read(&state, peer, &req, Kind::OidcCallback, account).await?;
    // The time limit ends with the provider's part. What follows changes the
    // database, and its outcome must reach the browser.
    let (claims, until) = match timeout_at(deadline, ask(&state, &b, deadline)).await {
        Ok(Ok(Answer::Claims(claims, until))) => (claims, until),
        Ok(Ok(Answer::Page(page))) => return Ok(page),
        Ok(Err(error)) => return Err(error),
        Err(_) => return provider(&state, &b, OidcError::Late).await,
    };
    if let Some(id) = crate::signup::signup_id(&b.pre) {
        return crate::signup::verified(
            &state,
            &b.pre,
            id,
            address(&claims),
            &b.client.config.issuer,
            &claims.subject,
        )
        .await;
    }
    let old = CookieKind::Session
        .read(&req.headers, state.dev_http)
        .map(|v| random::hash(v.expose()));
    let session_id = random::token();
    let set = CookieKind::Session
        .set(state.dev_http, &session_id)
        .map_err(|_| PageError::ServerError)?;
    finish(
        &state,
        &b,
        &claims,
        until,
        old,
        random::hash(session_id.expose()),
    )
    .await?;
    let next = continue_request(&state, b.id.expose(), &session_id).await;
    Ok(set_cookies_first(
        [set, CookieKind::PreLogin.delete(state.dev_http)],
        next,
    ))
}

enum Answer {
    /// Who signed in, and until when the pending request lives.
    Claims(Claims, OffsetDateTime),
    /// There is no sign-in to finish.
    Page(Response),
}

/// Checks the callback, uses its attempt up and asks the provider.
async fn ask(state: &OAuthState, b: &Browser, deadline: Instant) -> Result<Answer, PageError> {
    let Param::One(value) = param(&b.params, "state") else {
        return Err(PageError::Forbidden);
    };
    if value.len() != 43 || !matches!(B64.decode(value),Ok(bytes) if bytes.len()==32) {
        return Err(PageError::Forbidden);
    }
    let hash = random::hash(value);
    let mut tx = state.store.begin().await.map_err(db)?;
    let (until, force) = b.pending(&mut *tx, state.clock.now()).await?;
    if !tx
        .oidc_attempt_matches(hash, b.hash, b.binding, b.revision())
        .await
        .map_err(db)?
    {
        return Err(PageError::Forbidden);
    }
    tx.rollback().await.map_err(db)?;
    match param(&b.params, "iss") {
        Param::One(iss) if iss == b.client.config.issuer => {}
        Param::Absent if !b.params.iter().any(|(k, _)| k == "iss") => {
            let metadata = match b.client.metadata().await {
                Ok(m) => m,
                Err(error) => return Ok(Answer::Page(provider(state, b, error).await?)),
            };
            if metadata.iss_required {
                return Err(PageError::Forbidden);
            }
        }
        _ => return Err(PageError::Forbidden),
    }
    let mut tx = state.store.begin().await.map_err(db)?;
    if tx
        .take_oidc_attempt(hash, b.binding, state.clock.now())
        .await
        .map_err(db)?
        != Some(b.hash)
    {
        return Err(PageError::Forbidden);
    }
    b.pending(&mut *tx, state.clock.now()).await?;
    tx.commit().await.map_err(db)?;
    if b.params.iter().any(|(k, _)| k == "error") {
        let page = b.retry(state, "Sign-in did not finish. Try again.").await?;
        return Ok(Answer::Page(page));
    }
    let Param::One(code) = param(&b.params, "code") else {
        return Err(PageError::Forbidden);
    };
    let (nonce, verifier) = b.secrets(state, value);
    match b
        .client
        .redeem(
            deadline,
            code,
            &verifier,
            &Expect {
                nonce: &nonce,
                signed_in_after: force,
            },
        )
        .await
    {
        Ok(claims) => Ok(Answer::Claims(claims, until)),
        Err(error) => Ok(Answer::Page(provider(state, b, error).await?)),
    }
}

type Invitation = (AccountId, [u8; 32]);
enum Found {
    User(UserId, Option<OffsetDateTime>),
    Conflict,
    Denied(&'static str),
}
fn address(c: &Claims) -> Option<&str> {
    c.email.as_deref().filter(|s| {
        c.email_verified
            && s.chars().count() <= 320
            && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            && s.split_once('@')
                .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty() && !b.contains('@'))
    })
}

async fn finish(
    state: &OAuthState,
    b: &Browser,
    c: &Claims,
    until: OffsetDateTime,
    old: Option<[u8; 32]>,
    session_hash: [u8; 32],
) -> Result<(), PageError> {
    for attempt in 0..2 {
        let invite = if let Some(email) = address(c) {
            let mut tx = state.store.begin().await.map_err(db)?;
            let candidate = tx
                .invitation_for(email, state.clock.now())
                .await
                .map_err(db)?;
            tx.rollback().await.map_err(db)?;
            candidate
        } else {
            None
        };
        let mut tx = state.store.begin().await.map_err(db)?;
        let (user_id, expiry) = match find_user(&mut *tx, b, c, invite, &*state.clock)
            .await
            .map_err(db)?
        {
            Found::User(id, expiry) => (id, expiry),
            Found::Conflict if attempt == 0 => {
                tx.rollback().await.map_err(db)?;
                continue;
            }
            other => {
                let kind = if let Found::Denied(reason) = other {
                    reason
                } else {
                    "conflict"
                };
                tracing::info!(kind, "OIDC login refused");
                tx.rollback().await.map_err(db)?;
                return Err(if kind == "suspended" {
                    PageError::AccountUnavailable
                } else {
                    PageError::NoIdentity
                });
            }
        };
        let now = state.clock.now();
        let session = LoginSession {
            session_hash,
            user_id,
            created_at: now,
            expires_at: now
                .checked_add(SESSION_LIFETIME)
                .ok_or(PageError::ServerError)?,
            totp_passed: false,
            totp_failures: 0,
        };
        let started = login::begin_session(&mut *tx, state, &session, b.hash, b.binding, old)
            .await
            .map_err(db)?;
        let now = state.clock.now();
        if started.is_none() || until <= now || expiry.is_some_and(|t| t <= now) {
            tx.rollback().await.map_err(db)?;
            return Err(if until <= now || started.is_none() {
                PageError::Expired
            } else {
                PageError::NoIdentity
            });
        }
        return tx.commit().await.map_err(db);
    }
    unreachable!()
}

async fn find_user(
    tx: &mut dyn Tx,
    b: &Browser,
    c: &Claims,
    invite: Option<Invitation>,
    clock: &dyn crate::Clock,
) -> Result<Found, StoreError> {
    let issuer = b.client.config.issuer.as_str();
    // At READ COMMITTED the statement after the lock sees a winning unlink.
    if let Some(link) = tx.identity(issuer, &c.subject).await? {
        tx.lock_seed_user(link.user_id).await?;
        if tx.identity(issuer, &c.subject).await?.as_ref() != Some(&link) {
            return Ok(Found::Denied("unlinked"));
        }
        let user = tx.get_user(link.user_id).await?;
        let Some(user) = user.filter(|u| u.status == UserStatus::Active) else {
            return Ok(Found::Denied("inactive"));
        };
        if !account::vouches(tx, b.account.as_ref(), &user.email).await? {
            return Ok(Found::Denied("domain"));
        }
        return Ok(Found::User(user.id, None));
    }
    let Some(email) = address(c) else {
        return Ok(Found::Denied("address"));
    };
    let (id, expiry) = if let Some(before) = tx.find_user_by_email(email).await? {
        tx.lock_seed_user(before.id).await?;
        let Some(user) = tx
            .find_user_by_email(email)
            .await?
            .filter(|u| u.id == before.id)
        else {
            return Ok(Found::Conflict);
        };
        if user.status != UserStatus::Active {
            return Ok(Found::Denied("inactive"));
        }
        // The stored address counts: the database may compare others as equal.
        if !account::vouches(tx, b.account.as_ref(), &user.email).await? {
            return Ok(Found::Denied("domain"));
        }
        if let Some(link) = tx
            .identities_of(user.id)
            .await?
            .iter()
            .find(|i| i.issuer == issuer)
        {
            return Ok(if link.subject == c.subject {
                Found::Conflict
            } else {
                Found::Denied("linked")
            });
        }
        if !tx.take_identity_permit(user.id, clock.now()).await? {
            return Ok(Found::Denied("permit"));
        }
        (user.id, None)
    } else {
        let Some((account, hash)) = invite else {
            return Ok(Found::Denied("invitation"));
        };
        let lock = tx.change_rights(account).await?;
        if tx
            .suspension(account)
            .await?
            .is_some_and(|s| s.level == signxline_store::SuspensionLevel::All)
        {
            return Ok(Found::Denied("suspended"));
        }
        let Some(i) = tx.use_invitation(&lock, hash, clock.now()).await? else {
            return Ok(Found::Conflict);
        };
        if !account::vouches(tx, b.account.as_ref(), &i.email).await? {
            return Ok(Found::Denied("domain"));
        }
        let at = clock.now();
        if i.expires <= at || tx.invitation_for(email, at).await? != invite {
            return Ok(Found::Conflict);
        }
        let user = User {
            id: UserId::new(),
            name: i.name,
            email: i.email,
            password_hash: None,
            status: UserStatus::Active,
            created_at: at,
        };
        if !tx.insert_invited_user(&lock, &user).await? {
            return Ok(Found::Conflict);
        }
        tx.audit_directory(
            &lock,
            &[AccountChange {
                account_id: account,
                at,
                actor: Some((user.id, user.name)),
                client_ip: None,
                action: "user.identity_create".into(),
                details: serde_json::json!({"invitationId":i.id,"userId":user.id}),
            }],
        )
        .await?;
        (user.id, Some(i.expires))
    };
    let identity = Identity {
        issuer: issuer.into(),
        subject: c.subject.clone(),
        user_id: id,
        linked_at: clock.now(),
    };
    Ok(if tx.insert_identity(&identity).await? {
        Found::User(id, expiry)
    } else {
        Found::Conflict
    })
}
