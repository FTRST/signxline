//! The consumer disclosure (Plan 1.3 Task 12; spec §7.3, §8.7; D-0130,
//! D-0138): the placeholder, the fallback to `en`, the language-code form,
//! who may write and read it, the recipient forms, and which fields are kept,
//! as given, or dropped.

mod common;

use axum::http::{Method, StatusCode};
use common::{Env, account_path, assert_code, env, error_code, inline_doc, pdf, person, t0};
use serde_json::{Value, json};
use signxline_core::{AccountId, EnvelopeId};
use signxline_store::{Builtin, DisclosureRow};
use time::Duration;

const GET_DEFAULT: &str = "ConsumerDisclosure_GetConsumerDisclosure";
const GET_LANG: &str = "ConsumerDisclosure_GetConsumerDisclosureLangCode";
const PUT: &str = "ConsumerDisclosure_PutConsumerDisclosure";
const GET_FOR: &str = "ConsumerDisclosure_GetConsumerDisclosureEnvelopeIdRecipientId";
const GET_FOR_LANG: &str = "ConsumerDisclosure_GetConsumerDisclosureEnvelopeIdRecipientIdLangCode";
const BAD_PARAM: &str = "INVALID_REQUEST_PARAMETER";

/// The placeholder's text, read from the file itself.
const PLACEHOLDER: &str = include_str!("../src/disclosure_en.txt");

// ----------------------------------------------------------------- helpers

/// The placeholder answer (spec §8.7).
fn placeholder() -> Value {
    json!({
        "languageCode": "en",
        "esignText": PLACEHOLDER,
        "mustAgreeToEsign": "true",
        "enableEsign": "true",
    })
}

/// `GET /consumer_disclosure{tail}` of `account`: `tail` is `""`, a query
/// (`?langCode=…`) or `/{langCode}`.
async fn get_in(e: &Env, token: &str, account: AccountId, tail: &str) -> (StatusCode, Value) {
    let op = if tail.starts_with('/') {
        GET_LANG
    } else {
        GET_DEFAULT
    };
    let path = account_path(account, &format!("/consumer_disclosure{tail}"));
    let (status, _, body) = e.call(op, Method::GET, &path, Some(token), None).await;
    (status, body)
}

/// [`get_in`] on account A.
async fn get(e: &Env, token: &str, tail: &str) -> (StatusCode, Value) {
    get_in(e, token, e.a.id, tail).await
}

/// [`get`], which must answer `200`: the body.
async fn read(e: &Env, token: &str, tail: &str) -> Value {
    let (status, body) = get(e, token, tail).await;
    assert_eq!(status, StatusCode::OK, "{tail}: {body}");
    body
}

/// `PUT /consumer_disclosure/{lang}` of account A with `body`.
async fn put(e: &Env, token: &str, lang: &str, body: &Value) -> (StatusCode, Value) {
    let path = account_path(e.a.id, &format!("/consumer_disclosure/{lang}"));
    let (status, _, got) = e
        .call(PUT, Method::PUT, &path, Some(token), Some(body))
        .await;
    (status, got)
}

/// [`put`] by the admin of account A, which must answer `200`: the body.
async fn admin_put(e: &Env, lang: &str, body: &Value) -> Value {
    let token = e.token_a(&e.admin_a).await;
    let (status, got) = put(e, &token, lang, body).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    got
}

/// A recipient form below the envelope `id` of `account`: `tail` is `""`, a
/// query or `/{langCode}`.
async fn get_for(
    e: &Env,
    token: &str,
    account: AccountId,
    (id, recipient): (EnvelopeId, &str),
    tail: &str,
) -> (StatusCode, Value) {
    let op = if tail.starts_with('/') {
        GET_FOR_LANG
    } else {
        GET_FOR
    };
    let rest = format!("/envelopes/{id}/recipients/{recipient}/consumer_disclosure{tail}");
    let path = account_path(account, &rest);
    let (status, _, body) = e.call(op, Method::GET, &path, Some(token), None).await;
    (status, body)
}

