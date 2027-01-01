//! Issuing an authorization code (spec §7.3; RFC 6749 §4.1.2): the last
//! step of the flow, once the session has passed every check and the
//! user's consent covers the request.
//!
//! This module enforces the flow's invariant itself, whatever its caller
//! checked before: no code without a live login session, an active user
//! and, for a user with TOTP, a session that has passed it. In the
//! transaction that stores the code it reads the session and the user
//! again before anything else. Then the pending request is taken (deleted
//! and returned in one statement), so a form posted twice issues one code
//! at most, and the key and the redirect URI are checked again against the
//! taken request. The code is stored only as its SHA-256, with a new
//! refresh-token family, for 2 minutes.
//!
//! No log line holds the code, a cookie, a request ID or the `state`.

use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use signxline_core::oauth::redirect_uri_registered;
use signxline_core::{Secret, UserId};
use signxline_store::{AuthCode, AuthRequest, Store, StoreError, UserStatus};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

use crate::authorize::{redirect_location, refused};
use crate::pages::{PageError, server_error};
use crate::random;
use crate::state::OAuthState;

/// How long an authorization code lasts (spec §7.3).
pub const CODE_LIFETIME: Duration = Duration::minutes(2);

/// Issues a code for `user` from the pending request `request_hash` bound
/// to the session `session_hash`, and answers `303` to the request's
/// redirect URI with `code` and, if the request had one, `state`.
///
/// A session that is not live, belongs to another user than `user`, whose
/// user is missing or not active, or whose user has TOTP and that has not
/// passed it gets `Expired`, as does a request that is gone (taken
/// already, expired, bound to another session); a key that is gone or no
/// longer holds the redirect URI gets an error page. None of these
/// redirects or stores a code.
pub(crate) async fn issue(
    state: &OAuthState,
    user: UserId,
    request_hash: [u8; 32],
    session_hash: [u8; 32],
    now: OffsetDateTime,
) -> Response {
    let Some(expires_at) = now.checked_add(CODE_LIFETIME) else {
        return PageError::ServerError.into_response();
    };
    let code = random::token();
    let new = NewCode {
        code: &code,
        user,
        request_hash,
        session_hash,
        expires_at,
    };
    match store_code(&*state.store, &new, now).await {
        Err(e) => server_error("store", &e).into_response(),
        Ok(Issue::Refused) => refused(PageError::Expired, "session not ready").into_response(),
        Ok(Issue::Gone) => refused(PageError::Expired, "no pending request").into_response(),
        Ok(Issue::BadKey) => refused(PageError::BadRequest, "integration key").into_response(),
        Ok(Issue::Issued {
            redirect_uri,
            client_state,
        }) => {
            let mut params = vec![("code", code.expose())];
            if let Some(client_state) = client_state.as_deref() {
                params.push(("state", client_state));
            }
            see_other(&redirect_uri, &params)
        }
    }
}

/// `303 See Other` to `redirect_uri` with `params` added to its query, as
/// [`redirect_location`] builds it. The `Location` is marked sensitive (it
/// can hold a code), so that HTTP/2 never indexes it.
pub(crate) fn see_other(redirect_uri: &str, params: &[(&str, &str)]) -> Response {
    let location = redirect_location(redirect_uri, params);
    match HeaderValue::from_str(&location) {
        Ok(mut value) => {
            value.set_sensitive(true);
            (StatusCode::SEE_OTHER, [(header::LOCATION, value)]).into_response()
        }
        Err(e) => server_error("redirect URI", &e).into_response(),
    }
}

/// The parts of a code to store. Holds the code, so it has no `Debug`.
struct NewCode<'a> {
    code: &'a Secret,
    user: UserId,
    request_hash: [u8; 32],
    session_hash: [u8; 32],
    expires_at: OffsetDateTime,
}

/// What storing a code found.
enum Issue {
    /// The code is stored; where the request it was issued from redirects,
    /// and the client's `state`, if it sent one.
    Issued {
        redirect_uri: String,
        client_state: Option<String>,
    },
    /// The session is not live, belongs to another user, its user is
    /// missing or not active, or it has not passed the user's TOTP: the
    /// transaction is rolled back, nothing is stored.
    Refused,
    /// The request was not there to take: nothing is stored.
    Gone,
    /// The taken request's key is gone or no longer holds its redirect URI:
    /// the transaction is rolled back, nothing is stored.
    BadKey,
}

