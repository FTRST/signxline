//! Who may host a guest who signs in person (D-0256).
mod common;
use common::{env, on_both_databases, on_postgres};
use signxline_api::{ApiError, hosted::match_host};
use signxline_store::{Builtin, UserStatus};

on_both_databases! {exact_member,}

/// Everything that doesn't fit gets the same answer.
async fn exact_member() {
    let e = env().await;
    let host = e.add_user("Hedda Host", "hedda@example.test").await;
    let stranger = e.add_user("Otto", "otto@example.test").await;
    e.add_member(host.id, e.a.id, Builtin::Sender).await;
    e.add_member(stranger.id, e.b.id, Builtin::Sender).await;
    let find = async |name: &str, email: &str| {
        let mut tx = e.store.begin().await.unwrap();
        match_host(&mut *tx, e.a.id, name, email).await
    };
    let found = find("Hedda Host", "hedda@example.test").await.unwrap();
    assert_eq!(found.user, host.id);
    let long = "x".repeat(101);
    for (name, email) in [
        ("hedda host", "hedda@example.test"),
        ("Hedda Host", "Hedda@example.test"),
        ("Hedda Host", "nobody@example.test"),
        ("Otto", "otto@example.test"),
        ("", "hedda@example.test"),
        ("Hedda Host", ""),
        (&long, "hedda@example.test"),
    ] {
        let got = find(name, email).await.err();
        assert_eq!(
            got,
            Some(ApiError::InvalidRequestParameter),
            "{name} {email}"
        );
    }
    let mut gone = host.clone();
    gone.status = UserStatus::Disabled;
    let mut tx = e.store.begin().await.unwrap();
    tx.upsert_user(&gone).await.unwrap();
    tx.commit().await.unwrap();
    let got = find("Hedda Host", "hedda@example.test").await.err();
    assert_eq!(got, Some(ApiError::InvalidRequestParameter));
}
