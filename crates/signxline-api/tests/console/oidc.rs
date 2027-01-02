use super::*;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::Env;
use signxline_oauth::oidc::{
    OidcConfig,
    testing::{ID, ISSUER, Provider},
};
use signxline_store::{DirectoryQuery, DirectoryUser, Identity, InvitationMail};
use std::sync::Arc;
use tokio::sync::Notify;

on_both_databases! {
 first_logins,
 lost_first_login,
 late_commit,
 attempt_once,
 expiry_during_exchange,
 expiry_at_rebind,
 unlink_wins,
 acceptance_wins,
 provider_invite,
 linked_invite,
 own_provider_invite,
 provider_wins,
}

/// Ending a user's sessions and holding one of them lock in the same order.
#[tokio::test]
async fn postgres_unlink_beside_held_login() {
    common::on_postgres(async {
        let e = env().await;
        let session = login_cookie(&e, Duration::hours(1)).await;
        let hash = random::hash(session.split_once('=').unwrap().1);
        let pool = sqlx::PgPool::connect(&common::POSTGRES.with(Clone::clone))
            .await
            .unwrap();
        let mut unlink = pool.begin().await.unwrap();
        let pid: i32 =
            sqlx::query_scalar("SELECT pg_backend_pid() FROM app_user WHERE id=$1 FOR UPDATE")
                .bind(e.sender_a.id.to_string())
                .fetch_one(&mut *unlink)
                .await
                .unwrap();
        let mut hold = std::pin::pin!(async {
            let mut tx = e.store.begin().await.unwrap();
            tx.hold_console_login(hash, e.clock.now()).await.unwrap()
        });
        blocked(&pool, pid, hold.as_mut()).await;
        let (held, ()) = tokio::join!(hold, async {
            let ended = sqlx::query("DELETE FROM login_session WHERE user_id=$1")
                .bind(e.sender_a.id.to_string())
                .execute(&mut *unlink)
                .await
                .unwrap();
            assert_eq!(ended.rows_affected(), 1);
            unlink.commit().await.unwrap();
        });
        assert!(held.is_none());
    })
    .await;
}

