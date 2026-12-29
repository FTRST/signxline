mod common;
use axum::http::Method;
use common::rest::{inline_doc, on_both_databases, on_postgres, pdf};
use serde_json::json;

on_both_databases! {copy_mail,}
async fn copy_mail() {
    let s = common::signing().await;
    let draft = json!({
        "status":"created","emailSubject":"Draft","documents":[inline_doc(1,&pdf::letter_hello())],
        "recipients":{"certifiedDeliveries":[{
            "recipientId":1,"roleName":"Reader","note":"Personal",
            "emailNotification":{"emailSubject":"Builtin","emailBody":"Body"}
        }]}
    });
    let source = s.rest(Method::POST, "/envelopes", &draft).await;
    let copies = json!({"name":"test","bulkCopies":[{
        "emailSubject":"Copy","emailBlurb":"New body",
        "recipients":[{"recipientId":1,"name":"Reader","email":"reader@example.test"}]
    }]});
    let list = s.rest(Method::POST, "/bulk_send_lists", &copies).await;
    s.rest(
        Method::POST,
        &format!("/bulk_send_lists/{}/send", list["listId"].as_str().unwrap()),
        &json!({"envelopeOrTemplateId":source["envelopeId"]}),
    )
    .await;
    let job = s.env.faults.enqueued("bulk.copy").remove(0).1;
    signxline_api::jobs::bulk_job(&s.env.api, &job.payload, false)
        .await
        .unwrap();
    let child = job.payload["childId"].as_str().unwrap().parse().unwrap();
    let row = s.recipients(child).await.remove(0);
    assert_eq!((row.email_subject, row.email_body), (None, None));
    assert_eq!(row.note.as_deref(), Some("Personal"));
    let mails = s.mails().await;
    assert_eq!(mails.len(), 1);
    assert_eq!(mails[0].subject, "Copy");
    assert!(mails[0].text.contains("New body"));
}
