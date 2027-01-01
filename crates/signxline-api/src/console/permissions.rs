use super::{
    policy::Entry,
    review::Action,
    settings::{Step, VisitKind},
    *,
};
use crate::write::{Change, DocumentWrite, Fresh};
use signxline_core::envelope::{EnvelopeStatus, RecipientKind};
use signxline_store::TabRow;

pub(super) const EDIT: &[&str] = &[
    "save",
    "files",
    "organize",
    "people",
    "messages",
    "notices",
    "place",
    "properties",
    "owner",
    "duplicate",
    "delete",
    "send",
];
pub(super) const OTHER: &[&str] = &[
    "snapshot", "pages", "review", "history", "download", "move", "discard", "restore", "resend",
    "void", "correct",
];

pub(super) fn offered(rights: signxline_core::rights::Rights, action: &str) -> bool {
    match action {
        "list" | "desktop" | "logout" | "switch" | "history" | "download" | "snapshot"
        | "pages" => Operation::List.check(),
        "members" => Operation::Members(super::members::Action::List).check(),
        "files" => Operation::Upload(None).check(),
        "create" => Operation::Create.check(),
        _ => crate::access::Check::console(crate::access::Need::Right(
            signxline_core::rights::Right::Send,
        )),
    }
    .allows(rights)
}
impl Entry {
    pub fn allows(self, right: &str) -> bool {
        let Self::Visit {
            kind,
            settings: s,
            step,
            ..
        } = self
        else {
            return true;
        };
        let account = kind == VisitKind::Console;
        let sender = matches!(kind, VisitKind::Sender | VisitKind::Edit);
        let prepare = step == Step::Prepare;
        let people = prepare || s.header && s.recipients;
        match right {
            "session" | "snapshot" | "pages" | "review" | "receipt" | "save" => true,
            "list" | "create" | "history" | "download" | "move" | "restore" | "void" | "resend" => {
                account
            }
            "files" | "organize" => account || sender && s.documents && (prepare || s.header),
            "people" => account || sender && people,
            "messages" | "notices" => account || sender && (prepare || s.header),
            "place" => account || sender && !prepare,
            "duplicate" | "delete" | "properties" | "owner" => {
                account || sender && !prepare && people
            }
            "discard" => account || sender && s.discard,
            "send" => account || sender && !s.redirect_send,
            "correct" => account || kind == VisitKind::Correct && people,
            _ => false,
        }
    }
    pub fn require(self, right: &str) -> Result<(), ApiError> {
        self.allows(right)
            .then_some(())
            .ok_or(ApiError::UserLacksPermissions)
    }
    pub fn target(self, id: Option<EnvelopeId>) -> Result<(), ApiError> {
        if let Self::Visit { kind, target, .. } = self
            && kind != VisitKind::Console
            && (id.is_none() || id != target)
        {
            return Err(ApiError::UserLacksPermissions);
        }
        Ok(())
    }
    pub fn request(self, op: Operation, id: Option<EnvelopeId>) -> Result<(), ApiError> {
        use Operation::*;
        if id.is_some() {
            self.target(id)?
        }
        self.require(match op {
            Members(_) | Brands(_) | Keys(_) | Desktop => {
                return if self == Self::Normal {
                    Ok(())
                } else {
                    Err(ApiError::UserLacksPermissions)
                };
            }
            Create => "create",
            Upload(_) | Prepare(_) => "files",
            Image(_) | Pages(_) => "pages",
            Folders | List => "list",
            Act(key) => return self.action(key.action, None),
            Step(_) | Finish(_) if self == Self::Normal => {
                return Err(ApiError::UserLacksPermissions);
            }
            Step(_) | Finish(_) => return Ok(()),
            Session | Receipt | Review(_) | Snapshot(_) | History(_) | Download(_) | Switch(_)
            | Logout | Save(_) => op.name(),
        })
    }
    pub fn action(self, action: Action, status: Option<EnvelopeStatus>) -> Result<(), ApiError> {
        if action == Action::Move
            && !self.allows("move")
            && status.is_none_or(|s| s == EnvelopeStatus::Created)
        {
            return self.require("discard");
        }
        self.require(action.name())
    }