const EMAIL: &str = "invited@example.org";
struct Flow {
    app: Router,
    /// Another process of the server, which takes the callback.
    other: Router,
    challenge: String,
    p: Provider,
    pre: String,
    path: String,
}
impl Flow {
    async fn new(e: &Env, email: &str) -> Self {
        Self::configured(e, email, true).await
    }
    async fn configured(e: &Env, email: &str, password_login: bool) -> Self {
        let p = Provider::default();
        let process = || {
            let mut state =
                common::oauth_state(e.api.store.clone(), e.ring.clone(), e.clock.clone());
            Arc::get_mut(&mut state).unwrap().oidc = Some(Arc::new(
                OidcConfig {
                    name: "Test & Co".into(),
                    password_login,
                    issuer: ISSUER.into(),
                    client_id: ID.into(),
                    client_secret: Some(Secret("secret".into())),
                    ..Default::default()
                }
                .check(false, Some(&"https://auth.example".parse().unwrap()))
                .unwrap(),
            ));
            signxline_oauth::router(state.clone())
                .merge(signxline_oauth::console::login_router(state))
                .layer(axum::Extension(p.clone()))
        };
        let (app, other) = (process(), process());
        // The other one asks for the metadata now, not behind a closed gate.
        let mut begun = None;
        for app in [&other, &app] {
            let page = send(app, "/console/login", "", None, None).await;
            let policy = page.headers()["content-security-policy"].to_str().unwrap();
            assert!(policy.contains("form-action 'self';") && !policy.contains(ISSUER));
            let pre = cookie(&page, "signxline_pre=")
                .split(';')
                .next()
                .unwrap()
                .to_owned();
            let html =
                String::from_utf8(to_bytes(page.into_body(), 1 << 20).await.unwrap().to_vec())
                    .unwrap();
            assert!(html.contains("Continue with Test &amp; Co"));
            assert_eq!(html.contains("name=\"password\""), password_login);
            let url = html
                .split("href=\"")
                .find(|s| s.starts_with("/oauth/oidc/start?request_id="))
                .unwrap()
                .split('"')
                .next()
                .unwrap();
            begun = Some((send(app, url, &pre, None, None).await, pre));
        }
        let (r, pre) = begun.unwrap();
        let params = url::Url::parse(r.headers()["location"].to_str().unwrap())
            .unwrap()
            .query_pairs()
            .into_owned()
            .collect::<std::collections::HashMap<_, _>>();
        let now = e.clock.now().unix_timestamp();
        p.edit(|s| {
            s.claims["nonce"] = json!(params["nonce"]);
            s.claims["email"] = json!(email);
            s.claims["iat"] = json!(now);
            s.claims["exp"] = json!(now + 3600);
        });
        let path = format!("/oauth/oidc/callback?state={}&code=secret", params["state"]);
        Self {
            app,
            other,
            challenge: params["code_challenge"].clone(),
            p,
            pre,
            path,
        }
    }
    async fn run(&self) -> Response {
        let r = send(&self.other, &self.path, &self.pre, None, None).await;
        self.p.edit(|s| {
            for r in s.requests.iter().filter(|r| r.url().path() == "/token") {
                let form = url::form_urlencoded::parse(r.body().unwrap().as_bytes().unwrap())
                    .collect::<std::collections::HashMap<_, _>>();
                let hash = URL_SAFE_NO_PAD.encode(random::hash(&form["code_verifier"]));
                assert_eq!(hash, self.challenge);
            }
        });
        r
    }
    async fn during(&self, job: impl Future<Output = ()>) -> Response {
        let start = Arc::new(Notify::new());
        let gate = Arc::new(Notify::new());
        self.p.edit(|s| {
            s.token_started = Some(start.clone());
            s.gate = Some(gate.clone())
        });
        let (r, ()) = tokio::join!(self.run(), async {
            start.notified().await;
            job.await;
            self.p.edit(|s| s.gate = None);
            gate.notify_one();
        });
        r
    }
}
async fn invite(e: &Env) {
    invite_with_access(e, None).await;
}
async fn invite_with_access(e: &Env, access: Option<Secret>) {
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    let profile = tx
        .directory_profiles(
            e.a.id,
            &DirectoryQuery {
                sender: true,
                ..Default::default()
            },
        )
        .await
        .unwrap()[0]
        .id;
    let user = DirectoryUser {
        expires: None,
        id: uuid::Uuid::new_v4().to_string(),
        name: "New".into(),
        email: EMAIL.into(),
        status: "ActivationSent".into(),
        profile,
        added: None,
        invited: true,
        elsewhere: false,
        groups: Default::default(),
    };
    tx.insert_invitation(
        &lock,
        &[InvitationMail {
            user,
            nonce: "test".into(),
            hash: random::hash("join"),
            access,
        }],
        e.clock.now(),
        true,
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}
async fn permitted(e: &Env) -> Flow {
    let mut tx = e.store.begin().await.unwrap();
    tx.permit_identity(e.sender_a.id, e.clock.now() + Duration::days(1))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    Flow::new(e, &e.sender_a.email).await
}
async fn first_logins() {
    let e = env().await;
    invite(&e).await;
    let a = Flow::new(&e, EMAIL).await;
    let b = Flow::new(&e, EMAIL).await;
    let barrier = tokio::sync::Barrier::new(2);
    let (x, y) = tokio::join!(
        a.during(async {
            barrier.wait().await;
        }),
        b.during(async {
            barrier.wait().await;
        })
    );
    for r in [x, y] {
        assert_eq!(r.status(), 303);
        assert_eq!(r.headers()["location"], "/console/");
        cookie(&r, "signxline_session=");
    }
    let mut tx = e.store.begin().await.unwrap();
    let user = tx.find_user_by_email(EMAIL).await.unwrap().unwrap();
    let changes = tx.account_changes(e.a.id).await.unwrap();
    assert_eq!(
        changes
            .iter()
            .filter(|(_, c)| c.action == "user.identity_create"
                && c.details["userId"] == json!(user.id))
            .count(),
        1
    );
    assert_eq!(user.name, "New");
    assert!(user.password_hash.is_none());
    assert!(tx.memberships_for_user(user.id).await.unwrap().is_empty());
    assert_eq!(
        tx.identity(ISSUER, "user").await.unwrap().unwrap().user_id,
        user.id
    );
    assert!(tx.invitation(random::hash("join")).await.unwrap().is_some());
}
/// The other sign-in makes the user after this one has found none.
async fn lost_first_login() {
    if common::POSTGRES.try_with(|_| ()).is_err() {
        // SQLite's transactions run one after the other.
        return;
    }
    let e = env().await;
    invite(&e).await;
    let a = Flow::new(&e, EMAIL).await;
    let b = Flow::new(&e, EMAIL).await;
    *e.faults.pause_at.lock().unwrap() = vec!["change_rights"];
    e.faults.order.lock().unwrap().clear();
    let (r, ()) = tokio::join!(a.run(), async {
        e.faults.reached.notified().await;
        assert_eq!(b.run().await.status(), 303);
        e.faults.release.notify_one();
    });
    assert_eq!(r.status(), 303);
    cookie(&r, "signxline_session=");
}
/// The time limit is the provider's. A sign-in that is written is answered.
async fn late_commit() {
    let e = env().await;
    let a = permitted(&e).await;
    *e.faults.pause_at.lock().unwrap() = vec!["rebind_console_pending"];
    let (r, ()) = tokio::join!(a.run(), async {
        e.faults.reached.notified().await;
        tokio::time::pause();
        tokio::time::advance(std::time::Duration::from_secs(25)).await;
        tokio::time::resume();
        e.faults.release.notify_one();
    });
    assert_eq!(r.status(), 303);
    cookie(&r, "signxline_session=");
}
async fn attempt_once() {
    let e = env().await;
    let a = permitted(&e).await;
    let first = a
        .during(async {
            assert_eq!(a.run().await.status(), 403);
        })
        .await;
    assert_eq!(first.status(), 303);
    assert_eq!(a.p.counts()[1], 1);
}
async fn no_link(e: &Env, r: Response) {
    assert!(r.status().is_client_error());
    assert!(!r.headers().contains_key("set-cookie"));
    let mut tx = e.store.begin().await.unwrap();
    assert!(tx.identity(ISSUER, "user").await.unwrap().is_none());
    assert!(
        tx.take_identity_permit(e.sender_a.id, e.clock.now())
            .await
            .unwrap()
    );
    assert_eq!(tx.delete_user_sessions(e.sender_a.id).await.unwrap(), 0);
}
async fn expiry_during_exchange() {
    let e = env().await;
    let a = permitted(&e).await;
    let r = a
        .during(async {
            e.clock.advance(Duration::minutes(11));
        })
        .await;
    no_link(&e, r).await
}
async fn expiry_at_rebind() {
    let e = env().await;
    let a = permitted(&e).await;
    *e.faults.pause_at.lock().unwrap() = vec!["rebind_console_pending"];
    let (r, ()) = tokio::join!(a.run(), async {
        e.faults.reached.notified().await;
        e.clock.advance(Duration::minutes(11));
        e.faults.release.notify_one();
    });
    no_link(&e, r).await
}
async fn unlink_wins() {
    let e = env().await;
    let mut tx = e.store.begin().await.unwrap();
    tx.insert_identity(&Identity {
        issuer: ISSUER.into(),
        subject: "user".into(),
        user_id: e.sender_a.id,
        linked_at: e.clock.now(),
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let a = Flow::new(&e, &e.sender_a.email).await;
    let unlink = async {
        let mut tx = e.store.begin().await.unwrap();
        tx.lock_seed_user(e.sender_a.id).await.unwrap();
        assert!(tx.delete_identity(ISSUER, e.sender_a.id).await.unwrap());
        tx.delete_user_sessions(e.sender_a.id).await.unwrap();
        tx.commit().await.unwrap();
    };
    let r = if common::POSTGRES.try_with(|_| ()).is_ok() {
        // Between the first identity read and SELECT FOR UPDATE.
        *e.faults.pause_at.lock().unwrap() = vec!["lock_seed_user"];
        let (r, ()) = tokio::join!(a.run(), async {
            e.faults.reached.notified().await;
            unlink.await;
            e.faults.release.notify_one();
        });
        r
    } else {
        // BEGIN IMMEDIATE serialises the entire SQLite transaction.
        a.during(unlink).await
    };
    assert_eq!(r.status(), 403);
}
async fn acceptance_wins() {
    let e = env().await;
    invite(&e).await;
    let a = Flow::new(&e, EMAIL).await;
    let r = a
        .during(async {
            let page = send(&a.app, "/oauth/activate", "", None, None).await;
            let c = cookie(&page, "signxline_activation=");
            let c = c.split(';').next().unwrap();
            let html = body(page).await;
            let form = format!("link=join&csrf={}", hidden(&html, "csrf"));
            let html = body(send(&a.app, "/oauth/activate", c, Some(&form), None).await).await;
            let form = format!(
                "link=join&csrf={}&accept=true&password=aGreatPassword123!",
                hidden(&html, "csrf")
            );
            let result = send(&a.app, "/oauth/activate", c, Some(&form), None).await;
            assert_eq!(result.status(), 200);
        })
        .await;
    assert_eq!(r.status(), 403);
    let mut tx = e.store.begin().await.unwrap();
    let user = tx.find_user_by_email(EMAIL).await.unwrap().unwrap();
    assert!(user.password_hash.is_some());
    assert!(tx.identities_of(user.id).await.unwrap().is_empty());
}

async fn review(app: &Router, session: &str) -> (String, String) {
    let page = send(app, "/oauth/activate", "", None, None).await;
    let c = cookie(&page, "signxline_activation=")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let c = if session.is_empty() {
        c
    } else {
        format!("{c}; {session}")
    };
    let form = format!("link=join&csrf={}", hidden(&body(page).await, "csrf"));
    let html = body(send(app, "/oauth/activate", &c, Some(&form), None).await).await;
    (c, html)
}
async fn provider_invite() {
    accept_linked(false).await;
}
async fn linked_invite() {
    accept_linked(true).await;
}
async fn accept_linked(password_login: bool) {
    let e = env().await;
    let access = signxline_oauth::password::hash_password(&Secret("orchard".into())).unwrap();
    invite_with_access(&e, Some(access)).await;
    let a = Flow::configured(&e, EMAIL, password_login).await;
    if !password_login {
        for _ in 0..40 {
            assert_eq!(
                send(&a.app, "/oauth/login", "", Some(""), None)
                    .await
                    .status(),
                403
            );
        }
        let (_, html) = review(&a.app, "").await;
        assert!(html.contains("Sign in with Test &amp; Co"));
        assert!(!html.contains("Choose a password"));
    }
    let r = a.run().await;
    if password_login {
        let (_, prompt) = review(&a.app, "").await;
        assert!(prompt.contains("Sign in with Test") && !prompt.contains("Choose a password"));
    }
    let session = cookie(&r, "signxline_session=")
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let wrong = login_cookie(&e, Duration::hours(1)).await;
    let (_, wrong_page) = review(&a.app, &wrong).await;
    assert!(wrong_page.contains("/console/login?switch=1"));
    let switch = send(&a.app, "/console/login?switch=1", &wrong, None, None).await;
    assert_eq!(switch.status(), 200);
    let switch = String::from_utf8(
        to_bytes(switch.into_body(), 1 << 20)
            .await
            .unwrap()
            .to_vec(),
    )
    .unwrap();
    assert!(switch.contains("Continue with Test"));
    let (c, page) = review(&a.app, &session).await;
    assert!(!page.contains("Choose a password"));
    let form = format!(
        "link=join&csrf={}&accept=true&code=Orchard&password=GreatDays123!",
        hidden(&page, "csrf")
    );
    let mut tx = e.store.begin().await.unwrap();
    let id = tx.find_user_by_email(EMAIL).await.unwrap().unwrap().id;
    let sealed = e.ring.seal_secret(
        signxline_core::SecretPurpose::Totp,
        &id.to_string(),
        &random::bytes::<20>(),
    );
    assert!(tx.set_totp_secret(id, Some(&sealed)).await.unwrap());
    tx.commit().await.unwrap();
    let blocked = body(send(&a.app, "/oauth/activate", &c, Some(&form), None).await).await;
    assert!(blocked.contains("Sign in with Test"));
    let mut tx = e.store.begin().await.unwrap();
    tx.mark_totp_passed(random::hash(session.split_once('=').unwrap().1))
        .await
        .unwrap()
        .unwrap();
    tx.commit().await.unwrap();
    let wrong = form.replace("Orchard", "Wrong");
    let retry = body(send(&a.app, "/oauth/activate", &c, Some(&wrong), None).await).await;
    assert!(retry.contains("Check your access code") && !retry.contains("Choose a password"));
    assert!(
        body(send(&a.app, "/oauth/activate", &c, Some(&form), None).await)
            .await
            .contains("You have joined")
    );
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.find_user_by_email(EMAIL)
            .await
            .unwrap()
            .unwrap()
            .password_hash
            .is_none()
    );
}
/// An invited person signs in at the provider of their account, on a server
/// that has none of its own.
async fn own_provider_invite() {
    let e = env().await;
    invite(&e).await;
    let sealed = e.ring.seal_secret(
        signxline_core::SecretPurpose::LoginProvider,
        &e.a.id.to_string(),
        b"secret",
    );
    let mut tx = e.store.begin().await.unwrap();
    let lock = tx.change_rights(e.a.id).await.unwrap();
    let provider = signxline_store::AccountProvider {
        account: e.a.id,
        name: "Acme".into(),
        issuer: ISSUER.into(),
        client_id: ID.into(),
        client_secret: sealed,
        secret_in_body: true,
        required: true,
        domains: vec!["example.org".into()],
        revision: uuid::Uuid::new_v4(),
    };
    assert!(tx.set_account_provider(&lock, &provider).await.unwrap());
    tx.commit().await.unwrap();
    let p = Provider::default();
    let mut state = common::oauth_state(e.api.store.clone(), e.ring.clone(), e.clock.clone());
    Arc::get_mut(&mut state).unwrap().account_oidc =
        Some(signxline_oauth::oidc::AccountProviders::new(
            "https://auth.example".parse().unwrap(),
            false,
            false,
        ));
    let app = signxline_oauth::router(state.clone())
        .merge(signxline_oauth::console::login_router(state))
        .layer(axum::Extension(p.clone()));

    let (_, page) = review(&app, "").await;
    assert!(!page.contains("Choose a password"));
    let login = format!("/console/login?account={}", e.a.id);
    assert!(page.contains(&format!("href=\"{login}\"")), "{page}");
    let page = send(&app, &login, "", None, None).await;
    let pre = cookie(&page, "signxline_pre=");
    let pre = pre.split(';').next().unwrap().to_owned();
    assert_eq!(page.status(), 200);
    let html = to_bytes(page.into_body(), 1 << 20).await.unwrap();
    let html = String::from_utf8(html.to_vec()).unwrap();
    assert!(html.contains("Continue with Acme") && !html.contains("name=\"password\""));
    let start = html
        .split('"')
        .find(|s| s.starts_with("/oauth/oidc/start?"))
        .unwrap()
        .replace("&amp;", "&");
    let r = send(&app, &start, &pre, None, None).await;
    let to = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
    let sent: std::collections::HashMap<_, _> = to.query_pairs().into_owned().collect();
    let now = e.clock.now().unix_timestamp();
    p.edit(|s| {
        s.claims["nonce"] = json!(sent["nonce"]);
        s.claims["email"] = json!(EMAIL);
        s.claims["iat"] = json!(now);
        s.claims["exp"] = json!(now + 3600);
    });
    let back = format!(
        "/oauth/oidc/callback/{}?state={}&code=secret",
        e.a.id, sent["state"]
    );
    let r = send(&app, &back, &pre, None, None).await;
    assert_eq!(r.status(), 303);
    let session = cookie(&r, "signxline_session=");
    let session = session.split(';').next().unwrap();
    let (c, page) = review(&app, session).await;
    let form = format!("link=join&csrf={}&accept=true", hidden(&page, "csrf"));
    let done = body(send(&app, "/oauth/activate", &c, Some(&form), None).await).await;
    assert!(done.contains("You have joined"), "{done}");
}
async fn provider_wins() {
    let e = env().await;
    invite(&e).await;
    let a = Flow::new(&e, EMAIL).await;
    let (c, html) = review(&a.app, "").await;
    assert!(html.contains("Sign in with Test &amp; Co instead"));
    let form = format!(
        "link=join&csrf={}&accept=true&password=GreatDays123!",
        hidden(&html, "csrf")
    );
    let app = a.app.clone();
    e.faults.set_after_rollback(0, async move {
        assert_eq!(a.run().await.status(), 303);
    });
    let page = body(send(&app, "/oauth/activate", &c, Some(&form), None).await).await;
    assert!(page.contains("Sign in with Test &amp; Co"));
    let mut tx = e.store.begin().await.unwrap();
    assert!(
        tx.find_user_by_email(EMAIL)
            .await
            .unwrap()
            .unwrap()
            .password_hash
            .is_none()
    );
    assert!(tx.invitation(random::hash("join")).await.unwrap().is_some());
}
