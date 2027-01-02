use super::*;
use crate::{
    envelopes::Gathered,
    recipients::{PersonEdit, RecipientInput},
    tabs::{UPDATE_TABS_ACTION, edit_details},
    write::{Change, Fresh, TabEdits},
};
use dependencies::Dependency;
use serde::Deserialize;
use signxline_core::{Secret, envelope::RecipientKind};
use signxline_store::{SourceState, TabKind, TabOrigin};
use std::collections::BTreeMap;

#[derive(Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Kind {
    Signer,
    CarbonCopy,
    CertifiedDelivery,
}
impl From<RecipientKind> for Kind {
    fn from(kind: RecipientKind) -> Self {
        match kind {
            RecipientKind::Signer => Self::Signer,
            RecipientKind::CarbonCopy => Self::CarbonCopy,
            RecipientKind::CertifiedDelivery => Self::CertifiedDelivery,
        }
    }
}
impl From<Kind> for RecipientKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::Signer => Self::Signer,
            Kind::CarbonCopy => Self::CarbonCopy,
            Kind::CertifiedDelivery => Self::CertifiedDelivery,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Person {
    id: String,
    kind: Kind,
    name: String,
    email: String,
    order: u32,
    /// Another application opens their signing page.
    embedded: bool,
    /// Whether they take fields.
    eligible: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<String>,
    /// The role still lacks a name or an address.
    incomplete: bool,
    has_code: bool,
    delivery: &'static str,
    number: Option<String>,
    check: Option<String>,
    address: Option<Address>,
    verification: Option<Verification>,
    /// A rule or a host names them, so they can't be changed here.
    pub locked: bool,
}

/// Whether rules rest on who is in the envelope and in which order.
pub(super) fn ruled(fresh: &Fresh) -> bool {
    !fresh.steps.is_empty()
        || fresh
            .workflow
            .as_ref()
            .is_some_and(|w| w.visibility_enabled)
}

/// Whether nobody of a sent envelope can be corrected here.
pub(super) fn fixed(fresh: &Fresh) -> bool {
    ruled(fresh) || fresh.recipients.iter().any(|r| r.host.is_some())
}

/// How messages reach the phone of this person, if they do.
pub(super) fn way(row: &signxline_store::RecipientRow) -> Option<&'static str> {
    Some(match (row.messaged()?.whatsapp(), row.also.is_some()) {
        (false, false) => "text",
        (false, true) => "both",
        (true, false) => "whatsapp",
        (true, true) => "bothWhatsapp",
    })
}

pub(super) fn people(fresh: &Fresh) -> Vec<Person> {
    let all = ruled(fresh);
    let person = |row: &signxline_store::RecipientRow| Person {
        id: row.recipient_id.to_string(),
        kind: row.kind.into(),
        name: row.person().name.to_owned(),
        email: row.person().email.to_owned(),
        order: row.routing_order,
        embedded: row.client_user_id.is_some(),
        eligible: row.kind == RecipientKind::Signer,
        role: row.role_name.clone(),
        incomplete: row.incomplete_role(None),
        delivery: way(row).unwrap_or("email"),
        number: row.messaged().map(|p| p.number().to_owned()),
        address: row.messaged().map(|p| Address {
            country_code: p.given["countryCode"].as_str().unwrap_or_default().into(),
            number: p.given["number"].as_str().unwrap_or_default().into(),
        }),
        verification: row.check.as_ref().map(|c| {
            let sms = c.key().0 == "sms";
            let key = if sms {
                "smsAuthentication"
            } else {
                "phoneAuthentication"
            };
            let numbers = serde_json::from_value(c.given[key]["senderProvidedNumbers"].clone())
                .unwrap_or_else(|_| c.numbers.clone());
            if sms {
                Verification::Text { numbers }
            } else {
                Verification::Call { numbers }
            }
        }),
        check: row.check.as_ref().map(|c| {
            let method = if c.key().0 == "sms" {
                "SMS code"
            } else {
                "Phone code"
            };
            format!("{method} ({})", c.numbers.join(", "))
        }),
        has_code: row.access_code_hash.is_some(),
        locked: row.group.is_some() || all || row.host.is_some() || !row.status.is_unacted(),
    };
    fresh.recipients.iter().map(person).collect()
}

