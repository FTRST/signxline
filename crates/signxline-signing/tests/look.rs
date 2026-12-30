mod common;
use axum::http::Method;
use common::rest::{on_both_databases, on_postgres};
use common::{signer, signing};
use serde_json::json;
on_both_databases! {
    blank_brand_company, mail_prefers_the_email_logo,
    only_a_lock_redirects,
    the_logo_needs_the_session,
    before_the_code_only_the_look,
    return_url_wins,
    completion,
    a_mail_goes_without_a_lost_logo,
    decline,
}

async fn branded() -> common::Signing {
    let s = signing().await;
    let brand = json!({
        "brandName":"Test", "brandCompany":"<Farm>",
        "isOverridingCompanyName":true, "isSigningDefault":true,
        "landingPages":[
            {"name":"Authentication Failure","value":"https://farm.example/locked"},
            {"name":"Session Timeout","value":"https://farm.example/time"},
            {"name":"Finish Later","value":"https://farm.example/later"},
            {"name":"Signing Completed","value":"https://farm.example/done"},
            {"name":"Decline","value":"https://farm.example/decline"}
        ],
        "links":[{"linkType":"aboutDocusign","showLink":true,
            "linkText":"About","urlOrMailTo":"https://farm.example/about"}]
    });
    s.rest(Method::POST, "/brands", &brand).await;
    s
}
async fn before_the_code_only_the_look() {
    let s = branded().await;
    let mut r = signer(1, 1);
    r["accessCode"] = "right".into();
    s.sent(vec![r]).await;
    let b = s.enter("link", &s.invitation().await).await;
    let state = &b.opened.body["state"];
    assert_eq!(state["brand"]["name"], "<Farm>");
    assert!(!state.to_string().contains("farm.example"));
    let state = s.code(&b, "right").await.body;
    assert_eq!(state["timeoutPage"], "https://farm.example/time");
    assert_eq!(state["brand"]["links"]["aboutDocusign"]["text"], "About");
    assert!(!state.to_string().contains("/later"));
    let later = s
        .page(
            Method::POST,
            &format!("/signing/api/sessions/{}/later", b.id),
            Some(&b.cookie),
            None,
        )
        .await;
    assert_eq!(later.body["redirect"], "https://farm.example/later");
}
async fn return_url_wins() {
    let s = branded().await;
    let id = s.sent(vec![signer(1, 1)]).await;
    let b = s.enter("view", &s.view(id, &[]).await).await;
    assert!(b.opened.body["state"]["timeoutPage"].is_null());
    let later = s
        .page(
            Method::POST,
            &format!("/signing/api/sessions/{}/later", b.id),
            Some(&b.cookie),
            None,
        )
        .await;
    assert_eq!(
        later.body["redirect"],
        "https://app.example/back?s=1&event=cancel"
    );
}

const GIF: &[u8] = b"GIF89a\x01\0\x01\0\0\0\0";
async fn upload(s: &common::Signing, slot: &str, bytes: &[u8]) {
    use common::rest::{REST_HOST, account_path};
    let brands = s.rest(Method::GET, "/brands", &json!(null)).await;
    let id = brands["brands"][0]["brandId"].as_str().unwrap();
    let path = account_path(s.env.a.id, &format!("/brands/{id}/logos/{slot}"));
    let (status, _, _) = s
        .env
        .send_bytes(
            REST_HOST,
            Method::PUT,
            &path,
            Some(&s.token),
            Some(("image/gif".into(), bytes.to_vec())),
        )
        .await;
    assert!(status.is_success());
}

async fn blank_brand_company() {
    let s = signing().await;
    s.rest(Method::POST,"/brands",&json!({"brandName":"Test","brandCompany":"   ","isOverridingCompanyName":true,"isSigningDefault":true})).await;
    s.sent(vec![signer(1, 1)]).await;
    let mail = s.mails().await.remove(0);
    assert!(mail.text.contains(&s.env.a.name));
    assert!(mail.html.contains(&s.env.a.name));
}
async fn mail_prefers_the_email_logo() {
    let s = branded().await;
    upload(&s, "primary", GIF).await;
    let email = b"GIF89a\x02\0\x01\0\0\0\0";
    upload(&s, "email", email).await;
    s.sent(vec![signer(1, 1)]).await;
    let mail = s.mails().await.remove(0);
    assert_eq!(mail.logo.unwrap().bytes, email);
    assert!(mail.html.contains("&lt;Farm&gt;"));
    assert!(mail.text.contains("<Farm>"));
}

