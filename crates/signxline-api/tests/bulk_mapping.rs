mod common;
use axum::http::Method;
use common::{account_path, env, on_both_databases, on_postgres};
use serde_json::json;
on_both_databases! {draft_link,role_or_id,mapping_errors,}
async fn draft_link() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let path = account_path(e.a.id, "/envelopes");
    for linked in [false, true] {
        let mut body = json!({"status":"created","emailSubject":"Draft","recipients":{"signers":[{"recipientId":1,"roleName":"Signer"}],"carbonCopies":[{"recipientId":"2","roleName":"Copy","name":"Ada"}]}});
        let code = if linked {
            body["customFields"] =
                json!({"textCustomFields":[{"name":"mailingListId","value":"x"}]});
            "NOT_IMPLEMENTED_IN_THIS_RELEASE"
        } else {
            "ENVELOPE_IS_INCOMPLETE"
        };
        let id = e.create_envelope(&token, &body).await;
        let (_, v) = e
            .on_envelope(
                ("Recipients_GetRecipients", Method::GET),
                id,
                "/recipients",
                &token,
                None,
            )
            .await;
        assert_eq!(v["signers"][0]["roleName"], "Signer", "{v}");
        assert_eq!(v["carbonCopies"][0]["roleName"], "Copy");
        let (_, v) = e
            .on_envelope(
                ("Envelopes_PutEnvelope", Method::PUT),
                id,
                "",
                &token,
                Some(&json!({"status":"sent"})),
            )
            .await;
        assert_eq!(v["errorCode"], code, "{v}");
        body["status"] = json!("sent");
        let (_, _, v) = e
            .call(
                "Envelopes_PostEnvelopes",
                Method::POST,
                &path,
                Some(&token),
                Some(&body),
            )
            .await;
        assert_eq!(v["errorCode"], code, "{v}");
    }
}

async fn role_or_id() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let source=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Draft","documents":[common::inline_doc(1,&common::pdf(512))],"recipients":{"signers":[{"recipientId":1,"roleName":"Signer"}],"carbonCopies":[{"recipientId":2,"roleName":"Cc"}]}})).await;
    for roles in [true, false] {
        let mut a = json!({"name":"Ada","email":"ada@example.test"});
        let mut b = json!({"name":"Bob","email":"bob@example.test"});
        if roles {
            a["roleName"] = json!("SIGNER");
            b["roleName"] = json!("cc");
        } else {
            a["recipientId"] = json!(1);
            b["recipientId"] = json!("2");
        }
        let good = json!({"recipients":[b,a]});
        let mut tabs = good.clone();
        tabs["recipients"][1]["tabs"] = json!([{"tabLabel":"missing","initialValue":1}]);
        for valid in [true, false] {
            let copies = if valid {
                json!([good])
            } else {
                json!([good,{"recipients":[a]},tabs])
            };
            let (_, _, list) = e
                .call(
                    "BulkSendV2CRUD_PostBulkSendList",
                    Method::POST,
                    &account_path(e.a.id, "/bulk_send_lists"),
                    Some(&token),
                    Some(&json!({"name":"test","bulkCopies":copies})),
                )
                .await;
            let id = list["listId"].as_str().unwrap_or_else(|| panic!("{list}"));
            let (status, _, v) = e
                .call(
                    "BulkSendV2Test_PostBulkSendTestRequest",
                    Method::POST,
                    &account_path(e.a.id, &format!("/bulk_send_lists/{id}/test")),
                    Some(&token),
                    Some(&json!({"envelopeOrTemplateId":source.to_string()})),
                )
                .await;
            assert_eq!(status, 201, "{v}");
            assert_eq!(v["canBeSent"], valid, "{v}");
            if !valid {
                assert_eq!(
                    v["validationErrors"],
                    json!([
                        "BULK_SEND_RECIPIENT_ID_DOES_NOT_EXIST_IN_ENVELOPE",
                        "BULK_SEND_TAB_LABEL_DOES_NOT_EXIST_IN_ENVELOPE"
                    ])
                );
                for (i, n) in ["2", "3"].iter().enumerate() {
                    assert!(v["validationErrorDetails"][i].as_str().unwrap().contains(n));
                }
            }
        }
    }
}

async fn mapping_errors() {
    let e = env().await;
    let token = e.token_a(&e.sender_a).await;
    let person = json!({"recipientId":1,"name":"Ada","email":"ada@example.test"});
    let good = json!({"recipients":[person]});
    let mut copies = vec![
        json!({"recipients":[{"recipientId":2,"name":"Ada","email":"ada@example.test"}]}),
        json!({"recipients":[person],"customFields":[{"name":"unknown","value":"blue"}]}),
        json!({"recipients":[person],"customFields":[{"name":"Colour","value":"red"}]}),
        json!({"recipients":[person],"customFields":[{"name":"mailingListId","value":"x"}]}),
        json!({"recipients":[person],"emailBlurb":"a".repeat(10001)}),
    ];
    copies.resize(102, copies[0].clone());
    copies.insert(0, good);
    let (_, _, list) = e
        .call(
            "BulkSendV2CRUD_PostBulkSendList",
            Method::POST,
            &account_path(e.a.id, "/bulk_send_lists"),
            Some(&token),
            Some(&json!({"name":"Checks","bulkCopies":copies})),
        )
        .await;
    let list_id = list["listId"].as_str().unwrap();
    let path = account_path(e.a.id, &format!("/bulk_send_lists/{list_id}/test"));
    let id=e.create_envelope(&token,&json!({"status":"created","emailSubject":"Draft","documents":[common::inline_doc(1,&common::pdf(512))],"recipients":{"signers":[{"recipientId":1,"roleName":"Signer"}]},"customFields":{"listCustomFields":[{"fieldId":1,"name":"Colour","listItems":["blue"]}]}})).await;
    let op = "BulkSendV2Test_PostBulkSendTestRequest";
    for (method, operation, value) in [
        (Method::POST, "CustomFields_PostCustomFields", "wrong"),
        (Method::PUT, "CustomFields_PutCustomFields", list_id),
    ] {
        let (status,v)=e.on_envelope((operation,method),id,"/custom_fields",&token,Some(&json!({"textCustomFields":[{"name":"mailingListId","fieldId":2,"value":value}]}))).await;
        assert!(status.is_success(), "{v}");
        let (_, _, v) = e
            .call(
                op,
                Method::POST,
                &path,
                Some(&token),
                Some(&json!({"envelopeOrTemplateId":id.to_string()})),
            )
            .await;
        if value == "wrong" {
            assert_eq!(v["validationErrors"], json!(["INVALID_REQUEST_PARAMETER"]));
            continue;
        }
        assert_eq!(v["validationErrors"].as_array().unwrap().len(), 100);
        assert_eq!(
            v["validationErrors"][0],
            "BULK_SEND_RECIPIENT_ID_DOES_NOT_EXIST_IN_ENVELOPE"
        );
        for i in 1..5 {
            assert_eq!(v["validationErrors"][i], "INVALID_REQUEST_PARAMETER");
        }
    }
    for flag in [json!(true), json!("true")] {
        let (_, _, v) = e
            .call(
                op,
                Method::POST,
                &path,
                Some(&token),
                Some(
                    &json!({"envelopeOrTemplateId":id.to_string(),"enableIncludeInBulkSend":flag}),
                ),
            )
            .await;
        assert_eq!(v["errorCode"], "NOT_IMPLEMENTED_IN_THIS_RELEASE", "{v}");
        assert!(
            v["message"]
                .as_str()
                .unwrap()
                .contains("enableIncludeInBulkSend")
        );
    }
}
