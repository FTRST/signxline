//! Plan 2.1 spec §5: an envelope made from one stored template.

use std::collections::BTreeMap;

use serde_json::{Value, json};
use signxline_core::from_template::{
    FromTemplateError, MAX_STORED_TEMPLATES, resolve, template_ids, uses_templates,
};

const ID: &str = "11111111-1111-1111-1111-111111111111";

fn template() -> Value {
    json!({
        "emailSubject": "From the template",
        "emailBlurb": "Template blurb",
        "documents": [{"documentId": "1", "name": "a.pdf"}, {"documentId": "2", "name": "b.pdf"}],
        "recipients": {
            "signers": [
                {"recipientId": "1", "roleName": "Buyer", "routingOrder": "1",
                 "tabs": {
                    "textTabs": [
                        {"tabLabel": "price", "documentId": "1", "value": "", "xPosition": "10", "yPosition": "20", "pageNumber": "1"},
                        {"tabLabel": "price", "documentId": "2", "value": "", "xPosition": "10", "yPosition": "20", "pageNumber": "1"}
                    ],
                    "signHereTabs": [
                        {"documentId": "1", "pageNumber": "1", "xPosition": "100", "yPosition": "200"}
                    ],
                    "radioGroupTabs": [
                        {"groupName": "colour", "documentId": "1", "radios": [
                            {"value": "red", "xPosition": "1", "yPosition": "1", "pageNumber": "1"},
                            {"value": "blue", "xPosition": "1", "yPosition": "9", "pageNumber": "1"}
                        ]}
                    ]
                 }},
                {"recipientId": "2", "roleName": "Seller", "name": "Sam Seller", "email": "sam@example.com"}
            ],
            "carbonCopies": [
                {"recipientId": "3", "roleName": "Copy"}
            ]
        },
        "customFields": {"textCustomFields": [{"name": "region", "value": "north"}]}
    })
}

fn templates() -> BTreeMap<String, Value> {
    BTreeMap::from([(ID.to_owned(), template())])
}

fn buyer() -> Value {
    json!({"roleName": "Buyer", "name": "Bea Buyer", "email": "bea@example.com"})
}

fn request(roles: Value) -> Value {
    json!({"templateId": ID, "templateRoles": roles, "status": "sent"})
}

fn ok(req: Value) -> signxline_core::from_template::Resolved {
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

fn signer<'a>(d: &'a Value, role: &str) -> &'a Value {
    d["recipients"]["signers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["roleName"] == role)
        .unwrap()
}

#[test]
fn which_requests_use_templates() {
    assert!(uses_templates(&json!({"templateId": ID})));
    assert!(uses_templates(&json!({"compositeTemplates": []})));
    assert!(!uses_templates(
        &json!({"templateId": null, "documents": []})
    ));
}

#[test]
fn a_filled_role_and_the_rest_left_out() {
    let r = ok(request(json!([buyer()])));
    let d = &r.definition;
    assert_eq!(d["status"], "sent");
    assert!(d.get("templateId").is_none() && d.get("templateRoles").is_none());
    assert_eq!(signer(d, "Buyer")["name"], "Bea Buyer");
    assert_eq!(signer(d, "Buyer")["email"], "bea@example.com");
    // The seller had a person in the template; the copy had none and is left out.
    assert_eq!(d["recipients"]["signers"].as_array().unwrap().len(), 2);
    assert_eq!(d["recipients"]["carbonCopies"], json!([]));
    assert_eq!(r.roles_left_out, vec!["Copy".to_owned()]);
    assert_eq!(r.templates_used, vec![ID.to_owned()]);
    assert_eq!(d["documents"], template()["documents"]);
    assert_eq!(d["emailSubject"], "From the template");
    assert_eq!(d["emailBlurb"], "Template blurb");
}

