use super::*;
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
}

const EMAIL: &str = "invited@example.org";
struct Flow {
    app: Router,
    p: Provider,
    pre: String,
    path: String,
}
impl Flow {
    async fn new(e: &Env, email: &str) -> Self {
        let mut state = common::oauth_state(e.api.store.clone(), e.ring.clone(), e.clock.clone());
        Arc::get_mut(&mut state).unwrap().oidc = Some(Arc::new(
            OidcConfig {
                name: "Test".into(),
                issuer: ISSUER.into(),
                client_id: ID.into(),
                client_secret: Some(Secret("secret".into())),
                ..Default::default()
            }
            .check(false, Some(&"https://auth.example".parse().unwrap()))
            .unwrap(),
        ));
        let p = Provider::default();
        let app = signxline_oauth::router(state.clone())
            .merge(signxline_oauth::console::login_router(state))
            .layer(axum::Extension(p.clone()));
        let page = send(&app, "/console/login", "", None, None).await;
        let pre = cookie(&page, "signxline_pre=")
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let html =
            String::from_utf8(to_bytes(page.into_body(), 1 << 20).await.unwrap().to_vec()).unwrap();
        let url = format!(
            "/oauth/oidc/start?request_id={}",
            hidden(&html, "request_id")
        );
        let r = send(&app, &url, &pre, None, None).await;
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
        Self { app, p, pre, path }
    }
    async fn run(&self) -> Response {
        send(&self.app, &self.path, &self.pre, None, None).await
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
            access: None,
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