/// In one transaction: reads the session and its user again (live, the
/// same user, active, TOTP passed if the user has TOTP), takes the pending
/// request, checks its key and redirect URI again, and stores the code
/// with a new refresh-token family. Rolled back unless the code is stored.
async fn store_code(
    store: &dyn Store,
    new: &NewCode<'_>,
    now: OffsetDateTime,
) -> Result<Issue, StoreError> {
    let mut tx = store.begin().await?;
    let session = tx.get_login_session(new.session_hash, now).await?;
    let Some(session) = session.filter(|s| s.user_id == new.user) else {
        tx.rollback().await?;
        return Ok(Issue::Refused);
    };
    let user = session.user_id;
    let active = tx
        .get_user(user)
        .await?
        .is_some_and(|u| u.status == UserStatus::Active);
    let totp_ok = session.totp_passed || tx.get_totp(user).await?.is_none();
    if !active || !totp_ok {
        tx.rollback().await?;
        return Ok(Issue::Refused);
    }
    let Some(request) = tx
        .take_auth_request(new.request_hash, new.session_hash, now)
        .await?
    else {
        tx.rollback().await?;
        return Ok(Issue::Gone);
    };
    let key = tx
        .get_integration_key(request.integration_key_id)
        .await?
        .filter(|key| {
            !key.disabled && redirect_uri_registered(&key.redirect_uris, &request.redirect_uri)
        });
    let fits = match &key {
        Some(key) => crate::reach::admits(&mut *tx, key, user).await?,
        None => false,
    };
    if !fits {
        tx.rollback().await?;
        return Ok(Issue::BadKey);
    }
    let AuthRequest {
        integration_key_id,
        redirect_uri,
        scopes,
        state,
        code_challenge,
        ..
    } = request;
    tx.insert_auth_code(&AuthCode {
        code_hash: random::hash(new.code.expose()),
        integration_key_id,
        user_id: user,
        redirect_uri: redirect_uri.clone(),
        scopes,
        code_challenge,
        refresh_family_id: Uuid::new_v4(),
        expires_at: new.expires_at,
    })
    .await?;
    tx.commit().await?;
    Ok(Issue::Issued {
        redirect_uri,
        client_state: state,
    })
}

#[cfg(test)]
mod tests {
    //! `store_code` refuses on its own, whatever its caller checked: these
    //! cases cannot be reached through the routes without a race, so they
    //! call it directly on a throwaway SQLite store.

    use std::collections::BTreeSet;

    use serde_json::json;
    use signxline_core::{
        AccountId, IntegrationKeyId, KeyRing, MasterKey, Secret, SecretPurpose, UserId,
    };
    use signxline_store::sqlite::SqliteStore;
    use signxline_store::{
        Account, AuthRequest, CodeUse, IntegrationKey, LoginSession, Store, User, UserStatus,
    };
    use time::{Duration, OffsetDateTime};

    use super::{Issue, NewCode, store_code};
    use crate::random;

    const REDIRECT: &str = "https://app.example.test/cb";
    /// A throwaway code, made up for these tests.
    const CODE: &str = "throwaway-code";

