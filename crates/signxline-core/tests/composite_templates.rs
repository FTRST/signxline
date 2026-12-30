//! Plan 2.1 spec §6: an envelope made from composite templates.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use signxline_core::from_template::{
    DocumentFrom, FromTemplateError, MAX_COMPOSITE_TEMPLATES, Resolved, resolve,
};

const T1: &str = "11111111-1111-1111-1111-111111111111";
const T2: &str = "22222222-2222-2222-2222-222222222222";
const T3: &str = "33333333-3333-3333-3333-333333333333";

fn templates() -> BTreeMap<String, Value> {
    BTreeMap::from([
        (
            T1.to_owned(),
            json!({
                "emailSubject": "T1 subject",
                "documents": [{"documentId": "1", "name": "agreement.pdf"}],
                "recipients": {"signers": [
                    {"recipientId": "9", "roleName": "Client", "routingOrder": "1",
                     "tabs": {"signHereTabs": [
                        {"documentId": "1", "pageNumber": "1", "xPosition": "10", "yPosition": "10", "recipientId": "9"}
                     ]}}
                ]},
                "customFields": {"textCustomFields": [{"name": "region", "value": "north"}]}
            }),
        ),
        (
            T2.to_owned(),
            json!({
                "emailSubject": "T2 subject",
                "documents": [{"documentId": "7", "name": "order.pdf"}],
                "recipients": {"signers": [
                    {"recipientId": "4", "roleName": "Client",
                     "tabs": {"textTabs": [
                        {"tabLabel": "qty", "documentId": "7", "pageNumber": "1", "xPosition": "5", "yPosition": "5"}
                     ]}},
                    {"recipientId": "5", "roleName": "Approver", "routingOrder": "2",
                     "tabs": {"signHereTabs": [
                        {"documentId": "7", "pageNumber": "1", "xPosition": "50", "yPosition": "50"}
                     ]}}
                ]}
            }),
        ),
        (
            T3.to_owned(),
            json!({
                "documents": [{"documentId": "1", "name": "a.pdf"}, {"documentId": "2", "name": "b.pdf"}],
                "recipients": {"signers": [{"recipientId": "1", "roleName": "Client"}]}
            }),
        ),
    ])
}

fn ok(req: Value) -> Resolved {
    resolve(&req, &templates()).expect("resolves")
}

fn err(req: Value) -> FromTemplateError {
    resolve(&req, &templates()).expect_err("refused")
}

fn invalid(path: &str) -> FromTemplateError {
    FromTemplateError::InvalidRequestParameter {
        path: path.to_owned(),
    }
}

fn john(id: &str) -> Value {
    json!({"email": "johndoe@example.com", "name": "John Doe", "recipientId": id, "roleName": "Client"})
}

fn server(seq: &str, id: &str) -> Value {
    json!({"sequence": seq, "templateId": id})
}

fn inline(seq: &str, signers: Value) -> Value {
    json!({"sequence": seq, "recipients": {"signers": signers}})
}

fn signers(r: &Resolved) -> &Vec<Value> {
    r.definition["recipients"]["signers"].as_array().unwrap()
}

