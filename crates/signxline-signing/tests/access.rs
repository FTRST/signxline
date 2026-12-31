//! The access code.

mod common;

use axum::http::{Method, StatusCode, header};
use common::{Browser, Signing, signer, signing};
use serde_json::{Value, json};
use signxline_api::entry::settle_lost_codes;
use signxline_core::audit::Actor;
use signxline_core::envelope::RecipientStatus;
use signxline_core::{EnvelopeId, Secret};
use signxline_oauth::Clock as _;
use signxline_oauth::password::hash_password;
use signxline_store::{Checked, CodeAttempt};
use time::Duration;

const BACK: &str = "https://app.example/back?s=1&event=";

/// A signer with an access code, and the token of their link.
async fn with_code(s: &Signing, code: &str) -> (EnvelopeId, String) {
    let mut ann = signer(1, 1);
    ann["accessCode"] = code.into();
    let envelope = s.sent(vec![ann]).await;
    (envelope, s.invitation().await)
}

#[tokio::test]
async fn nothing_before_the_code() {
    let s = signing().await;
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    let bare = json!({"step": "access_code", "idleSeconds": 1200});
    assert_eq!(browser.opened.body["state"], bare);
    assert_eq!(s.look(&browser).await.body, bare);
    assert_eq!(
        s.code(&browser, "wrong").await.body,
        json!({"error": "wrong_code"})
    );
    // Not even that it is over.
    s.void(envelope).await;
    assert_eq!(s.look(&browser).await.body, bare);
    let state = s.code(&browser, "right").await.body;
    assert_eq!(state["step"], "voided");
    assert!(state["sender"].is_object() && state["envelope"].is_object());
}

async fn wrong_four_times(s: &Signing, browser: &Browser) {
    for _ in 0..4 {
        let answer = s.code(browser, "wrong").await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN);
        assert_eq!(answer.body, json!({"error": "wrong_code"}));
    }
}

#[tokio::test]
async fn fifth_wrong_code_locks() {
    let s = signing().await;
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    wrong_four_times(&s, &browser).await;
    // 2027-01-15T08:00:00Z is the tests' start.
    let locked = json!({
        "step": "locked", "idleSeconds": 1200, "lockSeconds": 900, "lockedUntil": "2027-01-15T08:15:00Z",
    });
    let fifth = s.code(&browser, "wrong").await;
    assert_eq!((fifth.status, &fifth.body), (StatusCode::OK, &locked));
    assert_eq!(s.look(&browser).await.body, locked);
    assert_eq!(s.code(&browser, "right").await.body, locked);
    assert_eq!(s.count(envelope, "access_code_failed").await, 5);
    assert_eq!(s.count(envelope, "recipient_locked").await, 1);
    assert_eq!(s.count(envelope, "access_code_accepted").await, 0);

    // In the sender's app the page goes back.
    let view = s.view(envelope, &[]).await;
    let embedded = s.enter("view", &view).await;
    let mut with_way = locked.clone();
    with_way["redirect"] = format!("{BACK}access_code_failed").into();
    assert_eq!(embedded.opened.body["state"], with_way);
    assert_eq!(s.look(&embedded).await.body, with_way);

    s.advance(Duration::minutes(15));
    assert_eq!(s.look(&browser).await.body["step"], "access_code");
    let state = s.code(&browser, "right").await.body;
    assert!(state["envelope"].is_object(), "{state}");
    assert_eq!(s.count(envelope, "access_code_accepted").await, 1);
}

