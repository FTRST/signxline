use super::*;
use signxline_core::{
    EnvelopeId, RecipientIdGuid, TabId, conditions::choose, envelope::RecipientStatus,
    secret::Secret, tabs::TabProps,
};
use signxline_store::TabOrigin;

const APPROVAL: &str = "ApproveWhenChecked";

fn person(id: u32, order: u32) -> RecipientRow {
    RecipientRow {
        delivery: Default::default(),
        access_result: None,
        phone_result: None,
        final_proof: None,
        phone: None,
        also: None,
        check: None,
        group: None,
        template_required: None,
        envelope_id: EnvelopeId::new(),
        recipient_id: id,
        recipient_id_guid: RecipientIdGuid::new(),
        kind: RecipientKind::Signer,
        routing_order: order,
        name: format!("Person {id}"),
        email: format!("person{id}@example.test"),
        client_user_id: None,
        access_code_hash: None,
        note: None,
        email_subject: None,
        role_name: None,
        email_body: None,
        status: RecipientStatus::Created,
        sent_at: None,
        delivered_at: None,
        completed_at: None,
        declined_at: None,
        auth_version: 1,
        link_version: 1,
        delivery_ip: None,
        signing_ip: None,
        user_agent: None,
        disclosure: None,
        decline_reason: None,
        signed_hash: None,
        host: None,
    }
}
fn tab(recipient_id: u32, kind: TabType, label: &str) -> TabRow {
    TabRow {
        envelope_id: EnvelopeId::new(),
        tab_id: TabId::new(),
        recipient_id,
        tab_type: TabKind::Tab(kind),
        parent_tab_id: None,
        origin: TabOrigin::Fixed,
        document_id: Some(1),
        position: None,
        label: label.into(),
        value: String::new(),
        original_value: None,
        locked: None,
        required: None,
        tab_order: None,
        props: TabProps::default(),
        seq: 0,
    }
}
fn option(n: u32) -> Value {
    json!({"recipientLabel":format!("signer2{n}"),"name":format!("Option {n}"),"email":format!("option{n}@example.test"),"roleName":"signer2"})
}
fn filter(value: &str) -> Value {
    json!({"scope":"tabs","recipientId":"1","tabId":"ApprovalTab","tabLabel":APPROVAL,"tabType":"checkbox","operator":"equals","value":value})
}
fn condition(order: u32, option: u32, filters: Value) -> Value {
    json!({"order":order,"recipientLabel":format!("signer2{option}"),"filters":filters})
}
/// The rules of scenario eg034.
fn sample() -> Value {
    json!({"rules":{"conditionalRecipients":[{
        "recipientId":"2", "order":"0",
        "recipientGroup":{"groupName":"approver","groupMessage":"Members approve","recipients":[option(1),option(2)]},
        "conditions":[
            condition(1, 1, json!([filter("false")])),
            condition(2, 2, json!([filter("true")])),
        ]
    }]}})
}
fn read(v: &Value) -> Result<Routing, ApiError> {
    serde_json::from_value::<RoutingInput>(v.clone())
        .unwrap()
        .check()
}
fn changed(change: impl FnOnce(&mut Value)) -> Result<Routing, ApiError> {
    let mut v = sample();
    change(&mut v["rules"]["conditionalRecipients"]);
    read(&v)
}

#[test]
fn both_answers() {
    let mut routing = read(&sample()).unwrap();
    let people = [person(1, 1), person(2, 2)];
    let mut tabs = [tab(1, TabType::Checkbox, APPROVAL)];
    routing.bind(2, &people, &tabs).unwrap();
    assert_eq!(routing.placed().next().unwrap().placed_id, tabs[0].tab_id.0);
    // What the store keeps is all of it.
    let stored = serde_json::to_value(&routing).unwrap();
    assert!(serde_json::from_value::<Routing>(stored).unwrap() == routing);
    for (checked, want) in [
        (None, "signer21"),
        (Some(false), "signer21"),
        (Some(true), "signer22"),
    ] {
        tabs[0].props.selected = checked;
        let pick = |done: bool| {
            let answers = Answers::of(&tabs, |_| done);
            choose(|f| answers.get(f), routing.bound().unwrap()).map(|key| key.label)
        };
        assert_eq!(pick(true).as_deref(), Some(want));
        assert_eq!(pick(false), None);
    }
}