/// The shape of the documentation's example: a sent document with a server
/// and an inline template, a server template's document, and a sent
/// document with an inline template only.
#[test]
fn the_documented_example_shape() {
    let r = ok(json!({
        "emailSubject": "Please sign",
        "status": "sent",
        "compositeTemplates": [
            {"compositeTemplateId": "c1",
             "document": {"documentId": "1", "name": "Client Agreement.pdf"},
             "serverTemplates": [server("1", T1)],
             "inlineTemplates": [inline("2", json!([john("1")]))]},
            {"serverTemplates": [server("1", T2)],
             "inlineTemplates": [inline("2", json!([
                john("1"),
                {"email": "ben@example.com", "name": "Ben Sellen", "recipientId": "2", "roleName": "Approver"}
             ]))]},
            {"document": {"documentId": "3", "name": "OrderForm.pdf"},
             "inlineTemplates": [inline("2", json!([{
                "email": "johndoe@example.com", "name": "John Doe", "recipientId": "1", "roleName": "Client",
                "tabs": {"textTabs": [{"tabLabel": "note", "xPosition": "1", "yPosition": "1", "pageNumber": "1"}]}
             }]))]}
        ]
    }));
    let d = &r.definition;
    assert!(d.get("compositeTemplates").is_none());
    assert_eq!(d["emailSubject"], "Please sign");
    let docs: Vec<_> = d["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| (x["documentId"].clone(), x["name"].clone()))
        .collect();
    assert_eq!(
        docs,
        vec![
            (json!("1"), json!("Client Agreement.pdf")),
            (json!("2"), json!("order.pdf")),
            (json!("3"), json!("OrderForm.pdf")),
        ]
    );
    assert_eq!(
        r.documents
            .iter()
            .map(|s| s.from.clone())
            .collect::<Vec<_>>(),
        vec![
            DocumentFrom::Request {
                item: 0,
                composite_template_id: Some("c1".into()),
                document_id: "1".into()
            },
            DocumentFrom::Template {
                template_id: T2.into(),
                document_id: "7".into()
            },
            DocumentFrom::Request {
                item: 2,
                composite_template_id: None,
                document_id: "3".into()
            },
        ]
    );
    // John Doe at routing order 1 is one recipient in all three items.
    let s = signers(&r);
    assert_eq!(s.len(), 2, "{s:#?}");
    let client = &s[0];
    assert_eq!(client["recipientId"], "1");
    assert_eq!(client["name"], "John Doe");
    let tabs = &client["tabs"];
    assert_eq!(tabs["signHereTabs"][0]["documentId"], "1");
    // The tab's own recipientId follows the new ID.
    assert_eq!(tabs["signHereTabs"][0]["recipientId"], "1");
    assert_eq!(tabs["textTabs"][0]["tabLabel"], "qty");
    assert_eq!(tabs["textTabs"][0]["documentId"], "2");
    assert_eq!(tabs["textTabs"][1]["tabLabel"], "note");
    assert_eq!(tabs["textTabs"][1]["documentId"], "3");
    let approver = &s[1];
    assert_eq!(approver["recipientId"], "2");
    assert_eq!(approver["name"], "Ben Sellen");
    assert_eq!(approver["tabs"]["signHereTabs"][0]["documentId"], "2");
    assert_eq!(r.templates_used, vec![T1.to_owned(), T2.to_owned()]);
    assert!(r.roles_left_out.is_empty());
}

#[test]
fn templates_apply_by_sequence() {
    let named = |name: &str| json!([{"roleName": "Client", "name": name, "email": "c@example.com", "recipientId": "1"}]);
    // The later sequence wins, whatever the order in the request.
    let r = ok(json!({"compositeTemplates": [{
        "inlineTemplates": [inline("2", named("Late")), inline("1", named("Early"))]
    }]}));
    assert_eq!(signers(&r)[0]["name"], "Late");
    // Of two with the same number, the server template comes first, so the
    // inline one's values stay.
    let r = ok(json!({"compositeTemplates": [{
        "inlineTemplates": [inline("1", named("Inline"))],
        "serverTemplates": [server("1", T1)]
    }]}));
    assert_eq!(signers(&r).len(), 1);
    assert_eq!(signers(&r)[0]["name"], "Inline");
    // Numbers are taken too.
    let r = ok(json!({"compositeTemplates": [{
        "inlineTemplates": [{"sequence": 3, "recipients": {"signers": named("N")}}]
    }]}));
    assert_eq!(signers(&r)[0]["name"], "N");
    for bad in [
        json!("0"),
        json!("x"),
        json!(""),
        json!(-1),
        json!(1.5),
        Value::Null,
    ] {
        assert_eq!(
            err(json!({"compositeTemplates": [{"inlineTemplates": [
                {"sequence": bad, "recipients": {"signers": named("N")}}
            ]}]})),
            invalid("compositeTemplates[0].inlineTemplates[0].sequence"),
        );
    }
}

#[test]
fn the_document_of_an_item() {
    // Without `document`, the first template in sequence with documents.
    let r = ok(json!({"compositeTemplates": [{
        "serverTemplates": [server("2", T1), server("1", T3)],
        "inlineTemplates": [inline("3", json!([john("1")]))]
    }]}));
    let names: Vec<_> = r.definition["documents"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].clone())
        .collect();
    assert_eq!(names, vec![json!("a.pdf"), json!("b.pdf")]);
    // A `document` beside a server template of two documents would lose
    // tabs.
    assert_eq!(
        err(json!({"compositeTemplates": [{
            "document": {"documentId": "9", "name": "x.pdf"},
            "serverTemplates": [server("1", T3)]
        }]})),
        invalid("compositeTemplates[0].serverTemplates[0]")
    );
    // A tab naming a document the item lacks.
    assert_eq!(
        err(json!({"compositeTemplates": [{
            "serverTemplates": [server("1", T1)],
            "inlineTemplates": [inline("2", json!([{
                "roleName": "Client", "name": "J", "email": "j@example.com",
                "tabs": {"textTabs": [{"tabLabel": "x", "documentId": "8", "xPosition": "1", "yPosition": "1"}]}
            }]))]
        }]})),
        invalid("compositeTemplates[0].documentId")
    );
    // A tab naming no document goes onto the item's only document.
    let r = ok(json!({"compositeTemplates": [
        {"inlineTemplates": [inline("1", json!([john("1")]))],
         "document": {"documentId": "5", "name": "first.pdf"}},
        {"serverTemplates": [server("1", T2)],
         "inlineTemplates": [inline("2", json!([{
            "roleName": "Witness", "name": "W", "email": "w@example.com",
            "tabs": {"textTabs": [{"tabLabel": "w", "xPosition": "1", "yPosition": "1", "pageNumber": "1"}]}
         }]))]}
    ]}));
    let witness = signers(&r)
        .iter()
        .find(|s| s["roleName"] == "Witness")
        .unwrap();
    assert_eq!(witness["tabs"]["textTabs"][0]["documentId"], "2");
    // With `document`, every tab of the item goes onto it.
    let r = ok(json!({"compositeTemplates": [{
        "document": {"documentId": "42", "name": "mine.pdf"},
        "serverTemplates": [server("1", T1)],
        "inlineTemplates": [inline("2", json!([john("1")]))]
    }]}));
    assert_eq!(r.definition["documents"][0]["documentId"], "1");
    assert_eq!(signers(&r)[0]["tabs"]["signHereTabs"][0]["documentId"], "1");
    // The ID inside `htmlDefinition` names the document: it follows the new
    // one when it named the old one, and is left for the check otherwise.
    for (inner, after) in [
        (json!("42"), json!("1")),
        (json!(42), json!("1")),
        (json!("7"), json!("7")),
    ] {
        let r = ok(json!({"compositeTemplates": [{
            "document": {"documentId": "42", "name": "mine",
                "htmlDefinition": {"source": "<p>x</p>", "documentId": inner}},
            "inlineTemplates": [inline("1", json!([john("1")]))]
        }]}));
        let doc = &r.definition["documents"][0];
        assert_eq!(doc["htmlDefinition"]["documentId"], after, "{inner}");
        assert_eq!(doc["htmlDefinition"]["source"], "<p>x</p>");
    }
}

