use super::{policy::Entry, settings::*};
use serde_json::json;

#[test]
fn denied_cells() {
    use Step::*;
    use VisitKind::*;
    let fresh = draft();
    for kind in [Sender, Edit, Correct, Console] {
        for step in [Prepare, Tagger] {
            for mask in 0..32 {
                let [h, r, d, back, discard] = [1, 2, 4, 8, 16].map(|bit| mask & bit != 0);
                let settings=parse_settings(&json!({
 "showHeaderActions":h.to_string(),"showBackButton":back.to_string(),"showDiscardAction":discard.to_string(),
 "recipientSettings":{"showEditRecipients":r.to_string()},"documentSettings":{"showEditDocuments":d.to_string()}
 }),kind).unwrap();
                let entry = Entry::Visit {
                    client: signxline_core::IntegrationKeyId::new(),
                    kind,
                    step,
                    settings,
                    target: Some(fresh.envelope.id),
                };
                let column = match (kind, step) {
                    (Console, _) => 0,
                    (Correct, Prepare) => 3,
                    (Correct, Tagger) => 4,
                    (_, Prepare) => 1,
                    (_, Tagger) => 2,
                };
                for (names, cells) in [
                    (
                        "list create history download move restore void resend",
                        [true, false, false, false, false],
                    ),
                    ("snapshot pages review save", [true; 5]),
                    ("files", [true, d, h && d, false, false]),
                    ("people", [true, true, h && r, false, false]),
                    ("messages notices", [true, true, h, false, false]),
                    ("place", [true, false, true, false, false]),
                    (
                        "properties duplicate delete owner",
                        [true, false, h && r, false, false],
                    ),
                    ("discard", [true, discard, discard, false, false]),
                    ("send", [true, true, true, false, false]),
                    ("correct", [true, false, false, true, h && r]),
                    (
                        "members keys desktop switch undo workflow unknown",
                        [false; 5],
                    ),
                ] {
                    for name in names.split_whitespace() {
                        cell(entry, &fresh, name, cells[column]);
                        assert_eq!(
                            entry.require(name).is_ok(),
                            cells[column],
                            "{name} {column} {mask}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn denied_cells_settings() {
    let silent = json!({"startingScreen":null,"recipientSettings":null,"taggerSettings":{"paletteSections":null}});
    let plain = parse_settings(&json!({}), VisitKind::Sender).unwrap();
    assert!(parse_settings(&silent, VisitKind::Sender).unwrap() == plain);
    for value in [
        json!({"showEditMessage":"true"}),
        json!({"lockToken":"a"}),
        json!({"recipientSettings":{"typo":"true"}}),
    ] {
        let err = parse_settings(&value, VisitKind::Sender).unwrap_err();
        assert_eq!(err.code(), "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    }
    for value in [
        json!({"showHeaderActions":true}),
        json!({"startingScreen":"other"}),
        json!({"sendButtonAction":"redirect"}),
    ] {
        assert!(parse_settings(&value, VisitKind::Edit).is_err());
    }
}

use super::{Operation, actions::ActionKey, read, review::Action};
use crate::write::{DocumentWrite, Fresh};
use signxline_core::{
    AccountId, EnvelopeId, TabId, UserId,
    envelope::{EnvelopeStatus, Folder},
    tabs::TabType,
};
use signxline_store::{Detach, EnvelopeRow, TabKind, TabOrigin, TabPosition, TabRow};

fn draft() -> Fresh {
    let now = time::OffsetDateTime::UNIX_EPOCH;
    Fresh {
        template: None,
        steps: vec![],
        access: vec![],
        workflow: None,
        signing_date: String::new(),
        areas: Default::default(),
        laid: vec![],
        working_hashes: Default::default(),
        envelope: EnvelopeRow {
            id: EnvelopeId::new(),
            account_id: AccountId::new(),
            sender_user_id: UserId::new(),
            status: EnvelopeStatus::Created,
            version: 1,
            folder: Folder::Draft,
            deleted_at: None,
            created_at: now,
            sent_at: None,
            delivered_at: None,
            completed_at: None,
            declined_at: None,
            voided_at: None,
            last_status_at: now,
            email_subject: String::new(),
            email_blurb: String::new(),
            current_routing_order: None,
            voided_reason: None,
            brand: None,
            brand_locked: false,
            purge_state: String::new(),
            transform_pdf_fields: false,
            kind: signxline_store::EnvelopeKind::Envelope,
        },
        recipients: vec![],
        documents: vec![],
        rules: None,
        account_fields: None,
        custom_fields: vec![],
        prep: Default::default(),
        session: None,
        tabs: vec![],
        signing_values: vec![],
        adopted: vec![],
    }
}

fn cell(entry: Entry, fresh: &Fresh, name: &str, expected: bool) {
    use Operation::*;
    let id = fresh.envelope.id;
    let key = read::Id { id };
    let mut change = fresh.unchanged();
    let mut row = TabRow {
        envelope_id: id,
        tab_id: TabId::new(),
        recipient_id: 1,
        tab_type: TabKind::Tab(TabType::SignHere),
        parent_tab_id: None,
        origin: TabOrigin::Fixed,
        document_id: Some(1),
        position: Some(TabPosition {
            page: 1,
            x: 1,
            y: 2,
            width: 140,
            height: 40,
        }),
        label: String::new(),
        value: String::new(),
        original_value: None,
        locked: None,
        required: None,
        tab_order: None,
        props: Default::default(),
        seq: 1,
    };
    let original = [row.clone()];
    let mut action = None;
    let act = |action| Act(ActionKey { id, action });
    let op = match name {
        "members" => Members(super::members::Action::List),
        "keys" => Keys(super::keys::Action::List),
        "desktop" => Desktop,
        "list" => List,
        "create" => Create,
        "history" => History(key),
        "download" => Download(read::FileKey {
            id,
            file: crate::download::ConsoleFile::Combined,
        }),
        "snapshot" => Snapshot(key),
        "pages" => Pages(key),
        "review" => Review(key),
        "save" => Save(key),
        "switch" => Switch(serde_json::from_value(json!({"accountId":AccountId::new()})).unwrap()),
        "files" => {
            change.documents.push(DocumentWrite::Order {
                document_id: 1,
                order: 2,
            });
            Upload(Some(id))
        }
        "send" => act(Action::Send),
        "correct" => act(Action::Correct),
        "resend" => act(Action::Resend),
        "void" => act(Action::Void),
        "restore" => act(Action::Restore),
        "discard" => {
            change.state.folder = Folder::RecycleBin;
            act(Action::Move)
        }
        "move" => {
            assert_eq!(
                entry
                    .action(Action::Move, Some(EnvelopeStatus::Sent))
                    .is_ok(),
                expected
            );
            return;
        }
        "undo" | "unknown" => return,
        "workflow" => {
            change.access = Some(vec![]);
            Save(key)
        }
        _ => {
            let input = match name {
                "messages" => {
                    let brand: super::edit::Edit =
                        serde_json::from_value(json!({"op":"setBrand","value":"a"})).unwrap();
                    assert_eq!(entry.require(brand.right()).is_ok(), expected);
                    change.email_subject = Some("new".into());
                    json!({"op":"setSubject","value":"new"})
                }
                "notices" => {
                    change.notice = Some(
                        crate::notices::effective(
                            None,
                            &crate::account_settings::NotificationDefaults {
                                lifetime: 120,
                                reminder: None,
                                warning: 0,
                            },
                            false,
                        )
                        .unwrap(),
                    );
                    json!({"op":"notices","value":{"defaults":true,"remind":false,"delay":0,"repeat":0,"expire":false,"days":0,"warn":0}})
                }
                "people" => {
                    change.recipients_removed.push(2);
                    json!({"op":"removePerson","id":"2","deleteIds":[],"assign":[]})
                }
                "delete" => {
                    change.tab_edits.deleted.push(row.tab_id);
                    json!({"op":"delete","id":"a"})
                }
                "duplicate" => {
                    change.tabs.tabs.push(row);
                    json!({"op":"duplicate","id":"a","box":{"x":1,"y":2,"width":140,"height":40}})
                }
                "properties" | "owner" => {
                    if name == "properties" {
                        row.required = Some(false)
                    } else {
                        row.recipient_id = 2
                    }
                    change.tab_edits.updated.push((row, Detach::No));
                    json!({"op":"properties","id":"a","ownerId":"2","label":"name","props":{}})
                }
                "place" => {
                    row.position.as_mut().unwrap().x = 42;
                    change.tab_edits.updated.push((row, Detach::No));
                    json!({"op":"place","type":"signHere","ownerId":"1","documentId":"1","page":1,"box":{"x":42,"y":2,"width":140,"height":40}})
                }
                _ => unreachable!(),
            };
            let edit: super::edit::Edit = serde_json::from_value(input).unwrap();
            assert_eq!(entry.require(edit.right()).is_ok(), expected, "{name}");
            Save(key)
        }
    };
    let target = match op {
        Members(_) | List | Create | Switch(_) => None,
        _ => Some(id),
    };
    if let Act(k) = op {
        action = Some(k.action)
    }
    if op != Save(key) {
        assert_eq!(entry.request(op, target).is_ok(), expected, "{name}")
    }
    if matches!(op, Save(_) | Act(_) | Upload(_)) {
        assert_eq!(
            entry
                .check_changes(fresh, &original, &[], &change, action)
                .is_ok(),
            expected,
            "result of {name}"
        );
    }
}