    pub fn check_changes<T>(
        self,
        fresh: &Fresh,
        original: &[TabRow],
        defaults: &[TabRow],
        change: &Change<T>,
        action: Option<Action>,
    ) -> Result<(), ApiError> {
        if self == Self::Normal {
            return Ok(());
        }
        let denied = ApiError::UserLacksPermissions;
        if let Some(a) = action {
            self.action(a, Some(fresh.envelope.status))?
        }
        if change.definition.is_some()
            || change.access.is_some()
            || !change.custom_fields.is_empty()
            || change.resume
            || change.signing.is_some()
            || change.transform_pdf_fields
            || change.envelope_id_stamping.is_some()
        {
            return Err(denied);
        }
        if change.brand.is_some() || change.email_subject.is_some() || change.email_blurb.is_some()
        {
            self.require("messages")?
        }
        if change.notice.is_some() {
            self.require("notices")?
        }
        if change.resend && action != Some(Action::Correct) {
            self.require("resend")?
        }
        if change.state.folder != fresh.envelope.folder && action != Some(Action::Send) {
            let a = if change.state.folder == Folder::RecycleBin {
                Action::Move
            } else {
                Action::Restore
            };
            self.action(a, Some(fresh.envelope.status))?;
        }
        if change.state.status != fresh.envelope.status && action != Some(Action::Send) {
            self.require("void")?
        }
        if !change.recipients_added.is_empty() || !change.recipients_removed.is_empty() {
            self.require("people")?
        }
        if !change.recipients_changed.is_empty()
            || change.state.recipients.iter().any(|r| {
                fresh.recipients.iter().any(|old| {
                    old.recipient_id == r.recipient_id && old.routing_order != r.routing_order
                })
            })
        {
            self.require(if action == Some(Action::Correct) {
                "correct"
            } else {
                "people"
            })?;
        }
        for doc in &change.documents {
            let id = match doc {
                DocumentWrite::Convert { .. } if action == Some(Action::Send) => continue,
                DocumentWrite::Convert { row, .. } | DocumentWrite::Put { row, .. } => {
                    Some(row.document_id)
                }
                DocumentWrite::Delete(id) => Some(*id),
                DocumentWrite::Order { .. } => None,
            };
            self.require("files")?;
            if id.is_some() && original.iter().any(|t| t.document_id == id) {
                self.require("delete")?
            }
        }
        // Foreign keys can delete fields even when no tab edit is recorded.
        if original
            .iter()
            .any(|t| change.recipients_removed.contains(&t.recipient_id))
        {
            self.require("delete")?
        }
        let edits = &change.tab_edits;
        if !edits.deleted.is_empty() {
            self.require("delete")?
        }
        if !edits.moved.is_empty() {
            self.require("owner")?
        }
        if !edits.sources_deleted.is_empty()
            || !edits.sources_updated.is_empty()
            || !change.tabs.sources.is_empty()
        {
            return Err(denied);
        }
        for (row, _) in &edits.updated {
            let old = original
                .iter()
                .find(|t| t.tab_id == row.tab_id)
                .ok_or(ApiError::UserLacksPermissions)?;
            self.update(old, row)?;
        }
        for row in &change.tabs.tabs {
            self.require("place")?;
            if !self.allows("properties")
                && (!defaults.contains(row)
                    || !fresh.recipients.iter().any(|r| {
                        r.recipient_id == row.recipient_id && r.kind == RecipientKind::Signer
                    }))
            {
                return Err(denied);
            }
        }
        Ok(())
    }

    fn update(self, old: &TabRow, row: &TabRow) -> Result<(), ApiError> {
        if old.document_id != row.document_id {
            self.require("files")?;
            self.require("properties")?
        }
        if old.recipient_id != row.recipient_id {
            self.require("owner")?
        }
        if old.position != row.position {
            self.require("place")?;
            let mut geometry = old.clone();
            geometry.position = row.position;
            // A resize also stores the sizing mode.
            geometry.props.scale_value = row.props.scale_value;
            geometry.props.one_line = row.props.one_line;
            geometry.props.auto_width = row.props.auto_width;
            if geometry == *row {
                return Ok(());
            }
        }
        if old != row {
            self.require("properties")?
        }
        Ok(())
    }
}
