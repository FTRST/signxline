mod common;
use axum::http::Method;
use common::{
    Answer, Browser, Signing,
    rest::{on_both_databases, on_postgres},
    signing, start,
};
use serde_json::{Value, json};
use signxline_core::EnvelopeId;
use signxline_store::{SigningGroup, SigningLinkRow};
use time::Duration;

on_both_databases! {
    disabled_next_turn, renamed_decline, renamed_return, renamed_open, one_member_two_tabs,
    answers_before_during_after,
    the_list_lets_an_idle_hold_lapse,
    the_trail_names_who_came,
    connect_says_the_same,
    an_idle_hold_lapses,
    a_wrong_code_holds_nothing,
    a_pending_tab_does_not_extend_the_hold,
    the_code_ends_after_someone_got_in,
    the_code_ends_after_a_removal,
    removed_while_open,
    a_change_by_the_sender_ends_it,
    prepared_disclosure,
    prepared_continue,
    prepared_value,
    prepared_signature,
    prepared_finish,
    prepared_decline,
    prepared_later,
    prepared_image,
    prepared_text,
    prepared_content,
    finished_for_everyone,
    simultaneous_members,
    certified_delivery,
    declined_for_everyone,
    opening_deletes_the_formers_images,
    retrying_deletes_the_formers_images,
    the_code_deletes_the_formers_images,
}

