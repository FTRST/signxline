//! Public sign-up. Only the worker looks up the requested address.
use crate::{
    OAuthState, activate, csrf,
    limits::{Kind, peer_key},
    pages::{self, PageError, escape},
    password, random,
    session::CookieKind,
};
use axum::{
    extract::{ConnectInfo, Form, State},
    http::{HeaderMap, header},
    response::Response,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use signxline_core::{
    AccountId, KeyRing, Secret, UserId, crypto, email::email_is_valid,
    password_rules::PasswordRules, quotas::Quotas,
};
use signxline_store::{
    Account, AccountChange, Builtin, Identity, MemberStatus, Membership, NewJob, Signup, Store,
    StoreError, User, UserStatus,
};
use std::{net::SocketAddr, sync::Arc};
use time::{Duration, OffsetDateTime};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub enabled: bool,
    pub quotas: Option<Quotas>,
    pub blocked_domains: Vec<String>,
    pub terms_url: Option<url::Url>,
    pub per_day: u32,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            enabled: false,
            quotas: None,
            blocked_domains: vec![],
            terms_url: None,
            per_day: 100,
        }
    }
}

pub const REQUEST: &str = "signup_request";
pub const MAIL: &str = "signup_mail";
fn job(keys: &KeyRing, kind: &str, email: &str, token: Option<&str>) -> NewJob {
    let data = json!([email, token]).to_string();
    let sealed = crypto::seal(
        &keys.derive_key("signup-job"),
        kind.as_bytes(),
        data.as_bytes(),
    );
    NewJob {
        kind: kind.into(),
        payload: json!({"sealed":B64.encode(sealed)}),
        run_at: None,
        max_attempts: 5,
        dedupe_key: None,
        lane: None,
    }
}
/// Only the mail job for a new address carries a token.
pub fn read_job(keys: &KeyRing, kind: &str, payload: &Value) -> Option<(String, Option<Secret>)> {
    let data = B64.decode(payload["sealed"].as_str()?).ok()?;
    let clear = crypto::open(&keys.derive_key("signup-job"), kind.as_bytes(), &data).ok()?;
    let (email, token): (String, Option<String>) = serde_json::from_slice(&clear).ok()?;
    Some((email, token.map(Secret)))
}

/// Count the mail and replace the link together, after the HTTP response.
pub async fn prepare(
    store: &dyn Store,
    keys: &KeyRing,
    config: &Config,
    email: &str,
    now: OffsetDateTime,
) -> Result<(), StoreError> {
    if !config.enabled
        || !email_is_valid(email)
        || email.rsplit_once('@').is_some_and(|(_, domain)| {
            config
                .blocked_domains
                .iter()
                .any(|d| domain.eq_ignore_ascii_case(d))
        })
    {
        tracing::info!("Sign-up address refused");
        return Ok(());
    }
    let mut tx = store.begin().await?;
    if crate::oidc::required_for(&mut *tx, email).await?.is_some() {
        tracing::info!("Sign-up address has an organisation's login");
        return Ok(());
    }
    let user = tx.find_user_by_email(email).await?;
    if user
        .as_ref()
        .is_some_and(|u| u.status != UserStatus::Active)
    {
        tracing::info!("Sign-up user disabled");
        return Ok(());
    }
    use aws_lc_rs::hmac;
    let mac = hmac::Key::new(hmac::HMAC_SHA256, &keys.derive_key("signup-address"));
    let key = hmac::sign(&mac, crate::limits::email_key(email).as_bytes());
    if !tx.raise_day(now.date(), "address", key.as_ref(), 3).await?
        || !tx
            .raise_day(now.date(), "mail", &[], config.per_day.saturating_mul(10))
            .await?
    {
        tracing::info!("Sign-up mail limit reached");
        return Ok(());
    }
    let token = if user.is_none() {
        let token = random::token();
        tx.insert_signup(&Signup {
            id: Uuid::new_v4(),
            email: email.into(),
            token_hash: random::hash(token.expose()),
            created_at: now,
            expires_at: now + Duration::days(1),
            used_at: None,
            provider: None,
        })
        .await?;
        Some(token)
    } else {
        None
    };
    tx.enqueue_job(job(keys, MAIL, email, token.as_ref().map(Secret::expose)))
        .await?;
    tx.commit().await
}

