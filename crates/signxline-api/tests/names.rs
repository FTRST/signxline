//! Field names in any case (D-0180) and the envelope's status in any case
//! (D-0181; Plan 1.8 Task 2), through the REST API and through the check of
//! the refused fields. What happens to the bytes of a body is tested in
//! `src/names.rs`.

mod common;

use axum::http::{Method, StatusCode};
use common::pdf::letter_hello;
use common::{Env, account_path, assert_code, env, env_pdf, inline_doc, item_code, pdf, person};
use serde_json::{Value, json};
use signxline_api::ApiError;
use signxline_api::fields::{
    ASKED_ON_DOCUMENT, ASKED_ON_RECIPIENT, ASKED_TOP, IGNORED_FIELDS, IGNORED_ON_CREATE,
    REFUSED_FIELDS, REFUSED_ON_RECIPIENT, REFUSED_ON_UPDATE, REFUSED_RECIPIENT_TYPES, REFUSED_TOP,
    check_documents_fields, check_fields, check_recipients_fields, check_update_fields,
};
use signxline_core::EnvelopeId;
use signxline_core::envelope::EnvelopeStatus;
use signxline_oauth::password::verify_password;

const CREATE: &str = "Envelopes_PostEnvelopes";
const UPDATE: (&str, Method) = ("Envelopes_PutEnvelope", Method::PUT);

/// The body of the Node example `accessCodeAuthentication.js` (commit
/// `079c5eb2`) with its field names, their case and its values where they
/// matter; the texts and the document are our own. It sends
/// `"smsAuthentication": null`, which asks for no check (D-0005).
const NODE_ACCESS_CODE: &str = include_str!("fixtures/node-access-code.json");

/// `POST /envelopes` with this text as the body.
async fn create(e: &Env, token: &str, body: &str) -> (StatusCode, Value) {
    let path = account_path(e.a.id, "/envelopes");
    let body = ("application/json".to_owned(), body.as_bytes().to_vec());
    let (status, _, answer) = e
        .call_bytes(CREATE, Method::POST, &path, Some(token), Some(body))
        .await;
    (status, answer)
}

fn definition(status: &str) -> Value {
    json!({
        "status": status,
        "emailSubject": "Please sign",
        "documents": [inline_doc(1, &pdf(64))],
        "recipients": {"signers": [person(1, 1)]},
    })
}

/// Where the first signer's `signHereTabs` lie.
async fn sign_here_at(e: &Env, token: &str, id: EnvelopeId) -> Vec<Value> {
    let get = ("Recipients_GetRecipientTabs", Method::GET);
    let rest = "/recipients/1/tabs";
    let (status, tabs) = e.on_envelope(get, id, rest, token, None).await;
    assert_eq!(status, StatusCode::OK, "{tabs}");
    let tabs = tabs["signHereTabs"].as_array().unwrap();
    let place = |tab: &Value| json!([tab["xPosition"], tab["yPosition"]]);
    tabs.iter().map(place).collect()
}

fn invalid(path: Option<&str>) -> ApiError {
    ApiError::InvalidRequestBody {
        path: path.map(str::to_owned),
    }
}

#[tokio::test]
async fn node_access_code_body() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    // Its tab needs a document that can be opened.
    let mut body: Value = serde_json::from_str(NODE_ACCESS_CODE).unwrap();
    let document = letter_hello();
    body["documents"][0]["DocumentBase64"] = inline_doc(1, &document)["documentBase64"].take();
    let (status, summary) = create(&e, &token, &body.to_string()).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(summary["status"], "sent");

    let id = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    assert_eq!(e.read_envelope(id).await.status, EnvelopeStatus::Sent);
    let recipients = e.read_recipients(id).await;
    assert_eq!(recipients.len(), 1);
    assert_eq!(recipients[0].recipient_id, 1);
    assert_eq!(recipients[0].name, "Ada Signer");
    assert_eq!(recipients[0].email, "ada@example.test");
    let code = recipients[0].access_code_hash.as_ref().unwrap();
    assert!(verify_password(code, "4711-made-up"));
    assert!(!verify_password(code, ""));
    let documents = e.read_documents(id).await;
    assert_eq!(documents.len(), 1);
    assert_eq!(documents[0].document_id, 1);
    assert_eq!(documents[0].name, "Agreement");
    assert!(e.read_content(&documents[0]).await == document);
    assert_eq!(sign_here_at(&e, &token, id).await, [json!(["75", "572"])]);
}