/// Account A's stored disclosure in `lang`, read from the real store.
async fn stored_row(e: &Env, lang: &str) -> Option<DisclosureRow> {
    let mut tx = e.store.begin().await.unwrap();
    let row = tx.get_disclosure(e.a.id, lang).await.unwrap();
    tx.rollback().await.unwrap();
    row
}

/// A draft of account A with the recipient `1`.
async fn draft(e: &Env, token: &str) -> EnvelopeId {
    let definition = json!({
        "status": "created",
        "documents": [inline_doc(1, &pdf(100))],
        "recipients": {"signers": [person(1, 1)]},
    });
    e.create_envelope(token, &definition).await
}

// ------------------------------------------------------------------ tests

#[tokio::test]
async fn placeholder_when_none() {
    let e = env().await;
    let admin = e.token_a(&e.admin_a).await;
    let sender = e.token_a(&e.sender_a).await;
    for token in [&admin, &sender] {
        for tail in ["", "?langCode=en", "?langCode=de", "/en", "/de"] {
            assert_eq!(read(&e, token, tail).await, placeholder(), "{tail}");
        }
    }
    // signxline's own wording, marked as a placeholder for the admin.
    let text = PLACEHOLDER.to_lowercase();
    assert!(text.contains("placeholder"), "{PLACEHOLDER}");
    assert!(text.contains("administrator"), "{PLACEHOLDER}");
    assert!(stored_row(&e, "en").await.is_none());
}

#[tokio::test]
async fn put_then_get() {
    let e = env().await;
    let fields = json!({
        "companyName": "Example Co",
        "companyPhone": "+1 555 0100",
        "allowCDWithdraw": "true",
        "withdrawAddressLine1": "1 Main Street",
        "withdrawAddressLine2": "Suite 2",
        "withdrawByEmail": "true",
        "withdrawByMail": "false",
        "withdrawByPhone": "true",
        "withdrawCity": "Springfield",
        "withdrawConsequences": "Paper takes longer.",
        "withdrawEmail": "withdraw@example.test",
        "withdrawOther": "Ask at the front desk.",
        "withdrawPhone": "+1 555 0101",
        "withdrawPostalCode": "12345",
        "withdrawState": "ST",
        "copyCostPerPage": "0.25",
        "copyFeeCollectionMethod": "Invoice",
        "copyRequestEmail": "copies@example.test",
        "esignAgreement": "I agree.",
        "esignText": "Our own disclosure text.",
        "mustAgreeToEsign": "true",
        "enableEsign": "true",
    });
    let mut expected = fields.clone();
    expected["languageCode"] = json!("en");
    assert_eq!(admin_put(&e, "en", &fields).await, expected);

    let sender = e.token_a(&e.sender_a).await;
    for tail in ["", "?langCode=en", "/en", "/EN"] {
        assert_eq!(read(&e, &sender, tail).await, expected, "{tail}");
    }
    // Stored without `languageCode`, at the clock's time.
    let row = stored_row(&e, "en").await.unwrap();
    assert_eq!(row.fields, fields);
    assert_eq!(row.lang, "en");
    assert_eq!(row.updated_at, t0());

    // A second `PUT` replaces the whole disclosure: a field it leaves out is
    // gone.
    let later = t0() + Duration::seconds(5);
    e.clock.advance(Duration::seconds(5));
    let rename = json!({"companyName": "Renamed"});
    let renamed = json!({"languageCode": "en", "companyName": "Renamed"});
    assert_eq!(admin_put(&e, "en", &rename).await, renamed);
    assert_eq!(read(&e, &sender, "/en").await, renamed);
    let row = stored_row(&e, "en").await.unwrap();
    assert_eq!(row.fields, json!({"companyName": "Renamed"}));
    assert_eq!(row.updated_at, later);
}