/// The fields that each person holds.
pub(super) fn held(gathered: &Gathered) -> Vec<Dependency> {
    let mut all = Vec::new();
    for tab in &gathered.tabs {
        let source = match tab.origin {
            TabOrigin::Fixed => "ordinary",
            TabOrigin::Anchor { .. } => "anchor",
            TabOrigin::Transform { .. } => "imported",
        };
        all.push(Dependency {
            parent: tab.recipient_id.to_string(),
            id: tab.tab_id.to_string(),
            source,
            protected: source != "ordinary",
        });
    }
    // One that is placed shows as its fields.
    for row in &gathered.sources {
        if !matches!(row.state, SourceState::Deleted | SourceState::Placed) {
            all.push(Dependency {
                parent: row.recipient_id.to_string(),
                id: row.source_id.to_string(),
                source: "anchor",
                protected: true,
            });
        }
    }
    // A form gives its fields to this person, also before it is prepared.
    for prep in &gathered.preps {
        if let Some(id) = prep.assign_tabs_to_recipient_id {
            all.push(Dependency {
                parent: id.to_string(),
                id: format!("form:{}", prep.document_id),
                source: "imported",
                protected: true,
            });
        }
    }
    all
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct PersonInput {
    pub id: Option<String>,
    pub kind: Kind,
    pub name: String,
    pub email: String,
    pub order: u32,
    /// Absent: the stored one stays. Empty: none.
    pub access_code: Option<String>,
    delivery: Option<Delivery>,
    check: Option<Verification>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Address {
    country_code: String,
    number: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, tag = "method", rename_all = "camelCase")]
enum Delivery {
    Email {},
    Text { address: Address },
    Both { address: Address },
    Whatsapp { address: Address },
    BothWhatsapp { address: Address },
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, tag = "method", rename_all = "camelCase")]
enum Verification {
    None {},
    Text { numbers: Vec<String> },
    Call { numbers: Vec<String> },
}

impl PersonInput {
    /// The code to hash, if a new one is given.
    pub fn new_code(&self) -> Option<Secret> {
        let code = self.access_code.as_ref()?;
        (!code.is_empty()).then(|| Secret(code.clone()))
    }