#[test]
fn the_table_of_names_and_addresses() {
    // No name, no address: left out (above), or refused when required.
    let mut t = template();
    t["recipients"]["carbonCopies"][0]["templateRequired"] = json!(true);
    let ts = BTreeMap::from([(ID.to_owned(), t)]);
    assert_eq!(
        resolve(&request(json!([buyer()])), &ts).unwrap_err(),
        FromTemplateError::InvalidUserName {
            role: "Copy".into()
        }
    );
    // An address without a name.
    assert_eq!(
        err(request(
            json!([buyer(), {"roleName": "Copy", "email": "c@example.com"}])
        )),
        FromTemplateError::InvalidUserName {
            role: "Copy".into()
        }
    );
    // A name without an address.
    assert_eq!(
        err(request(
            json!([buyer(), {"roleName": "Copy", "name": "Cee"}])
        )),
        FromTemplateError::InvalidEmail {
            role: "Copy".into()
        }
    );
    // Both: kept.
    let r = ok(request(
        json!([buyer(), {"roleName": "Copy", "name": "Cee", "email": "c@example.com"}]),
    ));
    assert_eq!(r.definition["recipients"]["carbonCopies"][0]["name"], "Cee");
    assert!(r.roles_left_out.is_empty());
}

#[test]
fn a_role_must_fit_the_template() {
    assert_eq!(
        err(request(
            json!([{"roleName": "buyer", "name": "x", "email": "x@example.com"}])
        )),
        invalid("templateRoles[0].roleName")
    );
    assert_eq!(
        err(request(json!([buyer(), buyer()]))),
        invalid("templateRoles[1].roleName")
    );
    assert_eq!(
        err(request(json!([{"name": "x"}]))),
        invalid("templateRoles[0].roleName")
    );
    // A person that differs from the template's.
    assert_eq!(
        err(request(
            json!([buyer(), {"roleName": "Seller", "name": "Someone Else"}])
        )),
        FromTemplateError::InvalidUserName {
            role: "Seller".into()
        }
    );
    // The same address in another case is the same person.
    let r = ok(request(
        json!([buyer(), {"roleName": "Seller", "email": "SAM@example.com"}]),
    ));
    assert_eq!(signer(&r.definition, "Seller")["email"], "sam@example.com");
}

#[test]
fn role_fields_replace_the_templates() {
    let mut role = buyer();
    role["clientUserId"] = json!("c-1");
    role["routingOrder"] = json!("3");
    role["accessCode"] = json!("1234");
    role["emailNotification"] = json!({"emailSubject": "Hi"});
    let r = ok(request(json!([role])));
    let b = signer(&r.definition, "Buyer");
    assert_eq!(b["clientUserId"], "c-1");
    assert_eq!(b["routingOrder"], "3");
    assert_eq!(b["accessCode"], "1234");
    assert_eq!(b["emailNotification"]["emailSubject"], "Hi");
}

#[test]
fn an_in_person_role_fills_its_host() {
    let t = json!({"recipients": {"inPersonSigners": [{"recipientId": "1", "roleName": "Host"}]}});
    let ts = BTreeMap::from([(ID.to_owned(), t)]);
    let req = request(
        json!([{"roleName": "Host", "name": "Hal", "email": "h@example.com", "inPersonSignerName": "Pat"}]),
    );
    let r = resolve(&req, &ts).unwrap();
    let h = &r.definition["recipients"]["inPersonSigners"][0];
    assert_eq!(h["hostName"], "Hal");
    assert_eq!(h["hostEmail"], "h@example.com");
    assert_eq!(h["signerName"], "Pat");
}

#[test]
fn what_the_request_may_send_beside() {
    assert_eq!(
        err(json!({"templateId": ID, "documents": []})),
        invalid("documents")
    );
    assert_eq!(
        err(json!({"templateId": ID, "recipients": {}})),
        invalid("recipients")
    );
    assert_eq!(
        err(json!({"templateRoles": [buyer()]})),
        invalid("templateRoles")
    );
    assert_eq!(err(json!({"templateId": 5})), invalid("templateId"));
    assert_eq!(
        resolve(&json!({"templateId": "other"}), &templates()).unwrap_err(),
        FromTemplateError::TemplateDoesNotExist {
            template_id: "other".into()
        }
    );
}

#[test]
fn subject_blurb_and_custom_fields() {
    let mut req = request(json!([buyer()]));
    req["emailSubject"] = json!("Mine");
    req["emailBlurb"] = json!("");
    req["customFields"] = json!({
        "textCustomFields": [{"name": "region", "value": "south"}, {"name": "deal", "value": "7"}],
        "listCustomFields": [{"name": "size", "value": "L", "listItems": ["S", "L"]}]
    });
    let d = ok(req).definition;
    assert_eq!(d["emailSubject"], "Mine");
    assert_eq!(d["emailBlurb"], "Template blurb");
    assert_eq!(
        d["customFields"]["textCustomFields"],
        json!([{"name": "region", "value": "south"}, {"name": "deal", "value": "7"}])
    );
    assert_eq!(d["customFields"]["listCustomFields"][0]["name"], "size");
}

