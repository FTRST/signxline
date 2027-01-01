//! What a member enters in the desktop app to connect it (#169).
use super::{
    ApiError, Context, Serialize,
    policy::{Operation, Resource, authorize_console},
    store_error,
};
use signxline_store::IntegrationKey;

/// Where the desktop app listens for the end of a login. It tries them in turn.
pub(super) const CALLBACKS: [&str; 3] = [
    "http://127.0.0.1:47811/callback",
    "http://127.0.0.1:47812/callback",
    "http://127.0.0.1:47813/callback",
];
const SCOPE: &str = "signature";

#[derive(Serialize)]
struct Key {
    id: signxline_core::IntegrationKeyId,
    name: String,
}

#[derive(Serialize)]
pub(super) struct Desktop {
    keys: Vec<Key>,
    /// The person can have a missing key made.
    admin: bool,
    callbacks: [&'static str; 3],
    scope: &'static str,
}

/// The desktop app can log in with it. Nobody has to choose: no other app
/// listens on these addresses.
fn suits(key: &IntegrationKey) -> bool {
    CALLBACKS
        .iter()
        .all(|c| key.redirect_uris.iter().any(|u| u == c))
        && key.allowed_scopes.iter().any(|s| s == SCOPE)
}

pub(super) async fn desktop(ctx: &mut Context<'_>, (): ()) -> Result<Desktop, ApiError> {
    let auth = authorize_console(
        ctx,
        Resource {
            operation: Operation::Desktop,
            envelope_id: None,
        },
    )
    .await?;
    let account = auth.account.ok_or(ApiError::UserLacksPermissions)?;
    let keys = ctx.tx.public_integration_keys(account.id).await;
    Ok(Desktop {
        keys: keys
            .map_err(store_error)?
            .into_iter()
            .filter(suits)
            .map(|k| Key {
                id: k.id,
                name: k.name,
            })
            .collect(),
        admin: ctx.rights.has(signxline_core::rights::Right::Admin),
        callbacks: CALLBACKS,
        scope: SCOPE,
    })
}

/// The app is built on its own, so nothing else keeps the two in step.
#[test]
fn the_app_listens_on_these_addresses() {
    let app = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../apps/desktop/src-tauri/src/server/login.rs"
    );
    let app = std::fs::read_to_string(app).unwrap();
    let ports: Vec<_> = CALLBACKS
        .iter()
        .map(|c| c.split([':', '/']).nth(4).unwrap())
        .collect();
    assert!(app.contains(&format!("ports: vec![{}]", ports.join(", "))));
    assert!(app.contains("\"http://{host}/callback\""));
}