async fn the_logo_needs_the_session() {
    let s = branded().await;
    upload(&s, "primary", GIF).await;
    let mut r = signer(1, 1);
    r["accessCode"] = "right".into();
    s.sent(vec![r]).await;
    let mail = s.mails().await.remove(0);
    assert_eq!(mail.logo.as_ref().unwrap().bytes, GIF);
    assert!(mail.html.contains("cid:logo"));
    let b = s.enter("link", &common::token_in(&mail)).await;
    assert_eq!(b.opened.body["state"]["brand"]["logo"], true);
    let path = format!("/signing/api/sessions/{}", b.id);
    let image = s
        .page(Method::GET, &format!("{path}/logo"), Some(&b.cookie), None)
        .await;
    assert_eq!(image.headers["content-type"], "image/gif");
    assert_eq!(image.headers["x-content-type-options"], "nosniff");
    for (path, cookie) in [
        (path, None),
        (
            format!("/signing/api/sessions/{}", uuid::Uuid::new_v4()),
            Some(b.cookie.as_str()),
        ),
    ] {
        let logo = s
            .page(Method::GET, &format!("{path}/logo"), cookie, None)
            .await;
        let state = s.page(Method::GET, &path, cookie, None).await;
        assert!(!logo.status.is_success());
        assert_eq!((logo.status, logo.body), (state.status, state.body));
    }
}

async fn only_a_lock_redirects() {
    let s = branded().await;
    let mut r = signer(1, 1);
    r["accessCode"] = "right".into();
    s.sent(vec![r]).await;
    let b = s.enter("link", &s.invitation().await).await;
    for _ in 0..4 {
        assert_eq!(
            s.code(&b, "wrong").await.body,
            json!({"error":"wrong_code"})
        );
    }
    let locked = s.code(&b, "wrong").await.body;
    assert_eq!(locked["redirect"], "https://farm.example/locked");
    assert!(locked["brand"]["links"].is_null());
    assert!(locked["timeoutPage"].is_null());
}

async fn completion() {
    last_page(true).await;
}

async fn decline() {
    last_page(false).await;
}

async fn last_page(finish: bool) {
    let s = branded().await;
    s.sent(vec![signer(1, 1)]).await;
    let b = s.enter("link", &s.invitation().await).await;
    let path = |action: &str| format!("/signing/api/sessions/{}/{action}", b.id);
    let cookie = Some(b.cookie.as_str());
    let (action, body, want) = if finish {
        s.page(Method::POST, &path("continue"), cookie, Some(&json!({})))
            .await;
        let c = s.page(Method::GET, &path("content"), cookie, None).await;
        (
            "finish",
            json!({"revision":c.body["revision"],"values":{}}),
            "https://farm.example/done",
        )
    } else {
        (
            "decline",
            json!({"reason":"No"}),
            "https://farm.example/decline",
        )
    };
    let result = s
        .page(Method::POST, &path(action), cookie, Some(&body))
        .await;
    assert_eq!(result.body["redirect"], want, "{result:?}");
    assert_eq!(result.body["brand"]["name"], "<Farm>");
    if finish {
        assert_eq!(result.body["ownCopy"], true);
    }
}

fn files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let paths = entries.map(|e| e.unwrap().path());
    paths
        .flat_map(|p| if p.is_dir() { files(&p) } else { vec![p] })
        .collect()
}

async fn a_mail_goes_without_a_lost_logo() {
    let s = branded().await;
    upload(&s, "primary", GIF).await;
    let logo = files(&s.env.blob_dir);
    assert_eq!(logo.len(), 1);
    std::fs::remove_file(&logo[0]).unwrap();
    s.sent(vec![signer(1, 1)]).await;
    let mail = s.mails().await.remove(0);
    assert!(mail.logo.is_none());
    assert!(!mail.html.contains("cid:logo"));
    assert!(mail.html.contains("&lt;Farm&gt;"));
}