    pub fn edit(self, hash: Option<Secret>) -> Result<PersonEdit, ApiError> {
        let id = self.id.as_deref().map(crate::recipients::checked_id);
        use serde_json::json;
        let mut input = RecipientInput::person(self.name, self.email, self.order, self.access_code);
        if let Some(delivery) = self.delivery {
            input.delivery_method = Some("email".into());
            input.additional_notifications = Some(vec![]);
            let whatsapp = matches!(
                delivery,
                Delivery::Whatsapp { .. } | Delivery::BothWhatsapp { .. }
            );
            let way = if whatsapp { "WhatsApp" } else { "SMS" };
            match delivery {
                Delivery::Email {} => {}
                Delivery::Text { address } | Delivery::Whatsapp { address } => {
                    input.delivery_method = Some(way.into());
                    input.phone_number = Some(json!(address));
                }
                Delivery::Both { address } | Delivery::BothWhatsapp { address } => {
                    input.additional_notifications = Some(vec![json!({
                        "secondaryDeliveryMethod":way, "phoneNumber":address
                    })]);
                }
            }
        }
        if let Some(check) = self.check {
            let sms = matches!(check, Verification::Text { .. });
            input.require_id_lookup = Some(false);
            if let Verification::Text { numbers } | Verification::Call { numbers } = check {
                input.require_id_lookup = Some(true);
                let value = json!({"senderProvidedNumbers":numbers});
                if sms {
                    input.id_check_configuration_name = Some("SMS Auth $".into());
                    input.sms_authentication = Some(value);
                } else {
                    input.id_check_configuration_name = Some("Phone Auth $".into());
                    input.phone_authentication = Some(value);
                }
            }
        }
        Ok(PersonEdit::Put(
            id.transpose()?,
            self.kind.into(),
            Box::new(input),
            hash,
        ))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Assignment {
    field_id: String,
    owner_id: String,
}

/// A person who goes, and what becomes of each of their fields.
pub(super) struct Leaving {
    pub person: u32,
    pub delete: Vec<String>,
    pub assign: Vec<Assignment>,
}

/// Refuses the whole batch unless every field of each leaving person is named
/// once, is an ordinary one, and goes to a signer who stays. `change` has the
/// people as they will be.
pub(super) fn reassign(
    gathered: &Gathered,
    leaving: &[Leaving],
    change: &mut Change<()>,
) -> Result<(), ApiError> {
    let invalid = || ApiError::InvalidRequestParameter;
    let all = held(gathered);
    let mut incoming = std::collections::BTreeSet::new();
    for one in leaving {
        let parent = one.person.to_string();
        let mut plan: BTreeMap<&str, Option<u32>> = BTreeMap::new();
        for id in &one.delete {
            plan.insert(id, None);
        }
        for a in &one.assign {
            let owner = crate::recipients::checked_id(&a.owner_id)?;
            let mut stay = change.state.recipients.iter();
            if !gathered
                .fresh
                .recipients
                .iter()
                .any(|r| r.recipient_id == owner)
                || !stay.any(|r| r.recipient_id == owner && r.kind == RecipientKind::Signer)
            {
                return Err(invalid());
            }
            plan.insert(&a.field_id, Some(owner));
        }
        let mine: Vec<_> = all.iter().filter(|d| d.parent == parent).collect();
        if mine.iter().any(|d| d.protected) {
            return Err(ApiError::EnvelopeInvalidStatus);
        }
        if plan.len() != one.delete.len() + one.assign.len()
            || plan.len() != mine.len()
            || mine.iter().any(|d| !plan.contains_key(d.id.as_str()))
        {
            return Err(invalid());
        }
        let mut moves = TabEdits {
            clears_marks: true,
            ..TabEdits::default()
        };
        let mut kinds = Vec::new();
        for tab in gathered
            .tabs
            .iter()
            .filter(|t| t.recipient_id == one.person)
        {
            let to = plan.get(tab.tab_id.to_string().as_str()).copied().flatten();
            // A radio group stays whole.
            let group = tab.parent_tab_id.map(|id| id.to_string());
            if group.is_some_and(|id| plan.get(id.as_str()).copied().flatten() != to) {
                return Err(invalid());
            }
            match to {
                Some(owner) => {
                    // The API names a group by its holder, document and name.
                    let same = |t: &&signxline_store::TabRow| {
                        t.recipient_id == owner
                            && t.tab_type == tab.tab_type
                            && t.document_id == tab.document_id
                            && t.props.group_name == tab.props.group_name
                    };
                    let group = TabKind::Tab(signxline_core::tabs::TabType::RadioGroup);
                    if tab.tab_type == group
                        && (gathered.tabs.iter().any(|t| same(&t))
                            || !incoming.insert((owner, tab.document_id, &tab.props.group_name)))
                    {
                        return Err(invalid());
                    }
                    moves.moved.push((tab.tab_id, owner));
                    kinds.push((tab.tab_id, tab.tab_type));
                }
                // It goes with the person, before the fields are written.
                None => change.tab_edits.deleted.retain(|id| *id != tab.tab_id),
            }
        }
        change.edit_tabs(UPDATE_TABS_ACTION, edit_details(one.person, &kinds), moves);
    }
    Ok(())
}

/// The console edits ordinary recipients only.
pub(super) fn check_unlocked(fresh: &Fresh, edits: &[PersonEdit]) -> Result<(), ApiError> {
    if edits.is_empty() {
        return Ok(());
    }
    let locked = |id: u32| {
        let mut rows = fresh.recipients.iter();
        rows.any(|r| r.recipient_id == id && (r.host.is_some() || r.group.is_some()))
    };
    let named = edits.iter().any(|edit| match edit {
        PersonEdit::Put(Some(id), ..) | PersonEdit::Remove(id) => locked(*id),
        PersonEdit::Put(None, ..) => false,
    });
    if ruled(fresh) || named {
        return Err(ApiError::EnvelopeInvalidStatus);
    }
    Ok(())
}