fn with_tabs(tabs: Value) -> Value {
    let mut b = buyer();
    b["tabs"] = tabs;
    request(json!([b]))
}

#[test]
fn tabs_match_by_label_and_document() {
    let d = ok(with_tabs(
        json!({"textTabs": [{"tabLabel": "price", "value": "10"}]}),
    ))
    .definition;
    let t = &signer(&d, "Buyer")["tabs"]["textTabs"];
    assert_eq!(t[0]["value"], "10");
    assert_eq!(t[1]["value"], "10");
    let d = ok(with_tabs(
        json!({"textTabs": [{"tabLabel": "price", "documentId": "2", "value": "20"}]}),
    ))
    .definition;
    let t = &signer(&d, "Buyer")["tabs"]["textTabs"];
    assert_eq!(t[0]["value"], "");
    assert_eq!(t[1]["value"], "20");
    // Labels are compared with their case: this one has no match and no place.
    assert_eq!(
        err(with_tabs(
            json!({"textTabs": [{"tabLabel": "Price", "value": "1"}]})
        )),
        invalid("templateRoles[0].tabs.textTabs[0]")
    );
    // A label with a `*` is not a pattern.
    assert_eq!(
        err(with_tabs(
            json!({"textTabs": [{"tabLabel": "pri*", "value": "1"}]})
        )),
        invalid("templateRoles[0].tabs.textTabs[0]")
    );
}