/// `kbaAuthentication.js` sends the same, but for these fields of the signer.
/// It asks for a check of who signs, so it is refused, and the message names
/// that field, not the `null` beside it.
#[tokio::test]
async fn node_knowledge_based_body() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body: Value = serde_json::from_str(NODE_ACCESS_CODE).unwrap();
    let signer = body["recipients"]["Signers"][0].as_object_mut().unwrap();
    signer.remove("AccessCode");
    signer.insert("idCheckConfigurationName".to_owned(), json!("ID Check"));
    signer.insert("requireIdLookup".to_owned(), json!("true"));
    let got = create(&e, &token, &body.to_string()).await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": idCheckConfigurationName"), "{message}");
    assert_eq!(e.envelope_count().await, 0);
}

/// `null` in a field that says how a recipient is checked asks for no check
/// (D-0005). Any other value is refused, an empty one too, in a create and in
/// an update of a recipient.
#[tokio::test]
async fn a_null_check_of_a_recipient_passes() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let id = e.create_envelope(&token, &definition("created")).await;
    let update = ("Recipients_PutRecipients", Method::PUT);
    for field in REFUSED_ON_RECIPIENT {
        for value in [
            Value::Null,
            json!({}),
            json!([]),
            json!(""),
            json!({"a": "b"}),
            json!("x"),
        ] {
            let mut new = definition("created");
            new["recipients"]["signers"][0][field] = value.clone();
            let recipients = new["recipients"].clone();
            let created = create(&e, &token, &new.to_string()).await;
            let updated = e
                .on_envelope(update.clone(), id, "/recipients", &token, Some(&recipients))
                .await;
            if value.is_null() {
                assert_eq!(created.0, StatusCode::CREATED, "{field}: {}", created.1);
                assert_eq!(updated.0, StatusCode::OK, "{field}: {}", updated.1);
                continue;
            }
            for got in [created, updated] {
                assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
                let message = got.1["message"].as_str().unwrap();
                assert!(message.ends_with(&format!(": {field}")), "{message}");
            }
        }
    }
}

/// Every name of the JSON text `value` in capitals.
fn in_capitals(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| (name.to_uppercase(), in_capitals(value)))
            .collect(),
        Value::Array(items) => items.iter().map(in_capitals).collect(),
        other => other.clone(),
    }
}

type Check = fn(&[u8]) -> Result<Vec<&'static str>, ApiError>;

/// `check` refuses `body` by naming `field`, however its names are spelled.
fn assert_refused(check: Check, body: &Value, field: &'static str) {
    let refused = Err(ApiError::NotImplementedInThisRelease { field });
    for body in [body.clone(), in_capitals(body)] {
        assert_eq!(check(body.to_string().as_bytes()), refused, "{body}");
    }
}

fn check_recipients(body: &[u8]) -> Result<Vec<&'static str>, ApiError> {
    check_recipients_fields(body).map(|()| Vec::new())
}