/// Connect hears of the lock, once, not of each wrong code.
#[tokio::test]
async fn the_lock_is_announced_once() {
    let s = signing().await;
    s.hook("recipient-authenticationfailed").await;
    let (_, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    wrong_four_times(&s, &browser).await;
    assert_eq!(s.messages().await, 0);
    assert_eq!(s.code(&browser, "wrong").await.body["step"], "locked");
    assert_eq!(s.messages().await, 1);
    s.code(&browser, "wrong").await;
    assert_eq!(s.messages().await, 0);

    // Once the envelope is over nobody waits for them; the lock holds.
    s.advance(Duration::minutes(1));
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    s.void(envelope).await;
    wrong_four_times(&s, &browser).await;
    assert_eq!(s.code(&browser, "wrong").await.body["step"], "locked");
    assert_eq!(s.messages().await, 0);
    assert_eq!(s.count(envelope, "recipient_locked").await, 1);
}

#[tokio::test]
async fn codes_ignore_case() {
    let s = signing().await;
    let (envelope, token) = with_code(&s, "AbC9").await;
    for (code, right) in [("aBc9", true), ("abc9", true), ("abc8", false)] {
        let browser = s.enter("link", &token).await;
        let answer = s.code(&browser, code).await;
        assert_eq!(answer.status == StatusCode::OK, right, "{code}");
    }
    // The recipient operations store it the same way.
    let mut ann = signer(1, 1);
    ann["accessCode"] = "XyZ".into();
    s.change(envelope, ann).await;
    let browser = s.enter("link", &token).await;
    assert_eq!(s.code(&browser, "xYz").await.status, StatusCode::OK);

    // One stored as it was typed, before codes were lower-cased.
    let old = hash_password(&Secret("AbC9".to_owned())).unwrap();
    s.set_first(envelope, |r| r.access_code_hash = Some(old))
        .await;
    let browser = s.enter("link", &token).await;
    assert_eq!(s.code(&browser, "aBc9").await.error(), "wrong_code");
    assert_eq!(s.code(&browser, "AbC9").await.status, StatusCode::OK);
}

/// Someone is put before the signer: whatever they ask, they wait.
#[tokio::test]
async fn not_your_turn_any_more() {
    let s = signing().await;
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    s.set_first(envelope, |r| r.status = RecipientStatus::Created)
        .await;
    let waiting = json!({"step": "waiting", "idleSeconds": 1200});
    for _ in 0..6 {
        let answer = s.code(&browser, "wrong").await;
        assert_eq!(
            (answer.status, answer.body),
            (StatusCode::OK, waiting.clone())
        );
    }
    assert_eq!(s.look(&browser).await.body, waiting);
    let again = s.enter("link", &token).await;
    assert_eq!(again.opened.body["state"], waiting);
    assert_eq!(s.count(envelope, "access_code_failed").await, 0);
    // None was counted: there are five again.
    s.set_first(envelope, |r| r.status = RecipientStatus::Sent)
        .await;
    s.advance(Duration::minutes(1));
    wrong_four_times(&s, &browser).await;
    assert_eq!(s.look(&browser).await.body["step"], "access_code");
}

#[tokio::test]
async fn ten_codes_a_minute_from_one_address() {
    let s = signing().await;
    let (_, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    let right = s.code(&browser, "right").await;
    assert_eq!(right.status, StatusCode::OK);
    for _ in 0..9 {
        assert_eq!(s.code(&browser, "any").await.status, StatusCode::OK);
    }
    let refused = s.code(&browser, "any").await;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.body, json!({"error": "too_many_requests"}));
    assert_eq!(refused.headers[header::RETRY_AFTER], "6");
    s.advance(Duration::seconds(6));
    assert_eq!(s.code(&browser, "any").await.status, StatusCode::OK);
}

#[tokio::test]
async fn a_code_that_is_none_is_refused() {
    let s = signing().await;
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    let path = format!("/signing/api/sessions/{}/access-code", browser.id);
    for body in [json!({}), json!({"code": 1}), Value::Null] {
        let answer = s
            .page(Method::POST, &path, Some(&browser.cookie), Some(&body))
            .await;
        assert_eq!(answer.body, json!({"error": "invalid_value"}));
    }
    assert_eq!(s.count(envelope, "access_code_failed").await, 0);
}

/// An attempt that is counted and never settled: the server stopped while it
/// checked the code.
async fn lose(s: &Signing, browser: &Browser) {
    let grant = s.grant(browser).await;
    let idle = s.state.api.session_idle;
    let mut tx = s.env.store.begin().await.unwrap();
    let tried = tx.begin_code_attempt(&grant, idle, s.env.clock.now()).await;
    assert!(matches!(tried.unwrap(), CodeAttempt::Allowed { .. }));
    tx.commit().await.unwrap();
}

async fn wrong(s: &Signing, browser: &Browser, times: usize) {
    for _ in 0..times {
        s.code(browser, "wrong").await;
    }
}

/// `(access_code_failed, recipient_locked, Connect messages since)`.
async fn told(s: &Signing, envelope: EnvelopeId) -> (usize, usize, usize) {
    (
        s.count(envelope, "access_code_failed").await,
        s.count(envelope, "recipient_locked").await,
        s.messages().await,
    )
}

/// `lost` codes come before the one that is lost. The lock is told a minute
/// later, once: by the next attempt, by the clean-up, or by either if they come
/// at once.
#[tokio::test]
async fn a_lost_attempt_hides_no_lock() {
    let s = signing().await;
    s.hook("recipient-authenticationfailed").await;
    for (lost, by) in [
        (0, "attempt"),
        (2, "clean-up"),
        (3, "both"),
        (4, "attempt"),
        (4, "clean-up"),
        (4, "both"),
    ] {
        let what = format!("{lost} by the {by}");
        let (envelope, token) = with_code(&s, "right").await;
        let browser = s.enter("link", &token).await;
        let began = s.env.clock.now();
        wrong(&s, &browser, lost).await;
        lose(&s, &browser).await;
        wrong(&s, &browser, 4 - lost).await;
        assert_eq!(s.look(&browser).await.body["step"], "locked", "{what}");
        assert_eq!(told(&s, envelope).await, (4, 0, 0), "{what}");
        // It may still be looked at.
        s.advance(Duration::seconds(59));
        assert_eq!(settle_lost_codes(&s.state.api).await.unwrap(), 0);
        wrong(&s, &browser, 1).await;
        assert_eq!(told(&s, envelope).await, (4, 0, 0), "{what}");

        s.advance(Duration::seconds(1));
        let attempt = async {
            let answer = s.code(&browser, "right").await;
            assert_eq!(answer.body["step"], "locked", "{what}");
        };
        let clean_up = async { settle_lost_codes(&s.state.api).await.unwrap() };
        match by {
            "attempt" => attempt.await,
            "clean-up" => assert_eq!(clean_up.await, 1, "{what}"),
            _ => drop(tokio::join!(attempt, clean_up)),
        }
        assert_eq!(told(&s, envelope).await, (5, 1, 1), "{what}");
        // Nobody finds it again.
        assert_eq!(settle_lost_codes(&s.state.api).await.unwrap(), 0);
        wrong(&s, &browser, 1).await;
        assert_eq!(told(&s, envelope).await, (5, 1, 0), "{what}");

        // By whoever was asked for the code. Nobody knows from where.
        let by = signer_1(&s, envelope).await;
        let trail = s.trail(envelope).await;
        let locked = trail.iter().find(|r| r.action == "recipient_locked");
        let locked = locked.unwrap();
        assert_eq!((&locked.actor, &locked.client_ip), (&by, &None));
        assert_eq!(locked.details["recipient_id"], "1");
        assert_eq!(locked.details["locked_at"], rfc3339(began));
        let unfinished = trail
            .iter()
            .filter(|r| r.action == "access_code_failed" && r.details.contains_key("unfinished"));
        let unfinished = unfinished.inspect(|r| {
            assert_eq!(r.details["started_at"], rfc3339(began), "{what}");
        });
        let actors: Vec<_> = unfinished.map(|r| r.actor.clone()).collect();
        assert_eq!(actors, [by], "{what}");
        s.advance(Duration::minutes(1));
    }
}

/// The session ends while the code is checked: a right one is told all the same,
/// as the entry of whoever they were, and opens nothing.
#[tokio::test]
async fn a_right_code_is_told_though_its_session_is_over() {
    let s = signing().await;
    for how in ["end", "code", "name"] {
        let (envelope, token) = with_code(&s, "right").await;
        let browser = s.enter("link", &token).await;
        let by = signer_1(&s, envelope).await;
        let request = s.code(&browser, "right");
        let answer = s.after_commit(3, request, async {
            match how {
                "end" => {
                    let grant = s.grant(&browser).await;
                    let mut tx = s.env.store.begin().await.unwrap();
                    let (idle, now) = (s.state.api.session_idle, s.env.clock.now());
                    let ended = tx.end_signing_session(&grant, idle, now).await;
                    assert_eq!(ended.unwrap(), Checked::Done);
                    tx.commit().await.unwrap();
                }
                "code" => {
                    let change = json!({"recipientId": "1", "accessCode": "new"});
                    s.change(envelope, change).await;
                }
                _ => {
                    let change = json!({"recipientId": "1", "name": "Someone else"});
                    s.change(envelope, change).await;
                }
            }
        });
        let answer = answer.await;
        assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{how}");
        assert_eq!(answer.error(), "session_over");
        assert_eq!(s.look(&browser).await.status, StatusCode::UNAUTHORIZED);
        let trail = s.trail(envelope).await;
        let codes: Vec<_> = trail
            .iter()
            .filter(|r| r.action.starts_with("access_code"))
            .collect();
        assert_eq!(codes.len(), 1, "{how}");
        assert_eq!(codes[0].action, "access_code_accepted", "{how}");
        assert_eq!(codes[0].actor, by, "{how}");
        assert_eq!(codes[0].details["session_ended"], "true", "{how}");
    }
    // Nothing of the kind when it holds.
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    s.code(&browser, "right").await;
    let trail = s.trail(envelope).await;
    let accepted = trail.iter().find(|r| r.action == "access_code_accepted");
    assert!(!accepted.unwrap().details.contains_key("session_ended"));
}

/// The sender removes the recipient while a code is checked, or after a check
/// was lost: the removal records the attempts and the lock, once. No webhook
/// hears of a lock of somebody who is gone.
#[tokio::test]
async fn a_removal_tells_of_the_codes_before_it() {
    let s = signing().await;
    s.hook("recipient-authenticationfailed").await;
    for (code, before, locked) in [
        ("right", 0, 0),
        ("wrong", 0, 0),
        ("wrong", 4, 1),
        ("", 4, 1),
    ] {
        let what = format!("{code} after {before}");
        let mut ann = signer(1, 1);
        ann["accessCode"] = "right".into();
        let envelope = s.sent(vec![ann, signer(2, 2)]).await;
        let browser = s.enter("link", &s.invitation().await).await;
        let by = signer_1(&s, envelope).await;
        wrong(&s, &browser, before).await;
        let began = s.env.clock.now();
        let remove = async {
            let path = format!("/envelopes/{envelope}/recipients/1");
            s.rest(Method::DELETE, &path, &Value::Null).await;
        };
        if code.is_empty() {
            lose(&s, &browser).await;
            remove.await;
        } else {
            let request = s.code(&browser, code);
            let answer = s.after_commit(3, request, remove).await;
            assert_eq!(answer.status, StatusCode::UNAUTHORIZED, "{what}");
        }
        assert_eq!(told(&s, envelope).await, (before + 1, locked, 0), "{what}");
        assert_eq!(s.count(envelope, "access_code_accepted").await, 0);
        let trail = s.trail(envelope).await;
        let of_codes = trail
            .iter()
            .filter(|r| r.action == "access_code_failed" || r.action == "recipient_locked");
        for event in of_codes.clone() {
            assert_eq!(event.actor, by, "{what}");
        }
        let unfinished: Vec<_> = of_codes
            .filter(|r| r.details.contains_key("unfinished"))
            .collect();
        assert_eq!(unfinished.len(), 1, "{what}");
        assert_eq!(unfinished[0].details["started_at"], rfc3339(began));
        // Nothing is left to find.
        s.advance(Duration::minutes(1));
        assert_eq!(settle_lost_codes(&s.state.api).await.unwrap(), 0);
        s.mails().await;
    }
}

/// Recipient 1 as the trail names them.
async fn signer_1(s: &Signing, envelope: EnvelopeId) -> Actor {
    let row = s.recipients(envelope).await.remove(0);
    Actor::Recipient {
        guid: row.recipient_id_guid,
        name: row.name,
    }
}

/// The sender changes the recipient or the envelope before a lock is found: the
/// trail has it, by the person of that time. A webhook hears only of a lock
/// that is still theirs.
#[tokio::test]
async fn a_lock_of_before_is_only_recorded() {
    let s = signing().await;
    s.hook("recipient-authenticationfailed").await;
    for (what, change, heard) in [
        ("code", json!({"accessCode": "new"}), 0),
        ("name", json!({"name": "Someone else"}), 0),
        ("email", json!({"email": "else@example.test"}), 0),
        ("void", json!(null), 0),
        ("note", json!({"note": "Hurry"}), 1),
    ] {
        for lost in [true, false] {
            let what = format!("{what}, lost: {lost}");
            let (envelope, token) = with_code(&s, "right").await;
            let browser = s.enter("link", &token).await;
            wrong(&s, &browser, 4).await;
            let by = signer_1(&s, envelope).await;
            let began = s.env.clock.now();
            let change = async {
                match change.clone() {
                    Value::Null => s.void(envelope).await,
                    mut change => {
                        change["recipientId"] = "1".into();
                        s.change(envelope, change).await;
                    }
                }
            };
            if lost {
                lose(&s, &browser).await;
                change.await;
                s.advance(Duration::minutes(1));
                let settled = settle_lost_codes(&s.state.api).await.unwrap();
                assert_eq!(settled, 1, "{what}");
            } else {
                // While the code is checked.
                let request = s.code(&browser, "wrong");
                s.after_commit(3, request, change).await;
            }
            assert_eq!(told(&s, envelope).await, (5, 1, heard), "{what}");
            let trail = s.trail(envelope).await;
            let locked = trail.iter().find(|r| r.action == "recipient_locked");
            let locked = locked.unwrap();
            assert_eq!(locked.actor, by, "{what}");
            assert_eq!(locked.details["locked_at"], rfc3339(began), "{what}");
            let failed = trail.iter().filter(|r| r.action == "access_code_failed");
            for failed in failed {
                assert_eq!(failed.actor, by, "{what}");
            }
            // The mails of the change.
            s.advance(Duration::minutes(1));
            s.mails().await;
        }
    }
}

fn rfc3339(at: time::OffsetDateTime) -> String {
    at.format(&time::format_description::well_known::Rfc3339)
        .unwrap()
}

/// Found only after the lock has ended: told all the same, with its time.
#[tokio::test]
async fn a_lock_that_has_ended_is_told() {
    let s = signing().await;
    s.hook("recipient-authenticationfailed").await;
    let (envelope, token) = with_code(&s, "right").await;
    let browser = s.enter("link", &token).await;
    wrong(&s, &browser, 4).await;
    let began = s.env.clock.now();
    lose(&s, &browser).await;
    s.advance(Duration::minutes(16));
    let state = s.code(&browser, "right").await.body;
    assert_eq!(state["step"], "overview");
    assert_eq!(told(&s, envelope).await, (5, 1, 1));
    let trail = s.trail(envelope).await;
    let locked = trail.iter().find(|r| r.action == "recipient_locked");
    assert_eq!(locked.unwrap().details["locked_at"], rfc3339(began));
}

/// A check that takes over a minute and then finds the code right: it has
/// counted as wrong by then, and opens nothing.
#[tokio::test]
async fn a_right_code_can_come_too_late() {
    let s = signing().await;
    for found in [false, true] {
        let (envelope, token) = with_code(&s, "right").await;
        let browser = s.enter("link", &token).await;
        // The first two commits are of letting the session in, the third is the
        // attempt's.
        let request = s.code(&browser, "right");
        let answer = s.after_commit(3, request, async {
            s.advance(Duration::minutes(1));
            if found {
                assert_eq!(settle_lost_codes(&s.state.api).await.unwrap(), 1);
            }
        });
        let answer = answer.await;
        assert_eq!(answer.status, StatusCode::FORBIDDEN, "{found}: {answer:?}");
        assert_eq!(answer.error(), "wrong_code");
        assert_eq!(s.look(&browser).await.body["step"], "access_code");
        assert_eq!(s.count(envelope, "access_code_failed").await, 1);
        assert_eq!(s.count(envelope, "access_code_accepted").await, 0);
        assert_eq!(s.code(&browser, "right").await.body["step"], "overview");
    }
}

/// An earlier signer is added over the REST API while the session is open.
#[tokio::test]
async fn a_signer_put_before_makes_an_open_session_wait() {
    let s = signing().await;
    let envelope = s.sent(vec![signer(1, 2)]).await;
    let token = s.invitation().await;
    let browser = s.enter("link", &token).await;
    assert_eq!(browser.opened.body["state"]["step"], "overview");
    let path = format!("/envelopes/{envelope}/recipients");
    let body = json!({ "signers": [signer(2, 1)] });
    s.rest(Method::POST, &path, &body).await;
    let state = s.look(&browser).await;
    assert_eq!(state.status, StatusCode::OK);
    let waiting = json!({"step": "waiting", "idleSeconds": 1200});
    assert_eq!(state.body, waiting);
    assert_eq!(s.code(&browser, "any").await.body, waiting);
}