#[test]
fn unmatched_tabs_are_added_or_left_out() {
    let r = ok(with_tabs(json!({"textTabs": [
        {"tabLabel": "extra", "documentId": "1", "pageNumber": "1", "xPosition": "5", "yPosition": "5"},
        {"value": "lost", "font": "arial"},
        {"tabLabel": "anchored", "anchorString": "/x/"}
    ]})));
    let t = signer(&r.definition, "Buyer")["tabs"]["textTabs"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(t.len(), 4);
    assert_eq!(t[2]["tabLabel"], "extra");
    assert_eq!(t[3]["tabLabel"], "anchored");
    assert_eq!(
        r.ignored,
        vec!["templateRoles[0].tabs.textTabs[1]".to_owned()]
    );
}

#[test]
fn placed_tabs_match_by_place() {
    let d = ok(with_tabs(json!({"signHereTabs": [
        {"documentId": "1", "pageNumber": "1", "xPosition": "100", "yPosition": "200", "optional": "true"},
        {"documentId": "1", "pageNumber": "2", "xPosition": "100", "yPosition": "200"}
    ]}))).definition;
    let t = signer(&d, "Buyer")["tabs"]["signHereTabs"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(t.len(), 2);
    assert_eq!(t[0]["optional"], "true");
    assert_eq!(t[1]["pageNumber"], "2");
    // A label does not match a placed tab.
    assert_eq!(
        err(with_tabs(json!({"signHereTabs": [{"tabLabel": "sig"}]}))),
        invalid("templateRoles[0].tabs.signHereTabs[0]")
    );
}

#[test]
fn radio_groups_match_by_name_and_value() {
    let d = ok(with_tabs(json!({"radioGroupTabs": [
        {"groupName": "colour", "radios": [{"value": "blue", "selected": "true"}]}
    ]})))
    .definition;
    let g = &signer(&d, "Buyer")["tabs"]["radioGroupTabs"][0];
    assert_eq!(g["radios"][1]["selected"], "true");
    assert!(g["radios"][0].get("selected").is_none());
    assert_eq!(
        err(with_tabs(
            json!({"radioGroupTabs": [{"groupName": "colour", "radios": [{"value": "green"}]}]})
        )),
        invalid("templateRoles[0].tabs.radioGroupTabs[0].radios[0]")
    );
    assert_eq!(
        err(with_tabs(
            json!({"radioGroupTabs": [{"groupName": "size", "radios": [{"value": "L"}]}]})
        )),
        invalid("templateRoles[0].tabs.radioGroupTabs[0]")
    );
}

#[test]
fn the_template_is_copied() {
    let ts = templates();
    let before = ts.clone();
    let r = resolve(
        &with_tabs(json!({"textTabs": [{"tabLabel": "price", "value": "9"}]})),
        &ts,
    )
    .unwrap();
    assert_eq!(ts, before);
    assert_eq!(
        signer(&r.definition, "Buyer")["tabs"]["textTabs"][0]["value"],
        "9"
    );
}

#[test]
fn stored_templates_named_are_limited() {
    let ok_count: Vec<Value> = (0..MAX_STORED_TEMPLATES)
        .map(|i| json!({"serverTemplates": [{"sequence": "1", "templateId": format!("t{i}")}]}))
        .collect();
    let mut many = ok_count.clone();
    // The same template twice counts once.
    many.push(json!({"serverTemplates": [{"sequence": "1", "templateId": "t0"}]}));
    assert_eq!(
        template_ids(&json!({"compositeTemplates": many}))
            .unwrap()
            .len(),
        MAX_STORED_TEMPLATES
    );
    let mut too_many = ok_count;
    too_many.push(json!({"serverTemplates": [{"sequence": "1", "templateId": "new"}]}));
    assert_eq!(
        template_ids(&json!({"compositeTemplates": too_many})).unwrap_err(),
        invalid("compositeTemplates")
    );
    assert_eq!(
        template_ids(&json!({"templateId": ID})).unwrap(),
        vec![ID.to_owned()]
    );
    assert_eq!(
        template_ids(&json!({"compositeTemplates": [{"serverTemplates": [{"sequence": "1"}]}]}))
            .unwrap_err(),
        invalid("compositeTemplates[0].serverTemplates[0].templateId")
    );
}

#[test]
fn documents_name_their_template() {
    use signxline_core::from_template::DocumentFrom;
    let r = ok(request(json!([buyer()])));
    let from: Vec<_> = r
        .documents
        .iter()
        .map(|d| (d.document_id.clone(), d.from.clone()))
        .collect();
    assert_eq!(
        from,
        ["1", "2"]
            .map(|id| (
                id.to_owned(),
                DocumentFrom::Template {
                    template_id: ID.to_owned(),
                    document_id: id.to_owned()
                }
            ))
            .to_vec()
    );
}

#[test]
fn a_role_selects_a_stored_list_item_by_value() {
    let mut stored = templates();
    let options = &mut stored.get_mut(ID).unwrap()["recipients"]["signers"][0]["tabs"]["listTabs"];
    *options = json!([{"tabLabel":"size","listItems":[
        {"value":"Small","selected":"true"},{"value":"Large"}
    ]}]);
    let choose = |value: &str| {
        let mut role = buyer();
        role["tabs"] = json!({"listTabs":[{"tabLabel":"size","value":value}]});
        request(json!([role]))
    };
    for value in ["Large", "large"] {
        let result = resolve(&choose(value), &stored).unwrap();
        let list = &signer(&result.definition, "Buyer")["tabs"]["listTabs"][0];
        assert_eq!(
            list["listItems"],
            json!([
                {"value":"Small","selected":"false"},{"value":"Large","selected":"true"}
            ])
        );
    }
    assert!(resolve(&choose("missing"), &stored).is_err());
    stored.get_mut(ID).unwrap()["recipients"]["signers"][0]["tabs"]["listTabs"][0]["listItems"]
        [0]["value"] = json!("LARGE");
    assert!(resolve(&choose("large"), &stored).is_err());
    assert!(resolve(&choose("Large"), &stored).is_ok());
}

#[test]
fn an_empty_value_clears_a_list() {
    for empty in 0..3 {
        let mut options = vec![json!({"value":"Large","selected":"true"})];
        options.extend((0..empty).map(|_| json!({"value":""})));
        let mut stored = templates();
        stored.get_mut(ID).unwrap()["recipients"]["signers"][0]["tabs"]["listTabs"] =
            json!([{"tabLabel":"size","listItems":options}]);
        let mut role = buyer();
        role["tabs"] = json!({"listTabs":[{"tabLabel":"size","value":""}]});
        let result = resolve(&request(json!([role])), &stored).unwrap();
        let list = &signer(&result.definition, "Buyer")["tabs"]["listTabs"][0];
        let items = list["listItems"].as_array().unwrap();
        assert_eq!(items.len(), empty + 1);
        assert!(items.iter().all(|o| o["selected"] == "false"), "{items:?}");
    }
}