/// A client can send back what it read.
#[test]
fn read_back() {
    let routing = read(&sample()).unwrap();
    let value = routing.value();
    assert!(read(&value).unwrap() == routing);
    let rule = &value["rules"]["conditionalRecipients"][0];
    assert_eq!(rule["recipientGroup"]["recipients"][1], option(2));
    assert_eq!(rule["conditions"][0]["filters"][0], filter("false"));
    assert_eq!(format!("{routing:?}"), "Routing(..)");
}

#[test]
fn alias_binding() {
    let people = [person(1, 1), person(2, 2)];
    let bind = |id: &str, label: &str, tabs: &[TabRow]| {
        changed(|r| {
            for c in 0..2 {
                let f = &mut r[0]["conditions"][c]["filters"][0];
                (f["tabId"], f["tabLabel"]) = (json!(id), json!(label));
            }
        })
        .unwrap()
        .bind(2, &people, tabs)
    };
    let one = tab(1, TabType::Checkbox, APPROVAL);
    let id = one.tab_id.to_string();
    let tabs = [
        one,
        tab(1, TabType::Text, "text"),
        tab(2, TabType::Checkbox, "later"),
    ];
    for (id, label) in [
        ("alias", APPROVAL),
        ("", APPROVAL),
        (&*id, APPROVAL),
        (&*id, ""),
    ] {
        assert_eq!(bind(id, label, &tabs), Ok(()), "{id} {label}");
    }
    for (id, label) in [
        // No such field, one with another name, another type, another signer's.
        ("alias", ""),
        ("alias", "nothing"),
        (&*id, "text"),
        ("", "text"),
        ("", "later"),
    ] {
        assert_eq!(bind(id, label, &tabs), Err(Invalid), "{id} {label}");
    }
    // An anchor found twice.
    let twice = [0, 1].map(|_| tab(1, TabType::Checkbox, APPROVAL));
    assert_eq!(bind("alias", APPROVAL, &twice), Err(Invalid));
}

#[test]
fn slots() {
    let tabs = [
        tab(1, TabType::Checkbox, APPROVAL),
        tab(2, TabType::Checkbox, APPROVAL),
    ];
    let bind = |people: &[RecipientRow]| read(&sample()).unwrap().bind(2, people, &tabs);
    let (one, two) = (person(1, 1), person(2, 2));
    assert_eq!(bind(&[one.clone(), two.clone(), person(3, 2)]), Ok(()));
    let two = |change: fn(&mut RecipientRow)| {
        let mut row = two.clone();
        change(&mut row);
        row
    };
    let mut peer = person(3, 2);
    (peer.name, peer.email) = ("Option 1".into(), "OPTION1@example.test".into());
    for people in [
        // The answer has to come first, and from a signer.
        vec![person(1, 2), person(2, 2)],
        vec![person(1, 3), person(2, 2)],
        vec![one.clone()],
        vec![one.clone(), two(|r| r.routing_order = 3)],
        vec![one.clone(), two(|r| r.kind = RecipientKind::CarbonCopy)],
        vec![one.clone(), two(|r| r.client_user_id = Some("1".into()))],
        vec![
            one.clone(),
            two(|r| r.access_code_hash = Some(Secret("x".into()))),
        ],
        vec![one.clone(), person(2, 2), peer],
    ] {
        assert_eq!(bind(&people), Err(Invalid));
    }
}