#[test]
fn recipients_join_when_equal() {
    let person = |order: &str, client: Option<&str>| {
        let mut p = json!({"roleName": "Client", "name": "J", "email": "j@example.com", "routingOrder": order});
        if let Some(c) = client {
            p["clientUserId"] = json!(c);
        }
        json!({"inlineTemplates": [inline("1", json!([p]))]})
    };
    // Another routing order is another recipient.
    let r = ok(json!({"compositeTemplates": [person("1", None), person("2", None)]}));
    let ids: Vec<_> = signers(&r)
        .iter()
        .map(|s| s["recipientId"].clone())
        .collect();
    assert_eq!(ids, vec![json!("1"), json!("2")]);
    // One value fills the other's gap.
    let r = ok(json!({"compositeTemplates": [person("1", None), person("1", Some("a"))]}));
    assert_eq!(signers(&r).len(), 1);
    assert_eq!(signers(&r)[0]["clientUserId"], "a");
    // Two different values can't be joined.
    assert_eq!(
        err(json!({"compositeTemplates": [person("1", Some("a")), person("1", Some("b"))]})),
        invalid("compositeTemplates[1].recipients.signers.clientUserId")
    );
}

#[test]
fn names_and_addresses_after_joining() {
    // A role left unfilled in two items is named once.
    let r = ok(json!({"compositeTemplates": [
        {"serverTemplates": [server("1", T3)]},
        {"serverTemplates": [server("1", T3)]}
    ]}));
    assert_eq!(r.roles_left_out, vec!["Client".to_owned()]);
    assert_eq!(r.definition["recipients"], json!({}));
    assert_eq!(r.templates_used, vec![T3.to_owned()]);
    // Only an address: a bad name.
    assert_eq!(
        err(
            json!({"compositeTemplates": [{"inlineTemplates": [inline("1", json!([
                {"roleName": "X", "email": "x@example.com"}
            ]))]}]})
        ),
        FromTemplateError::InvalidUserName { role: "X".into() }
    );
    // A required role left unfilled.
    assert_eq!(
        err(
            json!({"compositeTemplates": [{"inlineTemplates": [inline("1", json!([
                {"roleName": "R", "templateRequired": true}
            ]))]}]})
        ),
        FromTemplateError::InvalidUserName { role: "R".into() }
    );
}