fn page(main: &str) -> Response {
    pages::form_page("Create an account", main, None)
}
fn note(message: &str) -> Response {
    page(&format!("<h1>Create an account</h1><p>{message}</p>"))
}
pub(crate) fn retry(message: &str) -> Response {
    note(&format!(
        "{} Reopen the link in your email to continue.",
        escape(message)
    ))
}
fn invalid() -> Response {
    note(r#"This link is no longer valid. <a href="/oauth/signup">Ask for a new link</a>."#)
}
fn known() -> Response {
    note(r#"You already have a user. <a href="/console/login">Sign in</a>."#)
}
fn db(e: StoreError) -> PageError {
    if matches!(e, StoreError::Busy(_)) {
        return PageError::Busy;
    }
    PageError::ServerError
}

pub(crate) async fn start(
    State(state): State<Arc<OAuthState>>,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    form(&state, &headers, false)
}
pub(crate) async fn open(
    State(state): State<Arc<OAuthState>>,
    headers: HeaderMap,
) -> Result<Response, PageError> {
    form(&state, &headers, true)
}
fn form(state: &OAuthState, headers: &HeaderMap, finish: bool) -> Result<Response, PageError> {
    let cookie = CookieKind::Activation
        .read(headers, state.dev_http)
        .filter(|v| v.expose().len() == 43)
        .unwrap_or_else(random::token);
    let csrf = csrf::token(&state.keyring, cookie.expose());
    let (action, field, script) = if finish {
        (
            "/oauth/signup/finish",
            r#"<label for="link">Paste the link from your email</label><input id="link" name="link" type="password" autocomplete="off" required autofocus>"#,
            Some(activate::SCRIPT),
        )
    } else {
        (
            "/oauth/signup",
            r#"<label for="email">Email address</label><input id="email" name="email" type="email" autocomplete="email" maxlength="254" required autofocus>"#,
            None,
        )
    };
    let mut response = pages::form_page(
        "Create an account",
        &format!(
            r#"<h1>Create an account</h1><form method="post" action="{action}">
<input type="hidden" name="csrf" value="{}">{field}<button type="submit">Continue</button></form>{}"#,
            csrf.expose(),
            script
                .map(|s| format!("<script>{s}</script>"))
                .unwrap_or_default()
        ),
        script,
    );
    response.headers_mut().insert(
        header::SET_COOKIE,
        CookieKind::Activation
            .set(state.dev_http, &cookie)
            .map_err(|_| PageError::ServerError)?,
    );
    Ok(response)
}
#[derive(Deserialize)]
pub(crate) struct Address {
    email: String,
    csrf: String,
}
pub(crate) async fn request(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(input): Form<Address>,
) -> Result<Response, PageError> {
    let cookie = CookieKind::Activation
        .read(&headers, state.dev_http)
        .ok_or(PageError::Forbidden)?;
    if !csrf::verify(&state.keyring, cookie.expose(), &input.csrf) {
        return Err(PageError::Forbidden);
    }
    if state
        .limiter
        .check(Kind::SignupIp, &peer_key(peer), 5, state.clock.now())
        .is_ok()
        && input.email.len() <= 320
    {
        let mut tx = state.store.begin().await.map_err(db)?;
        tx.enqueue_job(job(&state.keyring, REQUEST, input.email.trim(), None))
            .await
            .map_err(db)?;
        tx.commit().await.map_err(db)?;
    } else {
        tracing::info!("Sign-up request limit reached")
    }
    Ok(note("Check your email for the next step."))
}

#[derive(Default, Deserialize)]
#[serde(default)]
pub(crate) struct Input {
    csrf: String,
    link: String,
    create: bool,
    provider: bool,
    account: String,
    name: String,
    password: String,
    terms: bool,
}
fn binding(cookie: &str, link: &str) -> String {
    format!("signup:{cookie}:{link}")
}
fn review(
    state: &OAuthState,
    row: &Signup,
    cookie: &Secret,
    link: &str,
    input: &Input,
    error: &str,
) -> Result<Response, PageError> {
    let provider = input.provider;
    let mut main = format!(
        "<h1>Create an account</h1><p>For {}</p>",
        escape(&row.email)
    );
    if !error.is_empty() {
        main.push_str(&format!(
            r#"<p role="alert" class="alert">{}</p>"#,
            escape(error)
        ))
    }
    let mut pre = None;
    if !provider && let Some(p) = &state.oidc {
        let value = Secret(format!("{}{}", random::token().expose(), row.id.simple()));
        let id = crate::oidc::request_id(state, value.expose());
        main.push_str(&format!(r#"<p><a class="provider" href="/oauth/oidc/start?request_id={}">Continue with {}</a></p>"#,id.expose(),escape(&p.name)));
        pre = Some(value);
    }
    if provider || state.oidc.as_ref().is_none_or(|p| p.password_login()) {
        let token = csrf::token(&state.keyring, &binding(cookie.expose(), link));
        main.push_str(&format!(r#"<form method="post" action="/oauth/signup/finish">
<input type="hidden" name="csrf" value="{}">
<input type="hidden" name="link" value="{}">
<input type="hidden" name="provider" value="{provider}">
<input type="hidden" name="create" value="true">
<label for="account">Account name</label><input type="text" id="account" name="account" autocomplete="organization" maxlength="100" value="{}" required autofocus>
<label for="name">Your name</label><input type="text" id="name" name="name" autocomplete="name" maxlength="100" value="{}" required>"#,token.expose(),escape(link),escape(&input.account),escape(&input.name)));
        if !provider {
            main.push_str(r#"<label for="password">Choose a password</label><input type="password" id="password" name="password" autocomplete="new-password" maxlength="1024" required>"#)
        }
        if let Some(url) = &state.signup.terms_url {
            main.push_str(&format!(r#"<p><a href="{}">Read the terms</a></p><label for="terms"><input id="terms" type="checkbox" name="terms" value="true" required>I agree to the terms</label>"#,escape(url.as_str())))
        }
        main.push_str(r#"<button type="submit">Create account</button></form>"#);
    }
    let mut response = page(&main);
    if let Some(pre) = pre {
        response.headers_mut().insert(
            header::SET_COOKIE,
            CookieKind::PreLogin
                .set(state.dev_http, &pre)
                .map_err(|_| PageError::ServerError)?,
        );
    }
    Ok(response)
}

// The pre-login cookie carries a random browser secret and the row ID.
// The usual OIDC request ID authenticates both. The mail token stays off the URL.
pub(crate) fn signup_id(pre: &Secret) -> Option<Uuid> {
    let s = pre.expose();
    if s.len() != 75 {
        return None;
    }
    Uuid::parse_str(s.get(43..)?).ok()
}
pub(crate) async fn verified(
    state: &OAuthState,
    pre: &Secret,
    id: Uuid,
    email: Option<&str>,
    issuer: &str,
    subject: &str,
) -> Result<Response, PageError> {
    let mut tx = state.store.begin().await.map_err(db)?;
    let Some(row) = tx.signup_by_id(id).await.map_err(db)? else {
        return Ok(invalid());
    };
    if !email.is_some_and(|e| e.eq_ignore_ascii_case(&row.email)) {
        return Ok(note(
            "The provider must verify the email address you used to sign up.",
        ));
    }
    if tx.identity(issuer, subject).await.map_err(db)?.is_some()
        || tx
            .find_user_by_email(&row.email)
            .await
            .map_err(db)?
            .is_some()
    {
        return Ok(known());
    }
    let now = state.clock.now();
    let provider = signxline_store::SignupProvider {
        issuer: issuer.into(),
        subject: subject.into(),
        binding: random::hash(pre.expose()),
        expires_at: now + Duration::minutes(10),
    };
    if !tx
        .set_signup_provider(id, &provider, now)
        .await
        .map_err(db)?
    {
        return Ok(invalid());
    }
    tx.commit().await.map_err(db)?;
    let mut response = review(
        state,
        &row,
        pre,
        "",
        &Input {
            provider: true,
            ..Input::default()
        },
        "",
    )?;
    response.headers_mut().insert(
        header::SET_COOKIE,
        CookieKind::PreLogin
            .set(state.dev_http, pre)
            .map_err(|_| PageError::ServerError)?,
    );
    Ok(response)
}

pub(crate) async fn finish(
    State(state): State<Arc<OAuthState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(input): Form<Input>,
) -> Result<Response, PageError> {
    state
        .limiter
        .check(
            Kind::ActivationIp,
            &peer_key(peer),
            state.limits.login_per_minute,
            state.clock.now(),
        )
        .map_err(PageError::TooManyAttempts)?;
    let kind = if input.provider {
        CookieKind::PreLogin
    } else {
        CookieKind::Activation
    };
    let Some(cookie) = kind.read(&headers, state.dev_http) else {
        return Ok(invalid());
    };
    let link = input.link.trim().rsplit('#').next().unwrap_or_default();
    let bound = binding(cookie.expose(), link);
    if !csrf::verify(
        &state.keyring,
        if input.create {
            &bound
        } else {
            cookie.expose()
        },
        &input.csrf,
    ) {
        return Ok(invalid());
    }
    let mut tx = state.store.begin().await.map_err(db)?;
    let row = if input.provider {
        let Some(id) = signup_id(&cookie) else {
            return Ok(invalid());
        };
        tx.signup_by_id(id).await
    } else {
        tx.signup(random::hash(link)).await
    }
    .map_err(db)?;
    let Some(row) = row else { return Ok(invalid()) };
    if row.used_at.is_some() {
        return Ok(known());
    }
    if tx
        .find_user_by_email(&row.email)
        .await
        .map_err(db)?
        .is_some()
    {
        tx.use_signup(row.id, state.clock.now()).await.map_err(db)?;
        tx.commit().await.map_err(db)?;
        return Ok(known());
    }
    tx.rollback().await.map_err(db)?;
    if row.expires_at <= state.clock.now() {
        return Ok(invalid());
    }
    let show = |msg: &str| review(&state, &row, &cookie, link, &input, msg);
    if input.provider {
        if state.oidc.is_none()
            || row.provider.as_ref().is_none_or(|p| {
                p.binding != random::hash(cookie.expose()) || p.expires_at <= state.clock.now()
            })
        {
            return Ok(invalid());
        }
    } else if state.oidc.as_ref().is_some_and(|p| !p.password_login()) {
        return show("");
    }
    if !input.create {
        return show("");
    }
    if [&input.name, &input.account]
        .iter()
        .any(|s| s.trim().is_empty() || s.chars().count() > 100 || s.chars().any(char::is_control))
    {
        return show("Enter both names, up to 100 characters each.");
    }
    if state.signup.terms_url.is_some() && !input.terms {
        return show("Agree to the terms to continue.");
    }
    let password = if input.provider {
        None
    } else {
        if input.password.len() > crate::MAX_PASSWORD_LEN {
            return show("Choose a shorter password.");
        }
        let secret = Secret(input.password.clone());
        if let Err(reason) = PasswordRules::BASIC.check(&secret) {
            return show(&format!("Choose another password: {reason}."));
        }
        Some(
            tokio::task::spawn_blocking(move || password::hash_password(&secret))
                .await
                .map_err(|_| PageError::ServerError)?
                .map_err(|_| PageError::ServerError)?,
        )
    };
    create(&state, &row, &input, password, peer)
        .await
        .map_err(db)
}

async fn create(
    state: &OAuthState,
    row: &Signup,
    input: &Input,
    password: Option<Secret>,
    peer: SocketAddr,
) -> Result<Response, StoreError> {
    let mut tx = state.store.begin().await?;
    // Recheck the browser under the row lock. Another callback can replace it.
    let Some(current) = tx.signup_by_id(row.id).await? else {
        return Ok(invalid());
    };
    if current.used_at.is_some() {
        return Ok(known());
    }
    let now = state.clock.now();
    if input.provider
        && (current.provider != row.provider
            || row.provider.as_ref().is_none_or(|p| {
                p.expires_at <= now || state.oidc.as_ref().is_none_or(|o| o.issuer != p.issuer)
            }))
    {
        return Ok(invalid());
    }
    if crate::oidc::required_for(&mut *tx, &row.email)
        .await?
        .is_some()
    {
        return Ok(invalid());
    }
    if !tx.use_signup(row.id, now).await? {
        return Ok(invalid());
    }
    if tx.find_user_by_email(&row.email).await?.is_some() {
        tx.commit().await?;
        return Ok(known());
    }
    if !tx
        .raise_day(now.date(), "account", &[], state.signup.per_day)
        .await?
    {
        return Ok(note(
            "Today's accounts have all been taken. Open your link again tomorrow.",
        ));
    }
    let account = AccountId::new();
    if !tx
        .insert_account(&Account::new(
            account,
            input.account.trim(),
            &state.keyring,
            now,
        ))
        .await?
    {
        return Err(StoreError::Db("Account ID in use".into()));
    }
    let lock = tx.change_rights(account).await?;
    let user = User {
        id: UserId::new(),
        email: row.email.clone(),
        name: input.name.trim().into(),
        password_hash: password,
        status: UserStatus::Active,
        created_at: now,
    };
    if !tx.insert_invited_user(&lock, &user).await? {
        return Ok(known());
    }
    if input.provider
        && let Some(p) = &row.provider
        && !tx
            .insert_identity(&Identity {
                issuer: p.issuer.clone(),
                subject: p.subject.clone(),
                user_id: user.id,
                linked_at: now,
            })
            .await?
    {
        return Ok(known());
    }
    tx.upsert_membership(&Membership {
        user_id: user.id,
        account_id: account,
        is_default: true,
        profile: Builtin::Admin.into(),
        status: MemberStatus::Active,
        added_at: Some(now),
        closed_at: None,
    })
    .await?;
    let quotas = state
        .signup
        .quotas
        .ok_or_else(|| StoreError::Db("Missing signup.quotas".into()))?;
    for (field, value) in quotas.fields() {
        if value.is_some() {
            tx.set_quota(&lock, field, Some(value)).await?
        }
    }
    tx.audit_directory(
        &lock,
        &[AccountChange {
            account_id: account,
            at: now,
            actor: Some((user.id, user.name)),
            client_ip: Some(peer.ip().to_string()),
            action: "account.signup".into(),
            details: json!({"terms_url":state.signup.terms_url}),
        }],
    )
    .await?;
    tx.commit().await?;
    Ok(note(
        r#"Your account is ready. <a href="/console/login">Sign in</a>."#,
    ))
}