#[test]
fn group_limits() {
    assert!(changed(|_| ()).is_ok());
    type Edit = fn(&mut Value);
    let bad: [(&str, Edit); 14] = [
        ("no rule", |r| *r = json!([])),
        ("no option", |r| {
            r[0]["recipientGroup"]["recipients"] = json!([])
        }),
        ("label twice", |r| {
            r[0]["recipientGroup"]["recipients"][1]["recipientLabel"] = json!("signer21")
        }),
        ("person twice", |r| {
            let group = &mut r[0]["recipientGroup"]["recipients"];
            group[1] = group[0].clone();
            group[1]["recipientLabel"] = json!("signer22");
        }),
        ("no name", |r| {
            r[0]["recipientGroup"]["recipients"][0]["name"] = json!(" ")
        }),
        ("negative order", |r| r[0]["order"] = json!("-1")),
        ("condition order 0", |r| {
            r[0]["conditions"][0]["order"] = json!("0")
        }),
        ("order twice", |r| {
            r[0]["conditions"][0]["order"] = json!("2")
        }),
        ("unknown label", |r| {
            r[0]["conditions"][0]["recipientLabel"] = json!("x")
        }),
        ("no condition", |r| r[0]["conditions"] = json!([])),
        ("no filter", |r| {
            r[0]["conditions"][0]["filters"] = json!([])
        }),
        ("another scope", |r| {
            r[0]["conditions"][0]["filters"][0]["scope"] = json!("envelope")
        }),
        ("no answer", |r| {
            r[0]["conditions"][0]["filters"][0]["tabType"] = json!("signHere")
        }),
        ("another operator", |r| {
            r[0]["conditions"][0]["filters"][0]["operator"] = json!("contains")
        }),
    ];
    for (what, change) in bad {
        assert_eq!(changed(change).err(), Some(Invalid), "{what}");
    }
    let twice = changed(|r| {
        let first = r[0].clone();
        r.as_array_mut().unwrap().push(first);
    });
    assert_eq!(twice.err(), Some(Invalid));
    let filters =
        |n: usize| changed(|r| r[0]["conditions"][0]["filters"] = json!(vec![filter("true"); n]));
    assert!(filters(8).is_ok() && filters(9).is_err());
    let options =
        |n: u32| changed(|r| r[0]["recipientGroup"]["recipients"] = (1..=n).map(option).collect());
    assert!(options(8).is_ok() && options(9).is_err());
    let conditions = |n: u32| {
        changed(|r| {
            r[0]["conditions"] = (1..=n)
                .map(|i| condition(i, 1, json!([filter("true")])))
                .collect()
        })
    };
    assert!(conditions(32).is_ok() && conditions(33).is_err());
    // Together, over all rules, which may use a label again but share the slot.
    let two = |n: u32, slot: &str| {
        changed(|r| {
            let mut second = r[0].clone();
            second["order"] = json!(1);
            second["recipientId"] = json!(slot);
            second["recipientGroup"]["recipients"] = (1..=n).map(option).collect();
            r.as_array_mut().unwrap().push(second);
        })
    };
    assert!(two(6, "2").is_ok() && two(7, "2").is_err() && two(2, "3").is_err());
    let group = changed(|r| r[0]["recipientGroup"]["recipients"][0]["signingGroupId"] = json!("5"));
    assert_eq!(
        group.err().unwrap().code(),
        "NOT_IMPLEMENTED_IN_THIS_RELEASE"
    );
    let mail = changed(|r| r[0]["recipientGroup"]["recipients"][0]["email"] = json!("x"));
    assert_eq!(
        mail.err().unwrap().code(),
        "INVALID_EMAIL_ADDRESS_FOR_RECIPIENT"
    );
}

#[test]
fn amounts() {
    use signxline_core::tabs::numerical::parse_amount;
    assert_eq!(plain(parse_amount("-1,234,567.50").unwrap()), "-1234567.50");
}