#[test]
fn refused_fields_in_any_case() {
    let on_recipient = REFUSED_ON_RECIPIENT.into_iter().chain(ASKED_ON_RECIPIENT);
    let mut looked_at = Vec::new();
    for field in REFUSED_TOP {
        assert_refused(check_fields, &json!({ field: null }), field);
        assert_refused(check_documents_fields, &json!({ field: null }), field);
        looked_at.push(field);
    }
    for field in REFUSED_RECIPIENT_TYPES {
        let recipients = json!({ field: null });
        assert_refused(check_recipients, &recipients, field);
        assert_refused(check_fields, &json!({ "recipients": recipients }), field);
        looked_at.push(field);
    }
    for field in on_recipient {
        let recipients = json!({"signers": [{}, { field: "x" }]});
        assert_refused(check_recipients, &recipients, field);
        // A create reads it (D-0257).
        if field != "excludedDocuments" {
            assert_refused(check_fields, &json!({ "recipients": recipients }), field);
        }
        looked_at.push(field);
    }
    // The fields of a recipient on the lists of the other two types.
    for list in ["carbonCopies", "certifiedDeliveries"] {
        let recipients = json!({ list: [{"identityVerification": "x"}] });
        assert_refused(check_recipients, &recipients, "identityVerification");
    }
    for field in REFUSED_FIELDS {
        assert!(looked_at.contains(&field), "{field} was not tried");
    }
    for field in REFUSED_ON_UPDATE {
        assert_refused(check_update_fields, &json!({ field: null }), field);
    }
    assert_refused(
        check_documents_fields,
        &json!({"recipients": null}),
        "recipients",
    );
    assert_refused(
        check_documents_fields,
        &json!({"notification":{"useAccountDefaults":true}}),
        "notification",
    );
    for field in ASKED_TOP {
        assert_refused(check_documents_fields, &json!({ field: "x" }), field);
        // An update reads it (D-0254).
        if field != "workflow" {
            assert_refused(check_update_fields, &json!({ field: "x" }), field);
        }
        // A create reads these (D-0254, D-0257).
        if !["enforceSignerVisibility", "workflow"].contains(&field) {
            assert_refused(check_fields, &json!({ field: "x" }), field);
        }
    }
    let body = json!({"workflow": {"scheduledSending": {"bulkListId": "x"}}});
    for check in [check_fields, check_update_fields] {
        assert_refused(check, &body, "bulkListId");
    }
    for field in ["envelopeId", "envelopeDocuments"] {
        assert_refused(check_fields, &json!({ field: "x" }), field);
    }
    for field in ASKED_ON_DOCUMENT {
        for check in [check_fields, check_documents_fields] {
            assert_refused(check, &json!({"documents": [{}, { field: "x" }]}), field);
        }
    }
    for field in IGNORED_FIELDS {
        let body = in_capitals(&json!({ field: "x" })).to_string();
        // A create reads `eventNotification` (D-0171).
        let on_create = IGNORED_ON_CREATE.contains(&field).then_some(field);
        assert_eq!(
            check_fields(body.as_bytes()),
            Ok(on_create.into_iter().collect())
        );
        assert_eq!(check_documents_fields(body.as_bytes()), Ok(vec![field]));
        // The contract's `envelope`, the body of an update, has no
        // `eventNotification`: there this is a name it doesn't know.
        let known = field != "eventNotification";
        let found = known.then_some(field).into_iter().collect();
        assert_eq!(check_update_fields(body.as_bytes()), Ok(found));
    }
}

/// An envelope's own webhook is stored alike however its names are spelled,
/// and a refused field of it is found.
#[tokio::test]
async fn event_notification_in_any_case() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let mut usual = definition("sent");
    usual["eventNotification"] = json!({
        "url": "https://hooks.example.test/",
        "events": ["envelope-sent", "recipient-sent"],
        "eventData": {"version": "restv2.1", "includeData": ["recipients"]},
        "includeDocuments": "true",
        "includeHMAC": "true",
        "requireAcknowledgment": "false",
    });
    let mut stored = Vec::new();
    for body in [usual.clone(), in_capitals(&usual)] {
        let (status, summary) = create(&e, &token, &body.to_string()).await;
        assert_eq!(status, StatusCode::CREATED, "{summary}");
        let id = summary["envelopeId"].as_str().unwrap().parse().unwrap();
        let mut tx = e.store.begin().await.unwrap();
        let settings = tx.get_event_notification(e.a.id, id).await.unwrap();
        tx.rollback().await.unwrap();
        stored.push(settings.expect("the notification is stored"));
    }
    assert_eq!(stored[0]["include_hmac"], true, "{}", stored[0]);
    assert_eq!(stored[0], stored[1]);

    usual["eventNotification"]["useSoapInterface"] = json!("true");
    let got = create(&e, &token, &in_capitals(&usual).to_string()).await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": useSoapInterface"), "{message}");
}