#[tokio::test]
async fn put_with_json_flags() {
    let e = env().await;
    let body = json!({
        "allowCDWithdraw": true,
        "withdrawByEmail": false,
        "withdrawByMail": "TRUE",
        "withdrawByPhone": "false",
        "mustAgreeToEsign": true,
        "enableEsign": false,
        "copyCostPerPage": 3,
    });
    let expected = json!({
        "languageCode": "en",
        "allowCDWithdraw": "true",
        "withdrawByEmail": "false",
        "withdrawByMail": "true",
        "withdrawByPhone": "false",
        "mustAgreeToEsign": "true",
        "enableEsign": "false",
        "copyCostPerPage": "3",
    });
    assert_eq!(admin_put(&e, "en", &body).await, expected);
    let admin = e.token_a(&e.admin_a).await;
    assert_eq!(read(&e, &admin, "/en").await, expected);

    // A flag that is neither true nor false: the body is refused, and the
    // stored disclosure stays.
    let neither = json!({"enableEsign": "yes"});
    let refused = put(&e, &admin, "en", &neither).await;
    assert_code(&refused, "INVALID_REQUEST_BODY");
    assert_eq!(read(&e, &admin, "/en").await, expected);
}

#[tokio::test]
async fn fallback_to_en() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    let de_body = json!({"companyName": "Beispiel GmbH"});
    admin_put(&e, "de", &de_body).await;
    let de = json!({"languageCode": "de", "companyName": "Beispiel GmbH"});

    // No `en` disclosure yet: another language gets the placeholder.
    assert_eq!(read(&e, &sender, "/fr").await, placeholder());
    assert_eq!(read(&e, &sender, "").await, placeholder());
    assert_eq!(read(&e, &sender, "/de").await, de);

    let en_body = json!({"companyName": "Example Co"});
    admin_put(&e, "en", &en_body).await;
    let en = json!({"languageCode": "en", "companyName": "Example Co"});
    for tail in ["", "/en", "/fr", "/fr-CA", "?langCode=fr"] {
        assert_eq!(read(&e, &sender, tail).await, en, "{tail}");
    }
    for tail in ["/de", "/DE", "?langCode=de"] {
        assert_eq!(read(&e, &sender, tail).await, de, "{tail}");
    }
    // `de-AT` is a language of its own: it falls back to `en`, not `de`.
    assert_eq!(read(&e, &sender, "/de-AT").await, en);
}

#[tokio::test]
async fn lang_code_checked() {
    let e = env().await;
    let admin = e.token_a(&e.admin_a).await;

    // Good forms: stored and echoed as language-REGION.
    let c = json!({"companyName": "C"});
    let zh = json!({"languageCode": "zh-CN", "companyName": "C"});
    assert_eq!(admin_put(&e, "zh_cn", &c).await, zh);
    assert!(stored_row(&e, "zh-CN").await.is_some());
    assert!(stored_row(&e, "zh_cn").await.is_none());
    for tail in ["/zh-CN", "/zh_CN", "/ZH-cn", "?langCode=zh_cn"] {
        assert_eq!(read(&e, &admin, tail).await, zh, "{tail}");
    }
    let upper = json!({"companyName": "E"});
    let en = json!({"languageCode": "en", "companyName": "E"});
    assert_eq!(admin_put(&e, "EN", &upper).await, en);
    let got = admin_put(&e, "pt-br", &json!({})).await;
    assert_eq!(got, json!({"languageCode": "pt-BR"}));

    // Bad forms, on each operation that takes one.
    let x = json!({"companyName": "X"});
    for bad in ["e", "eng", "en-", "en_USA", "e1", "en-U1"] {
        let in_path = get(&e, &admin, &format!("/{bad}")).await;
        assert_code(&in_path, BAD_PARAM);
        let in_query = get(&e, &admin, &format!("?langCode={bad}")).await;
        assert_code(&in_query, BAD_PARAM);
        let written = put(&e, &admin, bad, &x).await;
        assert_code(&written, BAD_PARAM);
    }
    // An empty query value names no language either.
    assert_code(&get(&e, &admin, "?langCode=").await, BAD_PARAM);
    // The refused writes stored nothing: `en` is as it was.
    assert_eq!(read(&e, &admin, "/en").await, en);
}

