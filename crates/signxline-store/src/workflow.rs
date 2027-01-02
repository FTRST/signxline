//! The policy stored with an envelope. Times are UTC Unix milliseconds.
use crate::StoreError;
use async_trait::async_trait;
use serde_json::Value;
use signxline_core::workflow::GateState;
use signxline_core::{AccountId, EnvelopeId};

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct WorkflowRow {
    pub account_id: AccountId,
    pub envelope_id: EnvelopeId,
    pub generation: u64,
    pub definition: Value,
    pub phase: String,
    pub current_step_id: Option<String>,
    pub manual_hold: bool,
    pub schedule_ready: bool,
    pub armed_at: Option<i64>,
    pub send_due: Option<i64>,
    pub released_at: Option<i64>,
    pub expires_at: Option<i64>,
    pub notification: Option<Value>,
    pub visibility_enabled: bool,
    pub failure_code: Option<String>,
    /// When a send's completion trial fell back to a job (#83): one more
    /// reason, beside a pause and a schedule, to wait before the dispatch.
    pub trial_since: Option<i64>,
    /// Attempts the trial job started, and those that reached their limit.
    pub trial_runs: u32,
    pub trial_timeouts: u32,
}

impl WorkflowRow {
    pub(crate) fn validate_sent(&self, sent: bool) -> Result<(), StoreError> {
        if sent != (self.phase != "draft") {
            return Err(StoreError::Db("workflow contradicts sent time".into()));
        }
        self.validate()
    }
    pub fn validate(&self) -> Result<(), StoreError> {
        // Never interpret a later format as an empty policy.
        for document in std::iter::once(&self.definition).chain(&self.notification) {
            if document.get("version").and_then(Value::as_u64) != Some(1) {
                return Err(StoreError::Db("invalid workflow document".into()));
            }
        }
        let released = self.released_at.is_some();
        let valid = match self.phase.as_str() {
            "draft" => {
                !released
                    && self.armed_at.is_none()
                    && self.send_due.is_none()
                    && !self.manual_hold
                    && !self.schedule_ready
                    && self.trial_since.is_none()
            }
            "armed" => {
                !released
                    && self.armed_at.is_some()
                    && (self.manual_hold || self.send_due.is_some() || self.trial_since.is_some())
                    && (!self.schedule_ready || self.manual_hold || self.trial_since.is_some())
            }
            "waiting" => released && self.current_step_id.is_some(),
            "routing" | "delivered" | "sealing" | "completed" | "declined" => {
                released && !self.manual_hold
            }
            "voided" => !self.manual_hold && (released || self.armed_at.is_some()),
            _ => false,
        };
        if !valid
            || (!released && self.expires_at.is_some())
            || (self.schedule_ready && self.send_due.is_none())
            || (self.trial_since.is_some() && self.phase != "armed")
            || (self.send_due.is_some() && self.armed_at.is_none())
            || (self.current_step_id.is_some()
                && !matches!(self.phase.as_str(), "waiting" | "armed"))
        {
            return Err(StoreError::Db("inconsistent workflow phase".into()));
        }
        if self.generation == 0 {
            return Err(StoreError::Db("invalid workflow generation".into()));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct StepRow {
    pub step_id: String,
    pub routing_order: u32,
    pub rule: Value,
    pub status: GateState,
    pub triggered_at: Option<i64>,
    pub resume_at: Option<i64>,
    pub completed_at: Option<i64>,
    pub selected_rule_order: Option<u32>,
    pub selected_label: Option<String>,
}

impl StepRow {
    // An order can still release when only one parallel slot was skipped.
    pub fn skipped_recipient(&self) -> Option<u32> {
        self.rule
            .get("skippedRecipientId")?
            .as_u64()?
            .try_into()
            .ok()
    }

    pub(crate) fn validate(&self) -> Result<(), StoreError> {
        if self.rule.get("version").and_then(Value::as_u64) != Some(1)
            || (self.rule.get("skippedRecipientId").is_some()
                && (self.skipped_recipient().is_none_or(|n| n == 0)
                    || self.selected_label.is_some()))
            || self.routing_order == 0
            || self.step_id.is_empty()
            || self.selected_rule_order.is_some() != self.selected_label.is_some()
            || self.triggered_at.is_some() != (self.status != GateState::Pending)
            || self.completed_at.is_some()
                != matches!(self.status, GateState::Released | GateState::Skipped)
        {
            return Err(StoreError::Db("invalid workflow step".into()));
        }
        Ok(())
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticeCursor {
    pub activated_at: i64,
    pub next_index: i64,
    pub warned_at: Option<i64>,
    pub address_version: i64,
    /// Of the settings this cursor follows.
    pub generation: i64,
    /// Of the reminders in the outbox that still count.
    pub reminder_generation: i64,
    /// Of the warning in the outbox that still counts. None if there is none, or
    /// an invitation carried it.
    pub warning_generation: Option<i64>,
}

#[async_trait]
pub trait WorkflowTx: Send {
    async fn notice_cursor(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        guid: signxline_core::RecipientIdGuid,
    ) -> Result<Option<NoticeCursor>, StoreError>;
    async fn save_notice(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        guid: signxline_core::RecipientIdGuid,
        cursor: Option<&NoticeCursor>,
    ) -> Result<(), StoreError>;
    async fn lock_due(
        &mut self,
        lock: &crate::RightsLock,
        key: &DueKey,
    ) -> Result<Option<DueRow>, StoreError>;
    /// Replacing a deadline already holds the envelope.
    async fn due_under_envelope_lock(&mut self, key: &DueKey)
    -> Result<Option<DueRow>, StoreError>;
    async fn allocate_due(&mut self, key: &DueKey) -> Result<i64, StoreError>;
    async fn save_due(&mut self, row: &DueRow) -> Result<(), StoreError>;
    async fn take_due(&mut self, row: &DueRow) -> Result<bool, StoreError>;
    async fn scan_due(
        &mut self,
        now: i64,
        cursor: Option<&DueRow>,
        limit: u32,
    ) -> Result<Vec<DueRow>, StoreError>;

    async fn load_steps(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
    ) -> Result<Vec<StepRow>, StoreError>;
    /// Replace the ordered set after winning the policy generation.
    async fn save_steps(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        generation: u64,
        steps: &[StepRow],
    ) -> Result<(), StoreError>;

    async fn read_access(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
    ) -> Result<Vec<signxline_core::visibility::AccessPair>, StoreError>;
    /// Install the first policy and its matrix together. Only generation one can win.
    async fn start_visibility(
        &mut self,
        row: &WorkflowRow,
        pairs: &[signxline_core::visibility::AccessPair],
    ) -> Result<(), StoreError>;
    async fn replace_access(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        generation: u64,
        pairs: &[signxline_core::visibility::AccessPair],
    ) -> Result<(), StoreError>;
    async fn workflow(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
    ) -> Result<Option<WorkflowRow>, StoreError> {
        self.workflow_at(account, id, None).await
    }
    async fn workflow_at(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        expected: Option<u64>,
    ) -> Result<Option<WorkflowRow>, StoreError>;
    /// Write the next generation after winning the envelope version. Roll back on error.
    async fn put_workflow(&mut self, row: &WorkflowRow) -> Result<(), StoreError>;
}

// Completion and ordinary edits share this version check. A losing write never
// gets here, and a failed policy write rolls back with the envelope.
pub(crate) async fn advance(
    tx: &mut dyn WorkflowTx,
    account: AccountId,
    id: EnvelopeId,
    policy: Option<&WorkflowRow>,
) -> Result<(), StoreError> {
    if let Some(row) = policy {
        if (row.account_id, row.envelope_id) != (account, id) {
            return Err(StoreError::Db("wrong workflow owner".into()));
        }
        return tx.put_workflow(row).await;
    }
    if let Some(mut row) = tx.workflow(account, id).await? {
        row.generation = row
            .generation
            .checked_add(1)
            .ok_or_else(|| StoreError::Db("workflow version overflow".into()))?;
        tx.put_workflow(&row).await?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DueKey {
    pub account: AccountId,
    pub envelope: EnvelopeId,
    pub kind: String,
    pub subject: String,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DueRow {
    pub key: DueKey,
    pub generation: i64,
    pub occurrence: i64,
    pub due_at: i64,
    pub retry_at: i64,
}