/// The same for a Connect configuration, in a create and in an update.
#[tokio::test]
async fn connect_configuration_in_any_case() {
    let e = env().await;
    let token = e.token_a(&e.admin_a).await;
    let path = account_path(e.a.id, "/connect");
    let call = async |op, method, body: &Value| {
        let (status, _, answer) = e.call(op, method, &path, Some(&token), Some(body)).await;
        (status, answer)
    };
    let (post, put) = (
        "Connect_PostConnectConfiguration",
        "Connect_PutConnectConfiguration",
    );
    let new = json!({
        "configurationType": "custom",
        "name": "Orders",
        "urlToPublishTo": "https://hooks.example.test/",
        "allowEnvelopePublish": "true",
        "allUsers": "false",
        "allUsersExcept": "true",
        "userIds": [e.sender_a.id.to_string()],
        "eventData": {"version": "restv2.1", "includeData": ["recipients"]},
        "events": ["envelope-sent"],
        "includeHMAC": "true",
        "requiresAcknowledgement": "false",
    });
    let change = json!({"name": "New", "events": [], "includeDocuments": "true"});
    // Both configurations as they are stored, without their IDs.
    let both = async || {
        let list = "Connect_GetConnectConfigs";
        let (_, _, mut answer) = e.call(list, Method::GET, &path, Some(&token), None).await;
        let mut both = answer["configurations"].take();
        for (i, one) in both.as_array_mut().unwrap().iter_mut().enumerate() {
            let id = one.as_object_mut().unwrap().remove("connectId");
            assert_eq!(id, Some(json!((i + 1).to_string())));
        }
        assert_eq!(both.as_array().unwrap().len(), 2);
        both
    };
    for body in [new.clone(), in_capitals(&new)] {
        let (status, answer) = call(post, Method::POST, &body).await;
        assert_eq!(status, StatusCode::CREATED, "{answer}");
    }
    let created = both().await;
    assert_eq!(created[0]["includeHMAC"], "true");
    assert_eq!(created[0], created[1]);

    for id in ["1", "2"] {
        let mut body = change.clone();
        body["connectId"] = json!(id);
        if id == "2" {
            body = in_capitals(&body);
        }
        let (status, answer) = call(put, Method::PUT, &body).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let changed = both().await;
    assert_eq!(changed[0]["name"], "New");
    assert_eq!(changed[0], changed[1]);

    let refused = json!({"CONNECTID": "1", "PASSWORD": "x"});
    let got = call(put, Method::PUT, &refused).await;
    assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    let message = got.1["message"].as_str().unwrap();
    assert!(message.ends_with(": password"), "{message}");
}

#[tokio::test]
async fn doubles() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for body in [
        r#"{"status": "sent", "Status": "created"}"#,
        r#"{"Status": "created", "status": "sent"}"#,
        r#"{"status": "sent", "status": "Sent"}"#,
        r#"{"status": "sent", "Status": "sent", "STATUS": "created"}"#,
        r#"{"status": null, "Status": ""}"#,
        r#"{"documents": [{"documentId": "1", "DocumentId": 1}]}"#,
        r#"{"status": "sent", "\u0053tatus": "created"}"#,
        r#"{"status": "sent", "\u0073tatus": "created"}"#,
        r#"{"documents": [{"name": "a", "NAME": "b"}]}"#,
        r#"{"recipients": {"signers": [{"accessCode": "a", "AccessCode": null}]}}"#,
        r#"{"recipients": {"signers": [{"tabs": {"signHereTabs": [{"xPosition": "1", "XPosition": "2"}]}}]}}"#,
        // In fields that nothing here reads.
        r#"{"notification": {"useAccountDefaults": "true", "USEACCOUNTDEFAULTS": "false"}}"#,
        r#"{"madeUp": 1, "madeup": 2}"#,
        r#"{"madeUp": [{"x": {"a": 1, "a": 1.0}}]}"#,
    ] {
        let got = create(&e, &token, body).await;
        assert_code(&got, "INVALID_REQUEST_BODY");
        let message = got.1["message"].as_str().unwrap();
        assert!(!message.contains("created"), "{message}");
        // The check of the refused fields refuses it as well.
        assert!(
            matches!(
                check_fields(body.as_bytes()),
                Err(ApiError::InvalidRequestBody { .. })
            ),
            "{body}"
        );
    }
    assert_eq!(e.envelope_count().await, 0);
}