#[tokio::test]
async fn non_admin_put_403() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    let body = json!({"companyName": "Not allowed", "esignText": "X"});
    // Refused before the language is read, so a bad one is `403` too.
    for lang in ["en", "de", "eng"] {
        let (status, got) = put(&e, &sender, lang, &body).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{got}");
        assert_eq!(error_code(&got), "USER_LACKS_PERMISSIONS", "{got}");
    }
    // Nothing was stored.
    assert!(stored_row(&e, "en").await.is_none());
    assert!(stored_row(&e, "de").await.is_none());
    assert_eq!(read(&e, &sender, "/en").await, placeholder());
    let admin = e.token_a(&e.admin_a).await;
    assert_eq!(read(&e, &admin, "/de").await, placeholder());
    // The body is not read before the refusal: a broken one, or none with
    // another content type, is still 403 (review of WO-128).
    let path = account_path(e.a.id, "/consumer_disclosure/en");
    for body in [
        ("application/json".to_owned(), b"{not json".to_vec()),
        ("text/plain".to_owned(), b"companyName=X".to_vec()),
    ] {
        let (status, _, got) = e
            .call_bytes(PUT, Method::PUT, &path, Some(&sender), Some(body))
            .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "{got}");
        assert_eq!(error_code(&got), "USER_LACKS_PERMISSIONS", "{got}");
    }
    assert!(stored_row(&e, "en").await.is_none());
}

#[tokio::test]
async fn put_writes_in_the_path_account_only() {
    let e = env().await;
    let a_body = json!({"companyName": "In A"});
    admin_put(&e, "en", &a_body).await;
    // An admin of both accounts writes on B's path: B gets it, A keeps its
    // own (review of WO-128).
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let in_b = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    let path = account_path(e.b.id, "/consumer_disclosure/en");
    let b_body = json!({"companyName": "In B"});
    let (status, _, got) = e
        .call(PUT, Method::PUT, &path, Some(&in_b), Some(&b_body))
        .await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let in_b_answer = json!({"languageCode": "en", "companyName": "In B"});
    assert_eq!(
        get_in(&e, &in_b, e.b.id, "/en").await,
        (StatusCode::OK, in_b_answer)
    );
    let sender = e.token_a(&e.sender_a).await;
    let in_a_answer = json!({"languageCode": "en", "companyName": "In A"});
    assert_eq!(read(&e, &sender, "/en").await, in_a_answer);
    let mut tx = e.store.begin().await.unwrap();
    let row_b = tx.get_disclosure(e.b.id, "en").await.unwrap().unwrap();
    tx.rollback().await.unwrap();
    assert_eq!(row_b.account_id, e.b.id);
    assert_eq!(row_b.fields, b_body);
    assert_eq!(stored_row(&e, "en").await.unwrap().fields, a_body);
}

#[tokio::test]
async fn member_reads() {
    let e = env().await;
    let body = json!({"companyName": "Example Co", "esignText": "Read me."});
    let mut expected = body.clone();
    expected["languageCode"] = json!("en");
    admin_put(&e, "en", &body).await;

    // Members who are not admins read what the admin stored.
    let sender = e.token_a(&e.sender_a).await;
    let other = e.other_sender().await;
    for token in [&sender, &other] {
        assert_eq!(read(&e, token, "").await, expected);
        assert_eq!(read(&e, token, "/en").await, expected);
    }

    // An admin of both accounts, on B's path, reads B's: the placeholder.
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let in_b = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    for tail in ["", "/en"] {
        let got = get_in(&e, &in_b, e.b.id, tail).await;
        assert_eq!(got, (StatusCode::OK, placeholder()), "{tail}");
    }
}