    fn t0() -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
    }

    /// A migrated store with one account, one integration key, one active
    /// user (with a throwaway TOTP secret when `totp`), a live session of
    /// that user and a pending request bound to the session.
    struct Fixture {
        _dir: tempfile::TempDir,
        store: SqliteStore,
        user: User,
        session: [u8; 32],
        request: [u8; 32],
    }

    async fn fixture(totp: bool, totp_passed: bool) -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("db.sqlite");
        let url = format!("sqlite://{}?mode=rwc", path.display());
        let store = SqliteStore::open(&url).await.unwrap();
        store.migrate().await.unwrap();
        let ring = KeyRing::new(MasterKey::generate());
        let account = AccountId::new();
        let key = IntegrationKeyId::new();
        let user = User {
            id: UserId::new(),
            email: "ada@example.test".to_owned(),
            name: "Ada Lovelace".to_owned(),
            password_hash: None,
            status: UserStatus::Active,
            created_at: t0(),
        };
        let session = random::hash(random::token().expose());
        let request = random::hash(random::token().expose());

        let mut tx = store.begin().await.unwrap();
        tx.upsert_account(&Account {
            id: account,
            name: "Primary".to_owned(),
            wrapped_key: ring.new_account_key().1,
            settings: json!({}),
            created_at: t0(),
        })
        .await
        .unwrap();
        tx.insert_integration_key(&IntegrationKey {
            id: key,
            account_id: account,
            name: "Test app".to_owned(),
            redirect_uris: vec![REDIRECT.to_owned()],
            allowed_scopes: vec!["signature".to_owned()],
            created_at: t0(),
            disabled: false,
            members_only: false,
        })
        .await
        .unwrap();
        tx.upsert_user(&user).await.unwrap();
        if totp {
            let secret: [u8; 20] = random::bytes();
            let owner = user.id.to_string();
            let sealed = ring.seal_secret(SecretPurpose::Totp, &owner, &secret);
            assert!(tx.set_totp_secret(user.id, Some(&sealed)).await.unwrap());
        }
        tx.insert_login_session(&LoginSession {
            session_hash: session,
            user_id: user.id,
            created_at: t0(),
            expires_at: t0() + Duration::hours(8),
            totp_passed,
            totp_failures: 0,
        })
        .await
        .unwrap();
        tx.insert_auth_request(&AuthRequest {
            force_login_at: None,
            id_hash: request,
            session_hash: session,
            integration_key_id: key,
            redirect_uri: REDIRECT.to_owned(),
            scopes: BTreeSet::from(["signature".to_owned()]),
            state: Some("st-1".to_owned()),
            code_challenge: None,
            expires_at: t0() + Duration::minutes(10),
        })
        .await
        .unwrap();
        tx.commit().await.unwrap();
        Fixture {
            _dir: dir,
            store,
            user,
            session,
            request,
        }
    }

    /// `store_code` for the fixture's request and session, for `user`, at
    /// `now`.
    async fn try_issue(f: &Fixture, user: UserId, now: OffsetDateTime) -> Issue {
        let code = Secret(CODE.to_owned());
        let new = NewCode {
            code: &code,
            user,
            request_hash: f.request,
            session_hash: f.session,
            expires_at: now + Duration::minutes(2),
        };
        store_code(&f.store, &new, now).await.unwrap()
    }

    /// Whether the fixture's request is still pending and no code is
    /// stored.
    async fn untouched(f: &Fixture) -> bool {
        let mut tx = f.store.begin().await.unwrap();
        let pending = tx
            .get_auth_request(f.request, f.session, t0())
            .await
            .unwrap();
        let code = tx.use_auth_code(random::hash(CODE), t0()).await.unwrap();
        tx.rollback().await.unwrap();
        pending.is_some() && code == CodeUse::Unknown
    }

    #[tokio::test]
    async fn store_code_rechecks_session_and_user() {
        // TOTP on and not passed: refused, nothing stored.
        let f = fixture(true, false).await;
        assert!(matches!(
            try_issue(&f, f.user.id, t0()).await,
            Issue::Refused
        ));
        assert!(untouched(&f).await);

        // Another user than the session's: refused.
        let f = fixture(false, false).await;
        let other = UserId::new();
        assert!(matches!(try_issue(&f, other, t0()).await, Issue::Refused));
        assert!(untouched(&f).await);

        // The session expired: refused.
        let end = t0() + Duration::hours(8);
        assert!(matches!(
            try_issue(&f, f.user.id, end).await,
            Issue::Refused
        ));
        assert!(untouched(&f).await);

        // The session deleted: refused.
        let mut tx = f.store.begin().await.unwrap();
        assert!(tx.delete_login_session(f.session).await.unwrap());
        tx.commit().await.unwrap();
        assert!(matches!(
            try_issue(&f, f.user.id, t0()).await,
            Issue::Refused
        ));
        assert!(untouched(&f).await);

        // The user disabled: refused.
        let f = fixture(false, false).await;
        let disabled = User {
            status: UserStatus::Disabled,
            ..f.user.clone()
        };
        let mut tx = f.store.begin().await.unwrap();
        tx.upsert_user(&disabled).await.unwrap();
        tx.commit().await.unwrap();
        assert!(matches!(
            try_issue(&f, f.user.id, t0()).await,
            Issue::Refused
        ));
        assert!(untouched(&f).await);
    }

    #[tokio::test]
    async fn store_code_issues_for_a_ready_session() {
        // TOTP on and passed, and TOTP off: a code for the session's user.
        for (totp, totp_passed) in [(true, true), (false, false)] {
            let f = fixture(totp, totp_passed).await;
            let issued = try_issue(&f, f.user.id, t0()).await;
            assert!(matches!(issued, Issue::Issued { .. }), "{totp}");
            assert!(!untouched(&f).await, "{totp}");
            let mut tx = f.store.begin().await.unwrap();
            let used = tx.use_auth_code(random::hash(CODE), t0()).await.unwrap();
            tx.rollback().await.unwrap();
            let code = match used {
                CodeUse::Issued(code) => code,
                other => panic!("no code stored: {other:?}"),
            };
            assert_eq!(code.user_id, f.user.id);
            assert_eq!(code.expires_at, t0() + Duration::minutes(2));
            // A second take gets nothing.
            assert!(matches!(try_issue(&f, f.user.id, t0()).await, Issue::Gone));
        }
    }
}