async fn group(code: bool) -> (Signing, EnvelopeId, SigningGroup) {
    make_group(code, false).await
}
async fn make_group(code: bool, certified: bool) -> (Signing, EnvelopeId, SigningGroup) {
    routed_group(code, certified, false).await
}
async fn routed_group(
    code: bool,
    certified: bool,
    again: bool,
) -> (Signing, EnvelopeId, SigningGroup) {
    let s = signing().await;
    let body = json!({"groups":[{"groupName":"Team","groupEmail":"team@example.org","users":[
        {"userName":"Ann","email":"ann@example.org"},
        {"userName":"Bob","email":"bob@example.org"}
    ]}]});
    let made = s.rest(Method::POST, "/signing_groups", &body).await;
    let mut r = json!({"recipientId":"1","signingGroupId":made["groups"][0]["signingGroupId"]});
    if code {
        r["accessCode"] = json!("right");
    }
    r["tabs"] = json!({"textTabs":[{"documentId":"1","pageNumber":"1","xPosition":"10","yPosition":"10","required":"false"}]});
    let e = if certified {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let pdf = common::rest::pdf::pdf(&[common::rest::pdf::Page::default()]);
        r.as_object_mut().unwrap().remove("tabs");
        let body = json!({
            "status":"sent","emailSubject":"Read",
            "documents":[{"documentId":"1","name":"read.pdf","documentBase64":STANDARD.encode(pdf)}],
            "recipients":{"certifiedDeliveries":[r]}
        });
        let made = s.rest(Method::POST, "/envelopes", &body).await;
        made["envelopeId"].as_str().unwrap().parse().unwrap()
    } else if again {
        r["routingOrder"] = json!("1");
        let mut next = r.clone();
        next["routingOrder"] = json!("2");
        next["recipientId"] = json!("2");
        s.sent(vec![r, next]).await
    } else {
        s.sent(vec![r]).await
    };
    let row = s.recipients(e).await.remove(0);
    let mut tx = s.env.store.begin().await.unwrap();
    let g = tx
        .signing_group(s.env.a.id, row.group_id().unwrap())
        .await
        .unwrap()
        .unwrap();
    for (m, key) in g.members.iter().zip(["first", "second"]) {
        tx.insert_signing_link(&SigningLinkRow {
            member: Some(m.id),
            token_hash: signxline_oauth::random::hash(key),
            guid: row.recipient_id_guid,
            link_version: row.link_version,
            created_at: start(),
            expires_at: start() + Duration::days(1),
        })
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();
    (s, e, g)
}
async fn remove(s: &Signing, mut g: SigningGroup) {
    g.members.remove(0);
    let mut tx = s.env.store.begin().await.unwrap();
    let lock = tx.change_rights(s.env.a.id).await.unwrap();
    tx.save_signing_group(&lock, &g).await.unwrap().unwrap();
    tx.commit().await.unwrap();
}
async fn one_member_two_tabs() {
    let (s, e, _) = group(false).await;
    let a = s.enter("link", "first").await;
    let b = s.enter("link", "first").await;
    let c = s.enter("link", "second").await;
    assert_eq!(
        c.opened.body["state"],
        json!({"step":"held","idleSeconds":1200})
    );
    for (tab, step) in [(a, "held"), (b, "overview")] {
        assert!(
            s.page(
                Method::POST,
                &format!("/signing/api/sessions/{}/later", tab.id),
                Some(&tab.cookie),
                None
            )
            .await
            .status
            .is_success()
        );
        assert_eq!(s.look(&c).await.body["step"], step);
    }
    assert_eq!(s.look(&c).await.body["step"], "overview");
    assert_eq!(s.recipients(e).await[0].group.as_ref().unwrap().hold, 2);
    assert_eq!(s.count(e, "hold_taken").await, 2);
    assert_eq!(s.count(e, "hold_released").await, 1);
}
async fn an_idle_hold_lapses() {
    let (s, _, _) = group(false).await;
    let a = s.enter("link", "first").await;
    s.advance(Duration::minutes(20));
    assert_eq!(
        s.enter("link", "second").await.opened.body["state"]["step"],
        "overview"
    );
    assert_eq!(s.look(&a).await.error(), "session_over");
}
async fn a_wrong_code_holds_nothing() {
    let (s, e, _) = group(true).await;
    let a = s.enter("link", "first").await;
    for _ in 0..4 {
        assert_eq!(s.code(&a, "bad").await.error(), "wrong_code");
    }
    assert_eq!(s.code(&a, "bad").await.body["step"], "locked");
    let lock = s
        .trail(e)
        .await
        .into_iter()
        .find(|r| r.action == "recipient_locked")
        .unwrap();
    assert!(matches!(lock.actor,signxline_core::audit::Actor::Recipient{name,..} if name=="Ann"));
    assert_eq!(s.recipients(e).await[0].group.as_ref().unwrap().hold, 0);
}
async fn a_pending_tab_does_not_extend_the_hold() {
    let (s, e, _) = group(true).await;
    let first = s.enter("link", "first").await;
    assert_eq!(s.code(&first, "right").await.body["step"], "overview");
    s.advance(Duration::minutes(15));
    let pending = s.enter("link", "first").await;
    assert_eq!(s.look(&pending).await.body["step"], "access_code");
    s.advance(Duration::minutes(5));
    let second = s.enter("link", "second").await;
    assert_eq!(s.code(&second, "right").await.body["step"], "overview");
    assert_eq!(s.code(&pending, "right").await.body["step"], "held");
    assert_eq!(s.recipients(e).await[0].group.as_ref().unwrap().hold, 2);
}

async fn the_code_ends_after_someone_got_in() {
    let (s, _, _) = group(true).await;
    let a = s.enter("link", "first").await;
    let b = s.enter("link", "second").await;
    let answer = s
        .after_commit(3, s.code(&a, "right"), async {
            assert_eq!(s.code(&b, "right").await.body["step"], "overview");
        })
        .await;
    assert_eq!(answer.body["step"], "held");
    s.advance(Duration::minutes(10));
    assert_eq!(s.look(&a).await.body["step"], "held");
    s.advance(Duration::minutes(11));
    assert_eq!(s.look(&a).await.body["step"], "overview");
}
async fn the_code_ends_after_a_removal() {
    let (s, _, g) = group(true).await;
    let a = s.enter("link", "first").await;
    assert_eq!(
        s.after_commit(3, s.code(&a, "right"), remove(&s, g))
            .await
            .error(),
        "session_over"
    );
}
async fn removed_while_open() {
    let (s, e, g) = group(false).await;
    let a = s.enter("link", "first").await;
    remove(&s, g).await;
    assert_eq!(s.look(&a).await.error(), "session_over");
    assert!(!s.open("link", "first").await.status.is_success());
    let r = answer(&s, e).await;
    assert_eq!(r["name"], "Team");
    assert_eq!(
        r["signingGroupUsers"],
        json!([{"userName":"Bob","email":"bob@example.org"}])
    );
    assert_eq!(s.count(e, "hold_lapsed").await, 1);
    assert_eq!(
        s.enter("link", "second").await.opened.body["state"]["step"],
        "overview"
    );
}
async fn a_change_by_the_sender_ends_it() {
    let (s, e, _) = group(false).await;
    let a = s.enter("link", "first").await;
    s.set_first(e, |r| {
        r.access_code_hash = Some(signxline_core::Secret("changed".into()))
    })
    .await;
    assert_eq!(s.look(&a).await.error(), "session_over");
}

async fn call(s: &Signing, b: &Browser, path: &str, body: Option<Value>) -> Answer {
    s.page(
        if body.is_some() {
            Method::POST
        } else {
            Method::GET
        },
        &format!("/signing/api/sessions/{}{path}", b.id),
        Some(&b.cookie),
        body.as_ref(),
    )
    .await
}
fn png(alpha: u8) -> Vec<u8> {
    let mut bytes = Vec::new();
    {
        let mut e = png::Encoder::new(&mut bytes, 1, 1);
        e.set_color(png::ColorType::Rgba);
        e.write_header()
            .unwrap()
            .write_image_data(&[10, 20, 30, alpha])
            .unwrap();
    }
    bytes
}
async fn upload(s: &Signing, b: &Browser, which: &str, bytes: Vec<u8>) -> Answer {
    s.request(
        axum::http::Request::post(format!(
            "/signing/api/sessions/{}/signatures/{which}?method=drawn",
            b.id
        ))
        .header("host", common::HOST)
        .header("origin", common::URL)
        .header("cookie", &b.cookie)
        .header("x-signxline-signing", "1")
        .header("content-type", "image/png")
        .body(axum::body::Body::from(bytes))
        .unwrap(),
    )
    .await
}

async fn fields(s: &Signing, b: &Browser) -> Value {
    assert_eq!(
        call(s, b, "/continue", Some(json!({}))).await.body["step"],
        "fields"
    );
    call(s, b, "/content", None).await.body
}

async fn prepared(route: &str) {
    let (s, e, _) = group(false).await;
    if route == "disclosure" {
        s.disclosure(json!({"esignText":"Read me"})).await;
    }
    let a = s.enter("link", "first").await;
    let c = match route {
        "disclosure" => call(&s, &a, "/disclosure", None).await.body,
        "continue" => Value::Null,
        _ => fields(&s, &a).await,
    };
    let request = async {
        match route {
            "image" => call(&s, &a, "/documents/1/pages/1/image?width=480", None).await,
            "text" => call(&s, &a, "/documents/1/pages/1/text", None).await,
            "content" => call(&s, &a, "/content", None).await,
            "signature" => upload(&s, &a, "signature", png(200)).await,
            "value" => {
                s.page(
                    Method::PUT,
                    &format!(
                        "/signing/api/sessions/{}/values/{}",
                        a.id,
                        c["fields"][0]["id"].as_str().unwrap()
                    ),
                    Some(&a.cookie),
                    Some(&json!({"seq":1,"value":"old"})),
                )
                .await
            }
            "finish" => {
                call(
                    &s,
                    &a,
                    "/finish",
                    Some(json!({"revision":c["revision"],"values":{}})),
                )
                .await
            }
            "decline" => call(&s, &a, "/decline", Some(json!({"reason":"no"}))).await,
            "disclosure" => call(&s, &a, "/disclosure", Some(json!({"hash":c["hash"]}))).await,
            _ => call(&s, &a, &format!("/{route}"), Some(json!({}))).await,
        }
    };
    // The disclosure read is the last transaction of extraction. For text,
    // also let the page list through before the separate text read.
    let answer = after_read(&s, usize::from(route == "text"), request, async {
        s.advance(Duration::minutes(21));
        s.enter("link", "second").await;
        // Back at preparation time, only the hold number rules out the old request.
        s.advance(Duration::minutes(-21));
    })
    .await;
    assert_eq!(answer.error(), "session_over", "{route}: {answer:?}");
    let row = s.recipients(e).await.remove(0);
    assert_eq!(row.group.as_ref().unwrap().hold, 2);
    assert!(row.disclosure.is_none() && row.signed_hash.is_none() && row.decline_reason.is_none());
}
async fn after_read(
    s: &Signing,
    skip: usize,
    request: impl Future<Output = Answer>,
    meanwhile: impl Future<Output = ()>,
) -> Answer {
    let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let read = gate.clone();
    s.env.faults.set_after_rollback(skip, async move {
        read.wait().await;
        read.wait().await;
    });
    tokio::pin!(request);
    tokio::select! {
        answer = &mut request => panic!("missing read: {answer:?}"),
        _ = gate.wait() => {}
    }
    meanwhile.await;
    gate.wait().await;
    request.await
}

async fn prepared_image() {
    prepared("image").await
}
async fn prepared_text() {
    prepared("text").await
}
async fn prepared_content() {
    prepared("content").await
}
async fn prepared_disclosure() {
    prepared("disclosure").await
}
async fn prepared_continue() {
    prepared("continue").await
}
async fn prepared_signature() {
    prepared("signature").await
}
async fn prepared_value() {
    prepared("value").await
}
async fn prepared_finish() {
    prepared("finish").await
}
async fn prepared_decline() {
    prepared("decline").await
}
async fn prepared_later() {
    prepared("later").await
}

async fn simultaneous_members() {
    let (s, _, _) = group(false).await;
    let gate = tokio::sync::Barrier::new(2);
    let open = async |token: &str| {
        gate.wait().await;
        s.enter("link", token).await.opened.body["state"]["step"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let (a, b) = tokio::join!(open("first"), open("second"));
    let mut steps = [a, b];
    steps.sort();
    assert_eq!(steps, ["held", "overview"]);
}

async fn finished_for_everyone() {
    let (s, e, g) = group(false).await;
    let a = s.enter("link", "first").await;
    let c = fields(&s, &a).await;
    let tab = s.enter("link", "first").await;
    let r = call(
        &s,
        &a,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(r.body["step"], "done", "{r:?}");
    assert_eq!(s.look(&tab).await.error(), "session_over");
    assert_eq!(
        s.open("link", "second").await.body["state"],
        json!({"step":"done","idleSeconds":1200})
    );
    assert_eq!(s.recipients(e).await[0].person().name, g.members[0].name);
}

#[tokio::test]
async fn removal_against_finish() {
    on_postgres(race(false)).await
}
#[tokio::test]
async fn finish_against_removal() {
    on_postgres(race(true)).await
}

#[tokio::test]
async fn decline_during_directory_change() {
    on_postgres(directory_change(true)).await
}
#[tokio::test]
async fn next_turn_during_directory_change() {
    on_postgres(directory_change(false)).await
}

async fn directory_change(decline: bool) {
    use sqlx::Connection;
    let (s, _, g) = routed_group(false, false, !decline).await;
    let second = if g.members[0].id.0 > g.members[1].id.0 {
        "first"
    } else {
        "second"
    };
    let b = s.enter("link", second).await;
    let c = fields(&s, &b).await;
    let (path, data) = if decline {
        ("/decline", json!({"reason":"no"}))
    } else {
        ("/finish", json!({"revision":c["revision"],"values":{}}))
    };
    let mut db = sqlx::PgConnection::connect(&common::rest::POSTGRES.with(Clone::clone))
        .await
        .unwrap();
    let f = &s.env.faults;
    f.pause_at.lock().unwrap().push("mail_members");
    let gate = tokio::sync::Barrier::new(2);
    let directory = async {
        f.reached.notified().await;
        let mut tx = db.begin().await.unwrap();
        // Take the directory locks in ID order, stopping before the signer.
        let mut members = g.members;
        members.sort_by_key(|m| m.id.0);
        for (i, m) in members.iter().enumerate() {
            sqlx::query("SELECT id FROM signing_group_member WHERE id=$1 FOR UPDATE")
                .bind(m.id.0.to_string())
                .fetch_one(&mut *tx)
                .await
                .unwrap();
            if i == 0 {
                gate.wait().await;
            }
        }
        members[0].name = "Renamed".into();
        sqlx::query("UPDATE signing_group_member SET details=$1 WHERE id=$2")
            .bind(sqlx::types::Json(&members[0]))
            .bind(members[0].id.0.to_string())
            .execute(&mut *tx)
            .await
            .unwrap();
        tx.commit().await.unwrap();
    };
    let release = async {
        gate.wait().await;
        f.release.notify_one();
    };
    let (answer, _, _) = tokio::join!(call(&s, &b, path, Some(data)), directory, release);
    assert_eq!(
        answer.body["step"],
        if decline { "declined" } else { "done" }
    );
}

async fn race(finish_first: bool) {
    let (s, e, mut g) = group(false).await;
    let a = s.enter("link", "first").await;
    let c = fields(&s, &a).await;
    let finish = call(
        &s,
        &a,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    );
    let f = &s.env.faults;
    let gate = tokio::sync::Barrier::new(2);
    g.members.remove(0);
    let removal = async {
        let mut tx = s.env.store.begin().await.unwrap();
        let lock = tx.change_rights(s.env.a.id).await.unwrap();
        gate.wait().await;
        tx.save_signing_group(&lock, &g).await.unwrap().unwrap();
        if !finish_first {
            gate.wait().await;
            f.reached.notified().await;
        }
        tx.commit().await.unwrap();
    };
    let result = if finish_first {
        // The finish already has the member FOR SHARE when it clears the draft.
        f.pause_at.lock().unwrap().push("delete_signing_values");
        let release = async {
            f.reached.notified().await;
            gate.wait().await;
            f.release.notify_one();
        };
        tokio::join!(finish, removal, release).0
    } else {
        // Keep the removal open until the prepared finish reaches its own check.
        let finish = after_read(&s, 0, finish, async {
            gate.wait().await;
            gate.wait().await;
            f.pause_at.lock().unwrap().push("granted_session");
        });
        tokio::join!(finish, async {
            removal.await;
            f.release.notify_one();
        })
        .0
    };
    if finish_first {
        assert_eq!(result.body["step"], "done");
    } else {
        assert_eq!(result.error(), "session_over");
    }
    assert_eq!(s.recipients(e).await[0].signed_hash.is_some(), finish_first);
}

async fn certified_delivery() {
    let (s, e, g) = make_group(false, true).await;
    let a = s.enter("link", "first").await;
    let tab = s.enter("link", "first").await;
    assert_eq!(
        call(&s, &a, "/continue", Some(json!({}))).await.body["step"],
        "read_only"
    );
    assert_eq!(s.look(&tab).await.error(), "session_over");
    assert_eq!(s.look(&a).await.body["step"], "read_only");
    assert_eq!(s.open("link", "second").await.body["state"]["step"], "done");
    assert_eq!(s.recipients(e).await[0].person().name, g.members[0].name);
    remove(&s, g).await;
    assert_eq!(s.look(&a).await.error(), "session_over");
}
async fn declined_for_everyone() {
    let (s, e, g) = group(false).await;
    let a = s.enter("link", "first").await;
    let tab = s.enter("link", "first").await;
    let waiting = s.enter("link", "second").await;
    assert_eq!(
        call(&s, &a, "/decline", Some(json!({"reason":"no"})))
            .await
            .body["step"],
        "declined"
    );
    assert_eq!(s.look(&tab).await.error(), "session_over");
    assert_eq!(s.look(&waiting).await.error(), "session_over");
    remove(&s, g.clone()).await;
    let r = answer(&s, e).await;
    assert_eq!(r["name"], "Ann");
    assert_eq!(r["signingGroupUsers"].as_array().unwrap().len(), 2);
    assert_eq!(s.open("link", "second").await.body["state"]["step"], "done");
    assert_eq!(s.recipients(e).await[0].person().name, g.members[0].name);
}

/// `how` the next member gets in: they `open` the link, `retry` or give the
/// `code`.
async fn takeover_deletes_images(how: &str) {
    let code = how == "code";
    let (s, _, _) = group(code).await;
    let enter = async |token: &str| {
        let b = s.enter("link", token).await;
        if code {
            s.code(&b, "right").await;
        }
        b
    };
    let a = enter("first").await;
    fields(&s, &a).await;
    let before = s.env.blob_count();
    let waiting = if how == "retry" {
        Some(enter("second").await)
    } else {
        None
    };
    assert!(
        upload(&s, &a, "signature", png(9))
            .await
            .status
            .is_success()
    );
    assert_eq!(s.env.blob_count(), before + 1);
    assert!(
        call(&s, &a, "/later", Some(json!({})))
            .await
            .status
            .is_success()
    );
    assert_eq!(s.env.blob_count(), before + 1);
    let b = match waiting {
        Some(b) => b,
        None => enter("second").await,
    };
    assert_eq!(s.look(&b).await.body["step"], "fields");
    assert_eq!(s.env.blob_count(), before);
}
async fn opening_deletes_the_formers_images() {
    takeover_deletes_images("open").await;
}
async fn retrying_deletes_the_formers_images() {
    takeover_deletes_images("retry").await;
}
async fn the_code_deletes_the_formers_images() {
    takeover_deletes_images("code").await;
}

async fn answer(s: &Signing, e: EnvelopeId) -> Value {
    s.rest(
        Method::GET,
        &format!("/envelopes/{e}/recipients"),
        &Value::Null,
    )
    .await["signers"][0]
        .clone()
}
async fn answers_before_during_after() {
    let (s, e, g) = group(false).await;
    let before = answer(&s, e).await;
    assert_eq!(before["name"], "Team");
    assert_eq!(before["email"], "");
    assert_eq!(before["signingGroupId"], g.id.0.to_string());
    assert_eq!(
        before["signingGroupUsers"],
        json!([{"userName":"Ann","email":"ann@example.org"},{"userName":"Bob","email":"bob@example.org"}])
    );
    let a = s.enter("link", "first").await;
    assert_eq!(answer(&s, e).await["email"], "ann@example.org");
    call(&s, &a, "/later", Some(json!({}))).await;
    assert_eq!(answer(&s, e).await["name"], "Team");
    s.enter("link", "first").await;
    s.advance(Duration::minutes(21));
    assert_eq!(answer(&s, e).await["email"], "");
    assert_eq!(s.count(e, "hold_lapsed").await, 1);
    let b = s.enter("link", "second").await;
    let c = fields(&s, &b).await;
    call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    s.advance(Duration::minutes(21));
    assert_eq!(answer(&s, e).await["name"], "Bob");
}
async fn listed(s: &Signing) -> Value {
    s.rest(
        Method::GET,
        "/envelopes?from_date=2000-01-01&include=recipients",
        &Value::Null,
    )
    .await["envelopes"][0]["recipients"]["signers"][0]
        .clone()
}
// The envelope list reads without the write lock, and takes it only for a
// hold that may change (#118): an idle one still lapses there.
async fn the_list_lets_an_idle_hold_lapse() {
    let (s, e, _) = group(false).await;
    s.enter("link", "first").await;
    assert_eq!(listed(&s).await["email"], "ann@example.org");
    assert_eq!(s.count(e, "hold_lapsed").await, 0);
    s.advance(Duration::minutes(21));
    assert_eq!(listed(&s).await["email"], "");
    assert_eq!(s.count(e, "hold_lapsed").await, 1);
}
async fn disabled_next_turn() {
    let (s, e, _) = routed_group(false, false, true).await;
    s.env
        .set_settings(&json!({"allowSigningGroups":"false"}))
        .await;
    let a = s.enter("link", "first").await;
    let c = fields(&s, &a).await;
    let done = call(
        &s,
        &a,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(done.body["step"], "done", "{}", done.body);
    assert_eq!(
        s.recipients(e).await[1].status,
        signxline_core::envelope::RecipientStatus::Sent
    );
}
async fn rename_first(s: &Signing, g: &mut signxline_store::SigningGroup, name: &str) {
    g.members[0].name = name.into();
    let mut tx = s.env.store.begin().await.unwrap();
    let lock = tx.change_rights(s.env.a.id).await.unwrap();
    tx.save_signing_group(&lock, g).await.unwrap().unwrap();
    tx.commit().await.unwrap();
}
// Every transaction of the decline starts under a new name. The one that
// declines decides, for the answer as for the trail.
async fn renamed_decline() {
    let (s, e, mut g) = group(false).await;
    let a = s.enter("link", "first").await;
    let faults = &s.env.faults;
    let pause = || faults.pause_at.lock().unwrap().push("begin");
    let body = json!({"reason":"no"});
    let mut names = 0;
    pause();
    {
        let mut call = std::pin::pin!(call(&s, &a, "/decline", Some(body)));
        loop {
            tokio::select! {
                _ = &mut call => break,
                () = faults.reached.notified() => {
                    names += 1;
                    rename_first(&s, &mut g, &format!("Anne {names}")).await;
                    pause();
                    faults.release.notify_one();
                }
            }
        }
    }
    faults.pause_at.lock().unwrap().clear();
    assert!(names > 1);
    let name = answer(&s, e).await["name"].clone();
    assert!(name.as_str().unwrap().starts_with("Anne "), "{name}");
    let trail = s.trail(e).await;
    let declined = trail.iter().find(|r| r.action == "declined").unwrap();
    assert!(
        matches!(&declined.actor, signxline_core::audit::Actor::Recipient { name: n, .. } if *n == name),
        "{:?} {name}",
        declined.actor
    );
}
async fn renamed_return() {
    renamed(true).await
}
async fn renamed_open() {
    renamed(false).await
}
async fn renamed(leave: bool) {
    let (s, e, mut g) = group(false).await;
    let mut a = s.enter("link", "first").await;
    if leave {
        call(&s, &a, "/later", Some(json!({}))).await;
    }
    rename_first(&s, &mut g, "Anne").await;
    if leave {
        a = s.enter("link", "first").await;
    }
    assert_eq!(answer(&s, e).await["name"], "Anne");
    let c = fields(&s, &a).await;
    call(
        &s,
        &a,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(answer(&s, e).await["name"], "Anne");
    assert!(s.trail(e).await.iter().any(|r| r.action == "completed"
        && matches!(&r.actor,signxline_core::audit::Actor::Recipient{name,..} if name=="Anne")));
}
async fn the_trail_names_who_came() {
    use signxline_core::audit::Actor;
    let (s, e, _) = group(false).await;
    let a = s.enter("link", "first").await;
    let b = s.enter("link", "second").await;
    call(&s, &a, "/later", Some(json!({}))).await;
    s.look(&b).await;
    let c = fields(&s, &b).await;
    call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    let trail = s.trail(e).await;
    assert!(
        trail
            .iter()
            .any(|r| r.details.values().any(|v| v == "Team"))
    );
    let actors = |action: &str| {
        trail
            .iter()
            .filter_map(|r| match &r.actor {
                Actor::Recipient { name, .. } if r.action == action => Some(name.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(actors("link_opened"), ["Ann", "Bob"]);
    assert_eq!(actors("hold_taken"), ["Ann", "Bob"]);
    assert_eq!(actors("hold_released"), ["Ann"]);
    assert_eq!(actors("completed"), ["Bob"]);
}
async fn connect_says_the_same() {
    let (s, e, _) = group(false).await;
    let hook = json!({
        "configurationType":"custom",
        "name":"groups",
        "urlToPublishTo":"https://hook.example/in",
        "allowEnvelopePublish":"true",
        "allUsers":"true",
        "events":["recipient-completed"],
        "eventData":{"version":"restv2.1","includeData":["recipients"]}
    });
    s.rest(Method::POST, "/connect", &hook).await;
    let b = s.enter("link", "second").await;
    let c = fields(&s, &b).await;
    call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    let got = answer(&s, e).await;
    let job = s
        .env
        .store
        .claim_jobs(
            "w",
            &[signxline_store::CONNECT_DELIVER_KIND],
            1,
            std::time::Duration::from_secs(60),
        )
        .await
        .unwrap()
        .remove(0);
    let mut tx = s.env.store.begin().await.unwrap();
    let id = job.payload["deliveryId"].as_str().unwrap().parse().unwrap();
    let d = tx.get_delivery(s.env.a.id, id).await.unwrap().unwrap();
    let v = tx
        .get_connect_snapshot(s.env.a.id, d.snapshot_id.unwrap())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v["recipients"]["signers"][0], got);
    assert!(got["signingGroupUsers"].is_array());
}