#[tokio::test]
async fn recipient_forms_check_envelope() {
    let e = env().await;
    let sender = e.token_a(&e.sender_a).await;
    let id = draft(&e, &sender).await;
    let en_body = json!({"companyName": "Example Co"});
    let de_body = json!({"companyName": "Beispiel GmbH"});
    admin_put(&e, "en", &en_body).await;
    admin_put(&e, "de", &de_body).await;
    let en = json!({"languageCode": "en", "companyName": "Example Co"});
    let de = json!({"languageCode": "de", "companyName": "Beispiel GmbH"});
    let a = e.a.id;

    // The sender and an admin of the account, in each language form.
    let admin = e.token_a(&e.admin_a).await;
    for token in [&sender, &admin] {
        for (tail, expected) in [
            ("", &en),
            ("/de", &de),
            ("/DE", &de),
            ("/fr", &en),
            ("/de?langCode=fr", &de),
            ("?langCode=de", &de),
            ("?langCode=fr", &en),
        ] {
            let got = get_for(&e, token, a, (id, "1"), tail).await;
            assert_eq!(got, (StatusCode::OK, expected.clone()), "{tail}");
        }
    }

    // The envelope first, then the recipient, then the language.
    let unknown = EnvelopeId::new();
    let other = e.other_sender().await;
    for tail in ["", "/de", "/eng", "?langCode=eng"] {
        let got = get_for(&e, &sender, a, (unknown, "1"), tail).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
        // Another member who is not an admin: as if it did not exist.
        let got = get_for(&e, &other, a, (id, "1"), tail).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
        for recipient in ["2", "0", "x", "01"] {
            let got = get_for(&e, &sender, a, (id, recipient), tail).await;
            assert_code(&got, "INVALID_RECIPIENT_ID");
        }
    }
    for tail in ["/eng", "/en-U1", "?langCode=eng", "?langCode="] {
        let got = get_for(&e, &sender, a, (id, "1"), tail).await;
        assert_code(&got, BAD_PARAM);
    }

    // An admin of both accounts, on B's path, asking for A's envelope: read
    // in the path's account only (spec §7.3).
    e.add_member(e.admin_a.id, e.b.id, Builtin::Admin).await;
    let in_b = e.token(&e.admin_a, e.b.id, &["signature"]).await;
    for tail in ["", "/en"] {
        let got = get_for(&e, &in_b, e.b.id, (id, "1"), tail).await;
        assert_code(&got, "ENVELOPE_DOES_NOT_EXIST");
    }
}

#[tokio::test]
async fn unknown_fields_dropped() {
    let e = env().await;
    let body = json!({
        "companyName": "Example Co",
        "pdfId": "12",
        "custom": "true",
        "useBrand": "true",
        "changeEmail": "change@example.test",
        "changeEmailOther": "Other",
        "accountEsignId": "abc",
        "useConsumerDisclosureWithinAccount": "true",
        "allowCDWithdrawMetadata": {"rights": "editable"},
        "madeUpField": {"nested": [1, "two", null]},
        "languageCode": "fr",
    });
    let expected = json!({"languageCode": "en", "companyName": "Example Co","useBrand":"true"});
    assert_eq!(admin_put(&e, "en", &body).await, expected);
    let sender = e.token_a(&e.sender_a).await;
    assert_eq!(read(&e, &sender, "/en").await, expected);
    let row = stored_row(&e, "en").await.unwrap();
    assert_eq!(
        row.fields,
        json!({"companyName": "Example Co","useBrand":"true"})
    );
    // The body's `languageCode` named no language: nothing is in `fr`.
    assert!(stored_row(&e, "fr").await.is_none());
    assert_eq!(read(&e, &sender, "/fr").await, expected);
}

#[tokio::test]
async fn text_stored_as_given() {
    let e = env().await;
    let text = "  <b>Bold</b> &amp; <i>x</i>\nSecond line: Grüße, 日本語, ✓ \t ";
    let company = " Example & Co ";
    let agreement = "&lt;p&gt; I agree ";
    let body = json!({"esignText": text, "companyName": company, "esignAgreement": agreement});
    let mut expected = body.clone();
    expected["languageCode"] = json!("en");
    assert_eq!(admin_put(&e, "en", &body).await, expected);

    let sender = e.token_a(&e.sender_a).await;
    let got = read(&e, &sender, "/en").await;
    assert_eq!(got, expected);
    assert_eq!(got["esignText"].as_str(), Some(text));
    assert_eq!(got["companyName"].as_str(), Some(company));
    let row = stored_row(&e, "en").await.unwrap();
    assert_eq!(row.fields["esignText"].as_str(), Some(text));
    assert_eq!(row.fields["esignAgreement"].as_str(), Some(agreement));
}