#[test]
fn a_role_keeps_its_kind() {
    assert_eq!(
        err(json!({"compositeTemplates": [{
            "serverTemplates": [server("1", T1)],
            "inlineTemplates": [{"sequence": "2", "recipients": {"carbonCopies": [
                {"roleName": "Client", "name": "J", "email": "j@example.com"}
            ]}}]
        }]})),
        invalid("compositeTemplates[0].inlineTemplates[0].recipients.carbonCopies[0].roleName")
    );
}

#[test]
fn the_top_of_the_request() {
    let item = json!({"serverTemplates": [server("1", T1)], "inlineTemplates": [inline("2", json!([john("1")]))]});
    for field in ["documents", "recipients", "templateId", "templateRoles"] {
        let mut req = json!({"compositeTemplates": [item.clone()]});
        req[field] = json!([]);
        assert_eq!(err(req), invalid(field));
    }
    // Custom fields at the top are ignored and logged; the templates' stay.
    let r = ok(json!({
        "compositeTemplates": [item.clone()],
        "customFields": {"textCustomFields": [{"name": "region", "value": "south"}]}
    }));
    assert_eq!(r.ignored, vec!["customFields".to_owned()]);
    assert_eq!(
        r.definition["customFields"]["textCustomFields"][0]["value"],
        "north"
    );
    // Without a subject at the top, the last one applied.
    let r = ok(json!({"compositeTemplates": [
        item.clone(),
        {"inlineTemplates": [{"sequence": "1", "envelope": {"emailSubject": "Inline subject"}}]}
    ]}));
    assert_eq!(r.definition["emailSubject"], "Inline subject");
    let r = ok(json!({"compositeTemplates": [item.clone()]}));
    assert_eq!(r.definition["emailSubject"], "T1 subject");
    // Inline custom fields replace earlier ones of the same name.
    let r = ok(json!({"compositeTemplates": [{
        "serverTemplates": [server("1", T1)],
        "inlineTemplates": [{"sequence": "2", "customFields": {"textCustomFields": [{"name": "region", "value": "east"}]}}]
    }]}));
    assert_eq!(
        r.definition["customFields"]["textCustomFields"][0]["value"],
        "east"
    );
    assert_eq!(
        err(json!({"compositeTemplates": [{"pdfMetaDataTemplateSequence": "1"}]})),
        invalid("compositeTemplates[0].pdfMetaDataTemplateSequence")
    );
    assert_eq!(
        err(json!({"compositeTemplates": [{"serverTemplates": [server("1", "missing")]}]})),
        FromTemplateError::TemplateDoesNotExist {
            template_id: "missing".into()
        }
    );
}

#[test]
fn composite_items_are_limited() {
    let item = json!({"inlineTemplates": [inline("1", json!([john("1")]))]});
    let r = ok(json!({"compositeTemplates": vec![item.clone(); MAX_COMPOSITE_TEMPLATES]}));
    assert_eq!(signers(&r).len(), 1);
    assert_eq!(
        err(json!({"compositeTemplates": vec![item; MAX_COMPOSITE_TEMPLATES + 1]})),
        invalid("compositeTemplates")
    );
}

fn inline_item(id: &str) -> Value {
    json!({"document":{"documentId":"7","assignTabsToRecipientId":id,"transformPdfFields":"true"},
 "inlineTemplates":[{"sequence":"1","recipients":{"signers":[{"recipientId":id,"name":"A","email":"a@example.test","excludedDocuments":["7"]}]}}]})
}

fn compose(items: Vec<Value>) -> Result<Value, FromTemplateError> {
    resolve(&json!({"compositeTemplates":items}), &templates()).map(|r| r.definition)
}