/// The Java SDK (`docusign-esign-java` 6.4.0) sends some fields in two
/// spellings with one value: the position of each tab, as here, and others
/// such as `uSigState`, which nothing here reads.
#[tokio::test]
async fn a_repeat_with_the_same_value_is_accepted() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let mut body = definition("sent");
    body["documents"] = json!([inline_doc(1, &letter_hello())]);
    body["usigState"] = json!("x");
    body["recipients"]["signers"][0]["tabs"] = json!({"signHereTabs": ["TAB"]});
    let body = body.to_string().replacen('{', r#"{"uSigState":"x","#, 1);
    let tab = r#"{"xposition":"75","yposition":"572","documentId":"1","pageNumber":"1",
        "recipientId":"1","tabLabel":"Sign","xPosition":"75","yPosition":"572"}"#;
    let with = |tab: &str| body.replace(r#""TAB""#, tab);
    let (status, summary) = create(&e, &token, &with(tab)).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    assert_eq!(summary["status"], "sent");
    let id = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    assert_eq!(e.read_recipients(id).await.len(), 1);
    assert_eq!(e.read_documents(id).await.len(), 1);
    assert_eq!(sign_here_at(&e, &token, id).await, [json!(["75", "572"])]);

    let mut others = vec![with(tab).replace(r#""usigState":"x""#, r#""usigState":"y""#)];
    for other in [r#""xPosition":"76""#, r#""xPosition":75"#] {
        others.push(with(&tab.replace(r#""xPosition":"75""#, other)));
    }
    for other in others {
        assert_ne!(other, with(tab));
        let got = create(&e, &token, &other).await;
        assert_code(&got, "INVALID_REQUEST_BODY");
    }
    assert_eq!(e.envelope_count().await, 1);
}

/// Tabs (Plan 1.4b) are read alike however their names are spelled: in a
/// create, with a recipient and in the calls for tabs alone. What those calls
/// refuse, they refuse in any case too.
#[tokio::test]
async fn tabs_in_any_case() {
    let e = env_pdf().await;
    let token = e.token_a(&e.sender_a).await;
    let at =
        |x: &str| json!({"documentId": "1", "pageNumber": "1", "xPosition": x, "yPosition": "20"});
    let mut text = at("10");
    text["tabLabel"] = json!("Label");
    text["value"] = json!("Value");
    let radio = json!({"pageNumber": "1", "xPosition": "30", "yPosition": "40", "value": "a"});
    let tabs = json!({
        "textTabs": [text],
        "signHereTabs": [{"anchorString": "Hello", "anchorXOffset": "3"}],
        "radioGroupTabs": [{"documentId": "1", "groupName": "g", "radios": [radio]}],
        "listTabs": [{
            "documentId": "1", "pageNumber": "1", "xPosition": "50", "yPosition": "60",
            "listItems": [{"text": "One", "value": "1", "selected": "true"}],
        }],
    });
    // The signer's tabs as they are answered, without what is new each time.
    async fn read(e: &Env, token: &str, id: EnvelopeId) -> Value {
        fn strip(value: &mut Value) {
            match value {
                Value::Object(fields) => {
                    fields.retain(|name, _| !["tabId", "recipientIdGuid"].contains(&name.as_str()));
                    fields.values_mut().for_each(strip);
                }
                Value::Array(items) => items.iter_mut().for_each(strip),
                _ => {}
            }
        }
        let get = ("Recipients_GetRecipientTabs", Method::GET);
        let (status, mut tabs) = e
            .on_envelope(get, id, "/recipients/1/tabs", token, None)
            .await;
        assert_eq!(status, StatusCode::OK, "{tabs}");
        strip(&mut tabs);
        tabs
    }

    let mut with_tabs = definition("created");
    with_tabs["documents"] = json!([inline_doc(1, &letter_hello())]);
    let mut without = with_tabs.clone();
    with_tabs["recipients"]["signers"][0]["tabs"] = tabs.clone();
    let usual = e.create_envelope(&token, &with_tabs).await;
    let expected = read(&e, &token, usual).await;
    for list in ["textTabs", "signHereTabs", "radioGroupTabs", "listTabs"] {
        assert_eq!(expected[list].as_array().unwrap().len(), 1, "{expected}");
    }
    let id = e.create_envelope(&token, &in_capitals(&with_tabs)).await;
    assert_eq!(read(&e, &token, id).await, expected);

    // With a recipient that is added, and alone.
    without["recipients"] = json!({});
    let id = e.create_envelope(&token, &without).await;
    let post = ("Recipients_PostRecipients", Method::POST);
    let recipients = in_capitals(&with_tabs["recipients"]);
    let (status, got) = e
        .on_envelope(post, id, "/recipients", &token, Some(&recipients))
        .await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(read(&e, &token, id).await, expected);

    without["recipients"] = json!({"signers": [person(1, 1)]});
    let id = e.create_envelope(&token, &without).await;
    let on_tabs = async |op: &str, method: Method, body: &Value| {
        let rest = "/recipients/1/tabs";
        e.on_envelope((op, method), id, rest, &token, Some(body))
            .await
    };
    let post = "Recipients_PostRecipientTabs";
    let (status, got) = on_tabs(post, Method::POST, &in_capitals(&tabs)).await;
    assert_eq!(status, StatusCode::CREATED, "{got}");
    assert_eq!(read(&e, &token, id).await, expected);

    let tab = got["textTabs"][0]["tabId"].as_str().unwrap();
    let change = in_capitals(&json!({"textTabs": [{"tabId": tab, "xPosition": "77"}]}));
    let (status, got) = on_tabs("Recipients_PutRecipientTabs", Method::PUT, &change).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    assert_eq!(item_code(&got["textTabs"][0]), "");
    let changed = read(&e, &token, id).await;
    assert_eq!(changed["textTabs"][0]["xPosition"], "77");
    assert_eq!(changed["textTabs"][0]["value"], "Value");

    let gone = in_capitals(&json!({"textTabs": [{"tabId": tab}]}));
    let (status, got) = on_tabs("Recipients_DeleteRecipientTabs", Method::DELETE, &gone).await;
    assert_eq!(status, StatusCode::OK, "{got}");
    let left = read(&e, &token, id).await;
    assert!(left.get("textTabs").is_none(), "{left}");

    // A refused list and a refused field, and two values for one name.
    for (body, field) in [
        (json!({"zipTabs": [at("10")]}), "zipTabs"),
        (
            json!({"textTabs": [{"validationPattern": "x"}]}),
            "validationPattern",
        ),
    ] {
        let got = on_tabs(post, Method::POST, &in_capitals(&body)).await;
        assert_code(&got, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
        let message = got.1["message"].as_str().unwrap();
        assert!(message.ends_with(&format!(": {field}")), "{message}");
    }
    let twice = json!({"textTabs": [{"xPosition": "1", "XPOSITION": "2"}]});
    let got = on_tabs(post, Method::POST, &twice).await;
    assert_code(&got, "INVALID_REQUEST_BODY");
    assert_eq!(read(&e, &token, id).await, left);
}

/// The tabs of a document and its `applyAnchorTabs` are refused in any case.
#[test]
fn a_documents_refused_tabs_in_any_case() {
    for (document, field) in [
        (json!({"tabs": {"textTabs": [{}]}}), "tabs"),
        (json!({"applyAnchorTabs": "false"}), "applyAnchorTabs"),
    ] {
        for check in [check_fields, check_documents_fields] {
            assert_refused(check, &json!({"documents": [{}, document]}), field);
        }
    }
}

/// Every field of a request twice, one of them as large as a file.
#[tokio::test]
async fn a_repeated_file() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let content = pdf(3_000_000);
    let with = |content: &[u8]| {
        let mut body = definition("sent");
        body["documents"] = json!([inline_doc(1, content)]);
        body
    };
    let twice = |first: Value, second: Value| {
        let (first, second) = (first.to_string(), in_capitals(&second).to_string());
        format!("{},{}", &first[..first.len() - 1], &second[1..])
    };
    let body = twice(with(&content), with(&content));
    let (status, summary) = create(&e, &token, &body).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    let id = summary["envelopeId"].as_str().unwrap().parse().unwrap();
    let documents = e.read_documents(id).await;
    assert_eq!(documents.len(), 1);
    assert!(e.read_content(&documents[0]).await == content);
    assert_eq!(e.read_recipients(id).await.len(), 1);

    let mut other = content.clone();
    *other.last_mut().unwrap() ^= 1;
    let got = create(&e, &token, &twice(with(&content), with(&other))).await;
    assert_code(&got, "INVALID_REQUEST_BODY");
    assert_eq!(e.envelope_count().await, 1);
}

/// A repeated field is refused, or ignored, as if it were there once.
#[test]
fn a_repeat_is_checked_as_one() {
    let field = "envelopeId";
    let body = br#"{"envelopeId": {"a": 1, "b": 2}, "EnvelopeId": {"b": 2, "a": 1}}"#;
    let refused = Err(ApiError::NotImplementedInThisRelease { field });
    assert_eq!(check_fields(body), refused);
    let field = IGNORED_ON_CREATE[0];
    let other = field.to_uppercase();
    let body = format!(r#"{{"{field}": {{"a": 1}}, "{other}": {{"a": 1}}}}"#);
    assert_eq!(check_fields(body.as_bytes()), Ok(vec![field]));
}

/// A create refuses a body nested too deep, in a field that nothing reads, and
/// one with too many values. The answer says nothing about what it holds.
#[tokio::test]
async fn a_body_has_limits() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let usual = definition("sent").to_string();
    let with = |value: &str| format!(r#"{{"madeUp":{value},{}"#, &usual[1..]);
    let nested = |levels: usize| with(&format!("{}{}", "[".repeat(levels), "]".repeat(levels)));
    let (status, summary) = create(&e, &token, &nested(999)).await;
    assert_eq!(status, StatusCode::CREATED, "{summary}");
    for body in [
        nested(1000),
        with(&format!("[{}1]", "1,".repeat(2_000_000))),
    ] {
        let got = create(&e, &token, &body).await;
        assert_code(&got, "INVALID_REQUEST_BODY");
        let message = "The request body is not valid JSON or a field has the wrong type.";
        assert_eq!(got.1["message"], message);
    }
    assert_eq!(e.envelope_count().await, 1);
}

/// A refused field can't hide behind a second one that asks for nothing.
#[test]
fn a_double_does_not_hide_a_refused_field() {
    for body in [
        r#"{"workflow": false, "Workflow": {"a": 1}}"#,
        r#"{"Workflow": {"a": 1}, "workflow": false}"#,
        r#"{"workflow": {"a": 1}, "\u0057orkflow": false}"#,
    ] {
        for check in [check_fields, check_update_fields, check_documents_fields] {
            assert_eq!(check(body.as_bytes()), Err(invalid(None)), "{body}");
        }
    }
}

#[tokio::test]
async fn status_in_any_case() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for (sent, answered) in [
        ("Sent", "sent"),
        ("SENT", "sent"),
        ("CREATED", "created"),
        ("Created", "created"),
    ] {
        let (status, summary) = create(&e, &token, &definition(sent).to_string()).await;
        assert_eq!(status, StatusCode::CREATED, "{summary}");
        assert_eq!(summary["status"], answered);
    }
    for refused in ["sent ", " Sent", "", "Voided", "ſent"] {
        let got = create(&e, &token, &definition(refused).to_string()).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }

    let id = e.create_envelope(&token, &definition("created")).await;
    for refused in ["sent ", "Completed", ""] {
        let body = json!({ "status": refused });
        let got = e.on_envelope(UPDATE, id, "", &token, Some(&body)).await;
        assert_code(&got, "INVALID_REQUEST_PARAMETER");
    }
    // A draft is one already: nothing happens. Then it is sent.
    for (sent, now) in [
        ("CREATED", EnvelopeStatus::Created),
        ("Sent", EnvelopeStatus::Sent),
    ] {
        let body = json!({ "status": sent });
        let (status, answer) = e.on_envelope(UPDATE, id, "", &token, Some(&body)).await;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(e.read_envelope(id).await.status, now);
    }
    // It is a draft no more, and both spellings say so.
    for sent in ["created", "CREATED"] {
        let body = json!({ "status": sent });
        let got = e.on_envelope(UPDATE, id, "", &token, Some(&body)).await;
        assert_code(&got, "ENVELOPE_INVALID_STATUS");
    }
    let body = json!({"Status": "Voided", "VoidedReason": "Because"});
    let (status, answer) = e.on_envelope(UPDATE, id, "", &token, Some(&body)).await;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let row = e.read_envelope(id).await;
    assert_eq!(row.status, EnvelopeStatus::Voided);
    assert_eq!(row.voided_reason.as_deref(), Some("Because"));
}

#[tokio::test]
async fn error_paths() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    for (body, path) in [
        (r#"{"STATUS": 1}"#, "status"),
        (
            r#"{"Recipients": {"SIGNERS": [{}, {"routingorder": []}]}}"#,
            "recipients.signers[1].routingOrder",
        ),
        (
            r#"{"Documents": [{"DocumentBase64": 1}]}"#,
            "documents[0].documentBase64",
        ),
    ] {
        let got = create(&e, &token, body).await;
        assert_code(&got, "INVALID_REQUEST_BODY");
        let message = got.1["message"].as_str().unwrap();
        assert!(message.contains(path), "{message}");
    }
    // An exact double has the path it always had: the object it is in.
    for (body, path) in [
        (r#"{"documents": [], "documents": [{}]}"#, None),
        (
            r#"{"documents": [{"remoteUrl": "", "remoteUrl": null}]}"#,
            Some("documents[0]"),
        ),
        // So has an error of type before a double or a syntax error.
        (
            r#"{"documents": 1, "status": "", "Status": ""}"#,
            Some("documents"),
        ),
        (r#"{"Documents": 1, "status": }"#, Some("documents")),
        (r#"{"Documents": [], "status": }"#, None),
    ] {
        assert_eq!(check_fields(body.as_bytes()), Err(invalid(path)), "{body}");
    }
}
