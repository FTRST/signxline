mod common;
use axum::http::Method;
use common::{Env, REST_HOST, account_path, env, on_both_databases, on_postgres};
use serde_json::{Value, json};
on_both_databases! {
    examples_29_and_30,
    a_template_brings_its_brand,
    an_unknown_brand_is_named,
    a_draft_changes_its_brand,
    a_deleted_brand_leaves_none,
    composite_brand_order,
    the_published_create_works,
    lists_and_defaults,
    two_admins_change_the_default,
    put_changes_what_it_sends,
    lists_are_replaced_whole,
    names_and_limits,
    bad_colours_and_addresses,
    resource_files_are_refused_by_name,
    a_sender_reads_only,
    brands_of_a_group,
    settings_off_refuse_writes,
    ids_of_another_account,
    xml_and_email_content_are_refused,
    the_content_type_does_not_decide,
    served_with_nosniff,
    the_sweep_keeps_a_logo,
    a_replaced_logo_goes,
    text_that_cant_be_shown_is_refused,
}
async fn call(e: &Env, m: Method, s: &str, v: Value, status: u16) -> Value {
    let op = match (&m, s.starts_with('/')) {
        (&Method::GET, false) => "Brands_GetBrands",
        (&Method::POST, _) => "Brands_PostBrands",
        (&Method::DELETE, false) => "Brands_DeleteBrands",
        (&Method::GET, true) => "Brand_GetBrand",
        (&Method::PUT, _) => "Brand_PutBrand",
        _ => "Brand_DeleteBrand",
    };
    let t = e.token_a(&e.admin_a).await;
    let (got, _, out) = e
        .call(
            op,
            m,
            &account_path(e.a.id, &format!("/brands{s}")),
            Some(&t),
            (!v.is_null()).then_some(&v),
        )
        .await;
    assert_eq!(got.as_u16(), status, "{out}");
    out
}
async fn create(e: &Env, n: &str) -> String {
    let v = call(
        e,
        Method::POST,
        "",
        json!({"brandName":n,"defaultBrandLanguage":"en"}),
        201,
    )
    .await;
    assert_eq!(v["brands"][0]["brandName"], n);
    assert_eq!(v["brands"][0]["defaultBrandLanguage"], "en");
    v["brands"][0]["brandId"].as_str().unwrap().into()
}
async fn the_published_create_works() {
    create(&env().await, "Example").await;
}
async fn list(e: &Env) -> Value {
    call(e, Method::GET, "", Value::Null, 200).await
}
async fn put(e: &Env, id: &str, v: Value) -> Value {
    call(e, Method::PUT, &format!("/{id}"), v, 200).await
}
async fn defaults(e: &Env, id: &str) -> Value {
    put(
        e,
        id,
        json!({"isSigningDefault":"true","isSendingDefault":"true"}),
    )
    .await
}
async fn lists_and_defaults() {
    let e = env().await;
    let a = create(&e, "A").await;
    let b = create(&e, "B").await;
    defaults(&e, &a).await;
    defaults(&e, &b).await;
    put(&e, &b, json!({"isSendingDefault":"false"})).await;
    let v = list(&e).await;
    assert_eq!(v["recipientBrandIdDefault"], b);
    assert_ne!(v["senderBrandIdDefault"], b);
    call(
        &e,
        Method::DELETE,
        "",
        json!({"brands":[{"brandId":a},{"brandId":b}]}),
        200,
    )
    .await;
    let v = list(&e).await;
    assert_eq!(v["brands"], json!([]));
    assert_ne!(v["recipientBrandIdDefault"], b);
}
async fn two_admins_change_the_default() {
    let e = env().await;
    let a = create(&e, "A").await;
    let b = create(&e, "B").await;
    let other = e.add_user("Other", "other@example.org").await;
    e.add_member(other.id, e.a.id, signxline_core::rights::Builtin::Admin)
        .await;
    let t = e.token_a(&other).await;
    let second = async {
        let (s, _, v) = e
            .call(
                "Brand_PutBrand",
                Method::PUT,
                &account_path(e.a.id, &format!("/brands/{b}")),
                Some(&t),
                Some(&json!({"isSigningDefault":true,"isSendingDefault":true})),
            )
            .await;
        assert_eq!(s, 200, "{v}");
    };
    tokio::join!(defaults(&e, &a), second);
    let v = list(&e).await;
    assert_eq!(v["recipientBrandIdDefault"], v["senderBrandIdDefault"]);
    assert_eq!(
        v["brands"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["isSigningDefault"] == true)
            .count(),
        1
    );
}
async fn put_changes_what_it_sends() {
    let e = env().await;
    let id = create(&e, "A").await;
    put(
        &e,
        &id,
        json!({"brandCompany":format!("{}Acme  "," ".repeat(100))}),
    )
    .await;
    let v = put(&e, &id, json!({"brandName":"B"})).await;
    assert_eq!(v["brandCompany"], "Acme");
    assert_eq!(v["brandName"], "B");
    assert_eq!(
        put(&e, &id, json!({"brandCompany":"   "})).await["brandCompany"],
        ""
    );
}
async fn lists_are_replaced_whole() {
    let e = env().await;
    let id = create(&e, "A").await;
    put(&e,&id,json!({"brandLanguages":["en","fr"],"landingPages":[{"name":"finish LATER","value":"https://example.org/"}]})).await;
    let v = put(&e, &id, json!({"brandLanguages":["de"]})).await;
    assert_eq!(v["brandLanguages"], json!(["de"]));
    assert!(v.get("landingPages").is_none());
    let v = call(
        &e,
        Method::GET,
        "?include_external_references=true",
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        v["brands"][0]["landingPages"][0]["value"],
        "https://example.org/"
    );
}
async fn names_and_limits() {
    let e = env().await;
    create(&e, "A").await;
    for n in ["", "a", &"x".repeat(101)] {
        call(&e, Method::POST, "", json!({"brandName":n}), 400).await;
    }
    for i in 1..100 {
        create(&e, &i.to_string()).await;
    }
    call(&e, Method::POST, "", json!({"brandName":"extra"}), 400).await;
}
async fn bad_colours_and_addresses() {
    let e = env().await;
    let id = create(&e, "A").await;
    for s in ["javascript:x", "http://example.org", "data:text/html,x"] {
        for v in [
            json!({"landingPages":[{"name":"Decline","value":s}]}),
            json!({"links":[{"linkType":"closeButton","urlOrMailTo":s}]}),
            json!({"colors":[{"name":"headerText","value":s}]}),
        ] {
            call(&e, Method::PUT, &format!("/{id}"), v, 400).await;
        }
    }
}
async fn resource_files_are_refused_by_name() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    for (op, p) in [
        (
            "BrandResources_GetBrandResourcesList",
            "/brands/x/resources",
        ),
        ("BrandExport_GetBrandExportFile", "/brands/x/file"),
    ] {
        let (_, _, v) = e
            .call(op, Method::GET, &account_path(e.a.id, p), Some(&t), None)
            .await;
        assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE");
        assert!(v.to_string().contains(op));
    }
}
async fn a_sender_reads_only() {
    let e = env().await;
    let t = e.token_a(&e.sender_a).await;
    for (m, s) in [(Method::GET, 200), (Method::POST, 403)] {
        let (got, _, _) = e
            .send_bytes(
                REST_HOST,
                m,
                &account_path(e.a.id, "/brands"),
                Some(&t),
                None,
            )
            .await;
        assert_eq!(got, s);
    }
}
async fn settings_off_refuse_writes() {
    let e = env().await;
    let t = e.token_a(&e.admin_a).await;
    let (s, _, v) = e
        .call(
            "Settings_PutSettings",
            Method::PUT,
            &account_path(e.a.id, "/settings"),
            Some(&t),
            Some(&json!({"canSelfBrandSign":"false","canSelfBrandSend":"false"})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    call(&e, Method::POST, "", json!({"brandName":"A"}), 403).await;
    list(&e).await;
}
async fn ids_of_another_account() {
    let e = env().await;
    let id = create(&e, "A").await;
    e.add_member(e.admin_a.id, e.b.id, signxline_core::rights::Builtin::Admin)
        .await;
    let t = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    let (status, _, body) = e
        .call(
            "Envelopes_PostEnvelopes",
            Method::POST,
            &account_path(e.b.id, "/envelopes"),
            Some(&t),
            Some(&json!({"brandId":id})),
        )
        .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["errorCode"], "INVALID_REQUEST_PARAMETER");
    let p = draft(&e, json!({})).await;
    let (_, _, foreign) = e
        .call(
            "Brands_PostBrands",
            Method::POST,
            &account_path(e.b.id, "/brands"),
            Some(&t),
            Some(&json!({"brandName":"B"})),
        )
        .await;
    let foreign = foreign["brands"][0]["brandId"].as_str().unwrap();
    request(
        &e,
        "Envelopes_PutEnvelope",
        Method::PUT,
        &p,
        json!({"brandId":foreign}),
        400,
    )
    .await;
    assert!(read_brand(&e, &p).await.is_null());
    for (method, suffix) in [
        (Method::GET, ""),
        (Method::DELETE, ""),
        (Method::GET, "/logos/email"),
    ] {
        let (status, _, body) = e
            .send_bytes(
                REST_HOST,
                method,
                &account_path(e.b.id, &format!("/brands/{id}{suffix}")),
                Some(&t),
                None,
            )
            .await;
        assert_eq!(status, 404, "{}", String::from_utf8_lossy(&body));
    }
    assert_eq!(list(&e).await["brands"][0]["brandId"], id);
}

async fn xml_and_email_content_are_refused() {
    let e = env().await;
    let id = create(&e, "A").await;
    let t = e.token_a(&e.admin_a).await;
    for (suffix, mime, body) in [
        ("?replace_brand=true", "application/xml", "<brand/>"),
        (
            "",
            "application/json",
            r#"{"emailContent":[{"content":"text"}]}"#,
        ),
    ] {
        let (_, _, v) = e
            .call_bytes(
                "Brand_PutBrand",
                Method::PUT,
                &account_path(e.a.id, &format!("/brands/{id}{suffix}")),
                Some(&t),
                Some((mime.into(), body.as_bytes().to_vec())),
            )
            .await;
        assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE", "{v}");
    }
}

const GIF: &[u8] = b"GIF89a\x01\0\x01\0\0\0\0";
async fn logo(e: &Env, id: &str, m: Method) -> (axum::http::HeaderMap, Vec<u8>) {
    let t = e.token_a(&e.admin_a).await;
    let body = (m == Method::PUT).then(|| ("text/plain".into(), GIF.to_vec()));
    let (s, h, b) = e
        .send_bytes(
            REST_HOST,
            m,
            &account_path(e.a.id, &format!("/brands/{id}/logos/email")),
            Some(&t),
            body,
        )
        .await;
    assert_eq!(s, 200, "{b:?}");
    (h, b)
}
async fn uploaded(e: &Env) -> String {
    let id = create(e, "A").await;
    logo(e, &id, Method::PUT).await;
    id
}
async fn the_content_type_does_not_decide() {
    let e = env().await;
    let id = uploaded(&e).await;
    let (h, b) = logo(&e, &id, Method::GET).await;
    assert_eq!(h["content-type"], "image/gif");
    assert_eq!(b, GIF);
    assert!(list(&e).await["brands"][0].get("logos").is_none());
    let v = call(
        &e,
        Method::GET,
        &format!("/{id}?include_logos=true"),
        Value::Null,
        200,
    )
    .await;
    assert_eq!(
        v["logos"]["email"],
        account_path(e.a.id, &format!("/brands/{id}/logos/email"))
    );
}
async fn served_with_nosniff() {
    let e = env().await;
    let id = uploaded(&e).await;
    assert_eq!(
        logo(&e, &id, Method::GET).await.0["x-content-type-options"],
        "nosniff"
    );
}
async fn sweep(e: &Env) {
    signxline_api::jobs::sweep(
        &*e.store,
        &e.api.blobs,
        time::OffsetDateTime::now_utc() + time::Duration::days(2),
    )
    .await
    .unwrap();
}
async fn the_sweep_keeps_a_logo() {
    let e = env().await;
    let id = uploaded(&e).await;
    sweep(&e).await;
    assert_eq!(logo(&e, &id, Method::GET).await.1, GIF);
}
async fn a_replaced_logo_goes() {
    let e = env().await;
    let id = uploaded(&e).await;
    let dir = e.blob_dir.join(e.a.id.to_string());
    let old = std::fs::read_dir(dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    logo(&e, &id, Method::PUT).await;
    sweep(&e).await;
    assert!(!old.exists());
    logo(&e, &id, Method::DELETE).await;
}

async fn text_that_cant_be_shown_is_refused() {
    let e = env().await;
    let id = create(&e, "A").await;
    let long = "x".repeat(101);
    let far = format!("https://example.org/{}", "x".repeat(2048));
    for v in [
        json!({"brandName":"a\u{0}b"}),
        json!({"brandCompany":"a\nb"}),
        json!({"brandCompany":long}),
        json!({"defaultBrandLanguage":"\u{0}"}),
        json!({"brandLanguages":["\u{0}"]}),
        json!({"brandLanguages":vec!["en"; 101]}),
        json!({"links":[{"linkType":"closeButton","linkText":long}]}),
        json!({"links":[{"linkType":"closeButton","linkText":"a\tb"}]}),
        json!({"landingPages":[{"name":"Decline","value":far}]}),
    ] {
        call(&e, Method::PUT, &format!("/{id}"), v, 400).await;
    }
    assert_eq!(list(&e).await["brands"][0]["brandName"], "A");
}

async fn request(e: &Env, op: &str, m: Method, path: &str, v: Value, status: u16) -> Value {
    let t = e.token_a(&e.admin_a).await;
    let (got, _, out) = e
        .call(
            op,
            m,
            &account_path(e.a.id, path),
            Some(&t),
            (!v.is_null()).then_some(&v),
        )
        .await;
    assert_eq!(got.as_u16(), status, "{out}");
    out
}
async fn draft(e: &Env, v: Value) -> String {
    let t = e.token_a(&e.admin_a).await;
    format!("/envelopes/{}", e.create_envelope(&t, &v).await)
}
async fn read_brand(e: &Env, path: &str) -> Value {
    request(
        e,
        "Envelopes_GetEnvelope",
        Method::GET,
        path,
        Value::Null,
        200,
    )
    .await["brandId"]
        .clone()
}
async fn examples_29_and_30() {
    let e = common::env_pdf().await;
    let a = create(&e, "Example").await;
    assert_eq!(list(&e).await["brands"][0]["brandId"], a);
    let b = create(&e, "Signing").await;
    put(&e, &b, json!({"isSigningDefault":"true"})).await;
    let p = draft(
        &e,
        json!({"status":"sent","brandId":a,"emailSubject":"Please sign",
"documents":[common::inline_doc(1,&common::pdf::pdf(&[common::pdf::Page::default()]))],
"recipients":{"signers":[{"recipientId":"1","name":"Ada","email":"ada@example.test"}]}}),
    )
    .await;
    assert_eq!(read_brand(&e, &p).await, a);
    let p = draft(&e, json!({"status":"created"})).await;
    put(&e, &a, json!({"isSigningDefault":"true"})).await;
    assert_eq!(read_brand(&e, &p).await, b);
}
async fn a_template_brings_its_brand() {
    let e = env().await;
    let a = create(&e, "Template").await;
    let b = create(&e, "Other").await;
    let t = request(
        &e,
        "Templates_PostTemplates",
        Method::POST,
        "/templates",
        json!({"name":"Agreement","brandId":a,"brandLock":"true"}),
        201,
    )
    .await;
    let id = &t["templateId"];
    let p = draft(&e, json!({"templateId":id,"status":"created"})).await;
    assert_eq!(read_brand(&e, &p).await, a);
    request(
        &e,
        "Envelopes_PostEnvelopes",
        Method::POST,
        "/envelopes",
        json!({"templateId":id,"brandId":b}),
        400,
    )
    .await;
    request(
        &e,
        "Envelopes_PutEnvelope",
        Method::PUT,
        &p,
        json!({"brandId":b}),
        400,
    )
    .await;
}
async fn an_unknown_brand_is_named() {
    let e = env().await;
    for id in ["bad", "00000000-0000-0000-0000-000000000000"] {
        let v = request(
            &e,
            "Envelopes_PostEnvelopes",
            Method::POST,
            "/envelopes",
            json!({"brandId":id}),
            400,
        )
        .await;
        assert_eq!(v["errorCode"], "INVALID_REQUEST_PARAMETER");
        assert!(v["message"].as_str().unwrap().contains("brandId"));
    }
}
async fn a_draft_changes_its_brand() {
    let e = env().await;
    let a = create(&e, "First").await;
    let b = create(&e, "Next").await;
    let p = draft(&e, json!({"brandId":a})).await;
    request(
        &e,
        "Envelopes_PutEnvelope",
        Method::PUT,
        &p,
        json!({"brandId":b}),
        200,
    )
    .await;
    assert_eq!(read_brand(&e, &p).await, b);
    // An empty value asks for nothing.
    let none = json!({"brandId":"","emailSubject":"Other"});
    request(&e, "Envelopes_PutEnvelope", Method::PUT, &p, none, 200).await;
    assert_eq!(read_brand(&e, &p).await, b);
    let p = draft(&e, json!({"brandId":""})).await;
    assert!(read_brand(&e, &p).await.is_null());
}
async fn a_deleted_brand_leaves_none() {
    let e = env().await;
    let a = create(&e, "First").await;
    let p = draft(&e, json!({"brandId":a})).await;
    call(&e, Method::DELETE, &format!("/{a}"), Value::Null, 200).await;
    assert!(read_brand(&e, &p).await.is_null());
}

async fn composite_brand_order() {
    let e = env().await;
    let a = create(&e, "A").await;
    let b = create(&e, "B").await;
    let mut ids = Vec::new();
    for name in ["One", "Two"] {
        let t = request(
            &e,
            "Templates_PostTemplates",
            Method::POST,
            "/templates",
            json!({"name":name,"brandId":a}),
            201,
        )
        .await;
        ids.push(t["templateId"].as_str().unwrap().to_owned());
    }
    let path = format!("/templates/{}", ids[1]);
    request(
        &e,
        "Templates_PutTemplate",
        Method::PUT,
        &path,
        json!({"brandId":b}),
        200,
    )
    .await;
    assert_eq!(
        request(
            &e,
            "Templates_GetTemplate",
            Method::GET,
            &path,
            Value::Null,
            200
        )
        .await["brandId"],
        b
    );
    let body = json!({"compositeTemplates":[{"document":common::inline_doc(1,&common::pdf::pdf(&[common::pdf::Page::default()])),"serverTemplates":[{"sequence":"2","templateId":ids[0]},{"sequence":"1","templateId":ids[1]}]}]});
    let p = draft(&e, body.clone()).await;
    assert_eq!(read_brand(&e, &p).await, b);
    let mut inline = body;
    inline["compositeTemplates"][0]["inlineTemplates"] =
        json!([{"sequence":"3","envelope":{"brandId":a,"brandLock":"true"}}]);
    let p = draft(&e, inline).await;
    assert_eq!(read_brand(&e, &p).await, a);
}

async fn group_id(e: &Env, query: &str) -> String {
    let path = format!("/groups?group_type={query}");
    let v = request(e, "Groups_GetGroups", Method::GET, &path, Value::Null, 200).await;
    v["groups"][0]["groupId"].as_str().unwrap().to_owned()
}
async fn brands_of_a_group() {
    let e = env().await;
    let open = create(&e, "Open").await;
    let north = create(&e, "North").await;
    let new = json!({"groups":[{"groupName":"Team"}]});
    request(&e, "Groups_PostGroups", Method::POST, "/groups", new, 201).await;
    let team = group_id(&e, "customGroup").await;
    let admins = group_id(&e, "adminGroup").await;
    let change = async |method: Method, group: &str, brands: Value, status: u16| {
        let op = if method == Method::PUT {
            "Brands_PutGroupBrands"
        } else {
            "Brands_DeleteGroupBrands"
        };
        let path = format!("/groups/{group}/brands");
        request(&e, op, method, &path, json!({"brands":brands}), status).await
    };
    let one = |id: &str| json!([{"brandId":id}]);
    let as_sender = async |op: &str, method: Method, path: &str, body: Value| {
        let t = e.token_a(&e.sender_a).await;
        let path = account_path(e.a.id, path);
        let (status, _, v) = e.call(op, method, &path, Some(&t), Some(&body)).await;
        (status.as_u16(), v)
    };
    let send = async |id: &str| {
        let body = json!({"status":"created","brandId":id});
        as_sender("Envelopes_PostEnvelopes", Method::POST, "/envelopes", body).await
    };
    // Without a group it is for everybody.
    assert_eq!(send(&north).await.0, 201);
    let make = async |name: &str| {
        let body = json!({"name":name,"brandId":north});
        as_sender("Templates_PostTemplates", Method::POST, "/templates", body).await
    };
    let (status, v) = make("Agreement").await;
    assert_eq!(status, 201, "{v}");
    let id = v["templateId"].clone();

    // Twice is no error, and the answer has all brands of the group.
    for _ in 0..2 {
        let v = change(Method::PUT, &team, one(&north), 200).await;
        assert_eq!(v["brandOptions"].as_array().unwrap().len(), 1, "{v}");
        assert_eq!(v["brandOptions"][0]["brandId"], north);
    }
    let path = format!("/groups/{team}/brands");
    let v = request(
        &e,
        "Brands_GetGroupBrands",
        Method::GET,
        &path,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(v["brandOptions"][0]["brandName"], "North");
    let (status, _) = as_sender(
        "Brands_PutGroupBrands",
        Method::PUT,
        &path,
        json!({"brands":one(&open)}),
    )
    .await;
    assert_eq!(status, 403);

    // The same answer as for a brand that doesn't exist, when created and when changed.
    let (status, v) = send(&north).await;
    assert_eq!(
        (status, &v["errorCode"]),
        (400, &json!("INVALID_REQUEST_PARAMETER"))
    );
    let (_, mine) = send(&open).await;
    let mine = format!("/envelopes/{}", mine["envelopeId"].as_str().unwrap());
    let edit = async |body: Value| {
        as_sender("Envelopes_PutEnvelope", Method::PUT, &mine, body)
            .await
            .0
    };
    assert_eq!(edit(json!({"brandId":north})).await, 400);
    // An admin isn't in the group either, until their own group has the brand.
    let body = json!({"status":"created","brandId":north});
    request(
        &e,
        "Envelopes_PostEnvelopes",
        Method::POST,
        "/envelopes",
        body.clone(),
        400,
    )
    .await;
    change(Method::PUT, &admins, one(&north), 200).await;
    request(
        &e,
        "Envelopes_PostEnvelopes",
        Method::POST,
        "/envelopes",
        body,
        201,
    )
    .await;
    assert_eq!(send(&north).await.0, 400);

    // A stored template brings the brand, also for a sender who couldn't choose it. An
    // inline one is the sender's own choice, whether its brand wins or not.
    let (status, _) = make("Other").await;
    assert_eq!(status, 400);
    let composite = async |inline: &str, brand: Option<&str>| {
        let mut body = json!({"status":"created","compositeTemplates":[{
            "document":common::inline_doc(1,&common::pdf::pdf(&[common::pdf::Page::default()])),
            "inlineTemplates":[{"sequence":"2","envelope":{"brandId":inline}}]}]});
        if let Some(brand) = brand {
            body["brandId"] = json!(brand);
        }
        as_sender("Envelopes_PostEnvelopes", Method::POST, "/envelopes", body)
            .await
            .0
    };
    let body = json!({"status":"created","templateId":id});
    let (status, v) = as_sender("Envelopes_PostEnvelopes", Method::POST, "/envelopes", body).await;
    assert_eq!(status, 201, "{v}");
    let made = format!("/envelopes/{}", v["envelopeId"].as_str().unwrap());
    assert_eq!(read_brand(&e, &made).await, north);
    assert_eq!(composite(&open, None).await, 201);
    assert_eq!(composite(&north, None).await, 400);
    assert_eq!(composite(&north, Some(&open)).await, 400);

    // A member may, and a draft keeps the brand when they leave, also when it's locked.
    let users = json!({"users":[{"userId":e.sender_a.id}]});
    let members = format!("/groups/{team}/users");
    request(
        &e,
        "Groups_PutGroupUsers",
        Method::PUT,
        &members,
        users.clone(),
        200,
    )
    .await;
    assert_eq!(edit(json!({"brandId":north})).await, 200);
    request(
        &e,
        "Groups_DeleteGroupUsers",
        Method::DELETE,
        &members,
        users,
        200,
    )
    .await;
    assert_eq!(edit(json!({"brandId":north,"brandLock":"true"})).await, 200);
    assert_eq!(read_brand(&e, &mine).await, north);

    // A default brand is for everybody, and so is one that no group has any more.
    put(&e, &north, json!({"isSigningDefault":"true"})).await;
    assert_eq!(send(&north).await.0, 201);
    put(&e, &north, json!({"isSigningDefault":"false"})).await;
    assert_eq!(send(&north).await.0, 400);
    for group in [&team, &admins] {
        let v = change(Method::DELETE, group, one(&north), 200).await;
        assert_eq!(v["brandOptions"], json!([]));
    }
    assert_eq!(send(&north).await.0, 201);

    // All or nothing.
    let none = "00000000-0000-4000-8000-000000000000";
    change(
        Method::PUT,
        &team,
        json!([{"brandId":open},{"brandId":none}]),
        404,
    )
    .await;
    change(Method::PUT, "999999", one(&open), 404).await;
    change(Method::PUT, "x", one(&open), 400).await;
    let v = request(
        &e,
        "Brands_GetGroupBrands",
        Method::GET,
        &path,
        Value::Null,
        200,
    )
    .await;
    assert_eq!(v["brandOptions"], json!([]));
}
