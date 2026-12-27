//! Document rights after placement, including every anchor match.
use crate::{RecipientIdGuid as Guid, envelope::RecipientKind};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audience {
    Manager,
    Recipient(Guid, u32),
    None,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AccessPair {
    pub recipient_guid: Guid,
    pub document_id: u32,
    pub explicit_visible: Option<bool>,
    pub excluded: bool,
    pub allowed: bool,
}
pub struct Placed<'a> {
    pub documents: &'a [u32],
    pub recipients: &'a [(Guid, RecipientKind)],
    pub tabs: &'a [(Guid, u32)],
    /// Documents whose fields share data.
    pub dependencies: &'a [(u32, u32)],
}
#[derive(Debug, PartialEq, Eq)]
pub enum AccessError {
    Document,
    Recipient,
    Invalid,
}

pub fn matrix(
    p: &Placed<'_>,
    exclusions: &[(Guid, u32)],
    overrides: &[(Guid, u32, bool)],
) -> Result<Vec<AccessPair>, AccessError> {
    placement_matrix(p, exclusions, overrides, false)
}

pub fn placement_matrix(
    p: &Placed<'_>,
    exclusions: &[(Guid, u32)],
    overrides: &[(Guid, u32, bool)],
    draft: bool,
) -> Result<Vec<AccessPair>, AccessError> {
    use AccessError::*;
    let roles: HashMap<_, _> = p.recipients.iter().copied().collect();
    let docs: HashSet<_> = p.documents.iter().copied().collect();
    if roles.len() != p.recipients.len() || docs.len() != p.documents.len() {
        return Err(Invalid);
    }
    let check = |g, d| {
        let role = *roles.get(&g).ok_or(Recipient)?;
        if !docs.contains(&d) {
            return Err(Document);
        }
        Ok(role)
    };
    let own: HashSet<_> = p.tabs.iter().copied().collect();
    let mut assigned = HashSet::new();
    for &(g, d) in &own {
        check(g, d)?;
        assigned.insert(d);
    }
    let excluded: HashSet<_> = exclusions.iter().copied().collect();
    for &(g, d) in &excluded {
        check(g, d)?;
        if own.contains(&(g, d)) {
            return Err(Invalid);
        }
    }
    let mut explicit = HashMap::new();
    for &(g, d, v) in overrides {
        let role = check(g, d)?;
        if (!v && (role != RecipientKind::Signer || own.contains(&(g, d))))
            || (v && excluded.contains(&(g, d)))
            || explicit.insert((g, d), v).is_some_and(|old| old != v)
        {
            return Err(Invalid);
        }
    }
    for &(a, b) in p.dependencies {
        if !docs.contains(&a) || !docs.contains(&b) {
            return Err(Document);
        }
    }
    let mut rows = Vec::new();
    for &(g, role) in p.recipients {
        let mut visible = HashSet::new();
        for &d in p.documents {
            let key = (g, d);
            let excluded = excluded.contains(&key);
            let explicit_visible = explicit.get(&key).copied();
            let allowed = !excluded
                && explicit_visible != Some(false)
                && (role != RecipientKind::Signer || own.contains(&key) || !assigned.contains(&d));
            if allowed {
                visible.insert(d);
            }
            rows.push(AccessPair {
                recipient_guid: g,
                document_id: d,
                excluded,
                explicit_visible,
                allowed,
            });
        }
        if (!draft && visible.is_empty())
            || p.dependencies
                .iter()
                .any(|(a, b)| visible.contains(a) != visible.contains(b))
        {
            return Err(Invalid);
        }
    }
    Ok(rows)
}
