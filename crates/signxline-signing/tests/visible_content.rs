mod common;
#[path = "common/visible.rs"]
mod visible;
use common::rest::{on_both_databases, on_postgres};
use visible::setup;
on_both_databases! {public_draft,overview_is_filtered,revision_matches_finish,cache_is_scoped,foreign_value,missing_pair,ended_session,session_scope,signed_projection,}
use axum::http::{Method, StatusCode};
use common::{Answer, Browser, Signing};
use serde_json::{Value, json};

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
async fn save(s: &Signing, b: &Browser, f: &str, seq: u64, v: &str) -> Answer {
    s.page(
        Method::PUT,
        &format!("/signing/api/sessions/{}/values/{f}", b.id),
        Some(&b.cookie),
        Some(&json!({"seq":seq,"value":v})),
    )
    .await
}
async fn fields(s: &Signing, b: &Browser) -> Value {
    let res = call(s, b, "/continue", Some(json!({}))).await;
    assert_eq!(res.body["step"], "fields", "{res:?}");
    call(s, b, "/content", None).await.body
}
async fn overview_is_filtered() {
    let (s, b, _) = setup().await;
    let docs = &b.opened.body["state"]["envelope"]["documents"];
    assert_eq!(docs[0]["pages"], 1);
    assert_eq!(docs.as_array().unwrap().len(), 1);
    let c = fields(&s, &b).await;
    for v in [c, s.look(&b).await.body] {
        assert!(!v.to_string().contains("doc2.pdf"));
    }
}
async fn revision_matches_finish() {
    let (s, b, _) = setup().await;
    let c = fields(&s, &b).await;
    assert_eq!(c["documents"].as_array().unwrap().len(), 1);
    let f = c["fields"][0]["id"].as_str().unwrap();
    assert!(save(&s, &b, f, 1, "yes").await.status.is_success());
    let res = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(f):"yes"}})),
    )
    .await;
    assert_eq!(res.body["step"], "done", "{res:?}");
    assert!(!res.body.to_string().contains("doc2.pdf"));
}
async fn cache_is_scoped() {
    let (s, b, id) = setup().await;
    fields(&s, &b).await;
    assert!(
        signxline_api::pages::page_image_of(
            &s.env.api,
            &s.env.a,
            signxline_api::pages::PageScope::full_account_view(id),
            2,
            1,
            480
        )
        .await
        .is_ok()
    );
    let grant = s.grant(&b).await;
    assert!(
        signxline_api::pages::document_text(
            &s.env.api,
            &s.env.a,
            signxline_api::pages::PageScope::full_account_view(id),
            2,
            1
        )
        .await
        .is_ok()
    );
    assert!(
        signxline_api::pages::document_text(&s.env.api, &s.env.a, grant, 2, 1)
            .await
            .is_err()
    );
    assert!(
        signxline_api::pages::page_image_of(&s.env.api, &s.env.a, grant, 2, 1, 480)
            .await
            .is_err()
    );
    for path in ["text", "image?width=480"] {
        let get = |d| format!("/documents/{d}/pages/1/{path}");
        let hidden = call(&s, &b, &get(2), None).await;
        let absent = call(&s, &b, &get(3), None).await;
        assert_eq!(hidden.status, StatusCode::NOT_FOUND);
        assert_eq!((hidden.status, hidden.body), (absent.status, absent.body));
        assert_eq!(hidden.headers["cache-control"], "private, no-store");
    }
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
async fn missing_pair() {
    let (s, _) = visible::fixture(false, true).await;
    let b = s.enter("link", &s.invitation().await).await;
    let c = fields(&s, &b).await;
    assert_eq!(c["fields"].as_array().unwrap().len(), 1);
    let res = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{}})),
    )
    .await;
    assert_eq!(res.status, 409, "{res:?}");
}
async fn ended_session() {
    use signxline_api::pages::*;
    let (s, b, _) = setup().await;
    fields(&s, &b).await;
    let g = s.grant(&b).await;
    let e = &s.env;
    assert!(page_image_of(&e.api, &e.a, g, 1, 1, 480).await.is_ok());
    assert_eq!(
        call(&s, &b, "/later", Some(json!({}))).await.body["step"],
        "later"
    );
    assert!(page_image_of(&e.api, &e.a, g, 1, 1, 480).await.is_err());
    assert!(page_list_of(&e.api, &e.a, g, 1).await.is_err());
    assert!(document_text(&e.api, &e.a, g, 1, 1).await.is_err());
}
async fn session_scope() {
    use signxline_api::{visibility::Audience, write::*};
    let (s, id) = visible::fixture(true, false).await;
    let b = s
        .enter("link", &common::token_in(&s.mails().await[0]))
        .await;
    let g = s.grant(&b).await;
    let e = &s.env;
    let w = Writer::recipient(
        e.a.clone(),
        e.read_envelope(id).await.sender_user_id,
        g,
        signxline_store::Person {
            name: "Signer",
            email: "",
        },
    );
    let SignerView::Envelope(f) = Fresh::load_for_signer(&Target::new(&e.api, &w, id, None))
        .await
        .unwrap()
    else {
        panic!()
    };
    let other = f
        .recipients
        .iter()
        .find(|r| r.recipient_id_guid != g.at.guid)
        .unwrap();
    assert!(
        f.visible_documents(Audience::Recipient(
            other.recipient_id_guid,
            other.auth_version
        ))
        .is_empty()
    );
    assert_eq!(
        f.working_hashes.keys().copied().collect::<Vec<_>>(),
        vec![g.at.recipient]
    );
}
async fn foreign_value() {
    let (s, _) = visible::fixture(true, false).await;
    let m = s.mails().await;
    let b = s.enter("link", &common::token_in(&m[0])).await;
    let other = s.enter("link", &common::token_in(&m[1])).await;
    let c = fields(&s, &b).await;
    let foreign = fields(&s, &other).await;
    let image = upload(&s, &other, "signature", png(87)).await.body["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let absent = uuid::Uuid::new_v4().to_string();
    let get = |id: &str| format!("/signatures/{id}");
    let a = call(&s, &b, &get(&image), None).await;
    let z = call(&s, &b, &get(&absent), None).await;
    assert_eq!(a.status, 404);
    assert_eq!((a.status, a.body), (z.status, z.body));
    let mine = c["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "signHere")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let value = json!({"adopted":image});
    assert_eq!(
        s.page(
            Method::PUT,
            &format!("/signing/api/sessions/{}/values/{mine}", b.id),
            Some(&b.cookie),
            Some(&json!({"seq":1,"value":value}))
        )
        .await
        .error(),
        "invalid_value"
    );
    assert!(
        !call(
            &s,
            &b,
            "/finish",
            Some(json!({"revision":c["revision"],"values":{(mine):value}}))
        )
        .await
        .status
        .is_success()
    );
    for id in [foreign["fields"][0]["id"].as_str().unwrap(), &image] {
        assert_eq!(save(&s, &b, id, 1, "no").await.error(), "invalid_value");
        assert!(
            !call(
                &s,
                &b,
                "/finish",
                Some(json!({"revision":c["revision"],"values":{(id):"no"}}))
            )
            .await
            .status
            .is_success()
        );
    }
}
async fn signed_projection() {
    let (s, id) = visible::fixture(true, false).await;
    let b = s.enter("view", &s.view(id, &[]).await).await;
    let c = fields(&s, &b).await;
    let f = c["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "signHere")
        .unwrap()["id"]
        .as_str()
        .unwrap();
    let image = upload(&s, &b, "signature", png(87)).await.body["id"].clone();
    assert!(image.is_string());
    let done = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(f):{"adopted":image}}})),
    )
    .await;
    assert!(done.status.is_success(), "{done:?}");
    let read = s.enter("view", &s.view(id, &[]).await).await;
    let state = s.look(&read).await.body;
    assert_eq!(state["step"], "read_only");
    assert_eq!(
        state["envelope"]["documents"],
        json!([{"id":1,"name":"doc1.pdf"}])
    );
    let after = call(&s, &read, "/content", None).await.body;
    assert_eq!(after["documents"], c["documents"]);
    assert_eq!(after["documents"][0]["pages"].as_array().unwrap().len(), 1);
    assert_eq!(after["adopted"], json!({"signature":image}));
    let ids = |v: &Value| {
        v["fields"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["id"].clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&after), ids(&c));
    assert_eq!(ids(&after).len(), 2);
}

async fn public_draft() {
    use common::rest::{REST_HOST, account_path};
    let (s, b, id) = setup().await;
    let path = format!("/envelopes/{id}");
    let c = fields(&s, &b).await;
    assert_eq!(c["documents"].as_array().unwrap().len(), 1);
    let f = c["fields"][0]["id"].as_str().unwrap();
    assert!(save(&s, &b, f, 1, "yes").await.status.is_success());
    let done = call(
        &s,
        &b,
        "/finish",
        Some(json!({"revision":c["revision"],"values":{(f):"yes"}})),
    )
    .await;
    assert_eq!(done.body["step"], "done", "{done:?}");
    assert_ne!(done.body["ownCopy"], true);
    let url = account_path(s.env.a.id, &format!("{path}/documents/1"));
    let (status, _, data) = s
        .env
        .send(REST_HOST, Method::GET, &url, Some(&s.token), None)
        .await;
    assert_eq!(status, 200);
    assert!(data.starts_with(b"%PDF"));
}