#[test]
fn assignments_follow_join() {
    let d = compose(vec![inline_item("9"), inline_item("3")]).unwrap();
    assert_eq!(d["documents"][1]["assignTabsToRecipientId"], "1");
}

#[test]
fn unknown_or_dropped_assignment() {
    let mut item = inline_item("9");
    item["document"]["assignTabsToRecipientId"] = json!("8");
    assert!(compose(vec![item.clone()]).is_err());
    item["inlineTemplates"][0]["recipients"]["signers"][0] =
        json!({"recipientId":"8","roleName":"absent"});
    assert!(compose(vec![item.clone(), inline_item("2")]).is_err());
    item["document"]["transformPdfFields"] = json!("false");
    assert!(
        compose(vec![item]).unwrap()["documents"][0]
            .get("assignTabsToRecipientId")
            .is_none()
    );
}

#[test]
fn distinct_guests() {
    let item = |guest: &str| json!({"inlineTemplates":[{"sequence":1,"recipients":{"inPersonSigners":[{"hostName":"H","hostEmail":"h@example.test","signerName":guest}]}}]});
    assert_eq!(
        compose(vec![item("A"), item("B")]).unwrap()["recipients"]["inPersonSigners"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn duplicate_local_document() {
    let err=compose(vec![json!({"inlineTemplates":[{"sequence":1,"documents":[{"documentId":"7"},{"documentId":7}]}]})]).unwrap_err();
    assert!(
        matches!(err,FromTemplateError::InvalidRequestParameter{path} if path.ends_with("documents[1].documentId"))
    );
}

#[test]
fn replacement_overlay() {
    let item = json!({
        "document":{"documentId":"8"},
        "serverTemplates":[server("1",T2)],
        "inlineTemplates":[{"sequence":2,"recipients":{"signers":[{
            "roleName":"Client","name":"A","email":"a@example.test",
            "tabs":{"textTabs":[{"documentId":"8","tabLabel":"qty","value":"4"}]}
        }]}}]
    });
    let d = compose(vec![item]).unwrap();
    assert_eq!(
        d["recipients"]["signers"][0]["tabs"]["textTabs"][0]["value"],
        "4"
    );
}

#[test]
fn joined_visibility() {
    let d = compose(vec![inline_item("9"), inline_item("3")]).unwrap();
    assert_eq!(
        d["recipients"]["signers"][0]["excludedDocuments"],
        json!(["1", "2"])
    );
    let mut item = inline_item("9");
    item["inlineTemplates"][0]["recipients"]["signers"]
        .as_array_mut()
        .unwrap()
        .push(json!({"recipientId":"2","name":"A","email":"a@example.test"}));
    assert!(compose(vec![item]).is_err());
}

#[test]
fn expansion_stops_at_request_limit() {
    let mut ts = templates();
    ts.get_mut(T1).unwrap()["recipients"]["signers"][0]["tabs"] = json!({});
    ts.get_mut(T1).unwrap()["recipients"]["signers"][0]["tabs"]["textTabs"] = json!(vec![
            json!({"tabLabel":"x"});
            signxline_core::tabs::MAX_TABS_PER_REQUEST
        ]);
    let item = json!({"serverTemplates":[{"sequence":1,"templateId":T1}]});
    assert!(resolve(&json!({"compositeTemplates":[item,item]}), &ts).is_err());
}

#[test]
fn stored_limit_precedes_later_invalid_id() {
    use signxline_core::from_template::{MAX_STORED_TEMPLATES, template_ids};
    let mut servers: Vec<_> = (0..=MAX_STORED_TEMPLATES)
        .map(|i| json!({"templateId":i.to_string()}))
        .collect();
    servers.push(json!({}));
    assert!(
        matches!(template_ids(&json!({"compositeTemplates":[{"serverTemplates":servers}]})),Err(FromTemplateError::InvalidRequestParameter{path}) if path=="compositeTemplates")
    );
}

#[test]
fn stored_assignment_follows_role_overlay() {
    let mut ts = templates();
    ts.get_mut(T1).unwrap()["documents"][0]["assignTabsToRecipientId"] = json!("9");
    let request = json!({"compositeTemplates":[{
        "serverTemplates":[server("1", T1)],
        "inlineTemplates":[{"sequence":"2","recipients":{"signers":[{
            "roleName":"Client","recipientId":"5","name":"A","email":"a@example.test"
        }]}}]
    }]});
    let resolved = resolve(&request, &ts).unwrap();
    assert_eq!(
        resolved.definition["documents"][0]["assignTabsToRecipientId"],
        "1"
    );
}

#[test]
fn composite_documents_and_recipients_are_bounded() {
    use signxline_core::envelope::MAX_ITEMS;
    let documents: Vec<_> = (1..=MAX_ITEMS).map(|i| json!({"documentId":i})).collect();
    let docs = json!({"inlineTemplates":[{"sequence":1,"documents":documents}]});
    assert!(compose(vec![docs, inline_item("1")]).is_err());
    let people = vec![json!({"name":"A","email":"a@example.test"}); MAX_ITEMS];
    let item = json!({"inlineTemplates":[{"sequence":1,"recipients":{"signers":people}}]});
    assert!(compose(vec![item, inline_item("1")]).is_err());
}

#[test]
fn single_template_drops_the_assignment_of_a_left_out_role() {
    let make = |assign: &str, transform: bool, roles: Value| {
        let template = json!({
            "documents": [
                {"documentId": "1", "name": "a.pdf"},
                {"documentId": "2", "name": "b.pdf", "transformPdfFields": transform,
                 "assignTabsToRecipientId": assign}
            ],
            "recipients": {"signers": [
                {"recipientId": "1", "roleName": "Buyer"},
                {"recipientId": "2", "roleName": "Witness"}
            ]}
        });
        resolve(
            &json!({"templateId": T1, "templateRoles": roles}),
            &BTreeMap::from([(T1.to_owned(), template)]),
        )
    };
    let buyer = json!([{"roleName": "Buyer", "name": "A", "email": "a@example.test"}]);
    let assigned = |r: Resolved| r.definition["documents"][1]["assignTabsToRecipientId"].clone();
    assert_eq!(assigned(make("1", true, buyer.clone()).unwrap()), "1");
    assert_eq!(
        assigned(make("2", false, buyer.clone()).unwrap()),
        Value::Null
    );
    // The buyer would get the fields meant for the witness.
    assert_eq!(
        make("2", true, buyer).unwrap_err(),
        FromTemplateError::InvalidRequestParameter {
            path: "documents[1].assignTabsToRecipientId".into()
        }
    );
    // Nobody is left who could get them.
    assert_eq!(assigned(make("2", true, json!([])).unwrap()), Value::Null);
}

#[test]
fn two_groups_of_one_name_differ() {
    let item = |id: &str| {
        json!({"document":{"documentId":"1","name":"Terms"},
 "inlineTemplates":[inline("1",json!([{"recipientId":"1","name":"Review","signingGroupId":id}]))]})
    };
    let r = ok(json!({"compositeTemplates":[item("1"),item("2"),item("1")]}));
    assert_eq!(signers(&r).len(), 2);
}

#[test]
fn signers_are_numbered_before_copies() {
    let people = json!({
        "carbonCopies": [{"name": "Cora", "email": "cora@example.org", "recipientId": "2"}],
        "signers": [{"name": "Sam", "email": "sam@example.org", "recipientId": "1"}],
    });
    let r = ok(json!({"compositeTemplates": [{
        "inlineTemplates": [{"sequence": "1", "recipients": people}],
        "document": {"documentId": "1", "name": "a.pdf"},
    }]}));
    let recipients = &r.definition["recipients"];
    assert_eq!(recipients["signers"][0]["recipientId"], "1");
    assert_eq!(recipients["carbonCopies"][0]["recipientId"], "2");
}

#[test]
fn joined_numbers_and_checks_must_agree() {
    let person = |number: &str, workflow: &str| json!({"inlineTemplates":[inline("1",json!([{"roleName":"Client","name":"Jo","deliveryMethod":"SMS","phoneNumber":{"countryCode":"1","number":number},"identityVerification":{"workflowId":workflow}}]))]});
    let request =
        |n: &str, w: &str| json!({"compositeTemplates":[person("4155550100","a"),person(n,w)]});
    assert_eq!(signers(&ok(request("415-555-0100", "a"))).len(), 1);
    assert_eq!(
        err(request("4155550101", "a")),
        invalid("compositeTemplates[1].recipients.signers.phoneNumber")
    );
    assert_eq!(
        err(request("4155550100", "b")),
        invalid("compositeTemplates[1].recipients.signers.identityVerification")
    );
}
