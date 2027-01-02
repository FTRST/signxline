use super::PgTx;
use crate::envelopes::{u64_from_db, u64_to_db};
use crate::time_text::{json, to_json};
use crate::{DueKey, DueRow, StepRow};
use crate::{StoreError, WorkflowRow, WorkflowTx};
use async_trait::async_trait;
use signxline_core::visibility::AccessPair;
use signxline_core::workflow::GateState;
use signxline_core::{AccountId, EnvelopeId};
use sqlx::Row;

#[async_trait]
impl WorkflowTx for PgTx {
    async fn notice_cursor(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        guid: signxline_core::RecipientIdGuid,
    ) -> Result<Option<crate::NoticeCursor>, StoreError> {
        let row = sqlx::query(
            "SELECT c.* FROM notice_cursor c JOIN envelope e ON e.id=c.envelope_id AND e.kind = 'envelope'
             WHERE e.account_id=$1 AND e.id=$2 AND c.recipient_guid=$3",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .bind(guid.to_string())
        .fetch_optional(&mut *self.tx)
        .await?;
        row.map(|r| {
            Ok(crate::NoticeCursor {
                activated_at: r.try_get("activated_at")?,
                next_index: r.try_get("next_index")?,
                warned_at: r.try_get("warned_at")?,
                address_version: r.try_get("address_version")?,
                generation: r.try_get("generation")?,
                reminder_generation: r.try_get("reminder_generation")?,
                warning_generation: r.try_get("warning_generation")?,
            })
        })
        .transpose()
    }
    async fn save_notice(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        guid: signxline_core::RecipientIdGuid,
        cursor: Option<&crate::NoticeCursor>,
    ) -> Result<(), StoreError> {
        if let Some(c) = cursor {
            let result = sqlx::query(
                "INSERT INTO notice_cursor
                    (envelope_id,recipient_guid,activated_at,next_index,warned_at,address_version,generation,
                     reminder_generation,warning_generation)
                 SELECT id,$3,$4,$5,$6,$7,$8,$9,$10 FROM envelope
                 WHERE account_id=$1 AND id=$2 AND kind = 'envelope' AND policy_version >= $8
                 ON CONFLICT(envelope_id,recipient_guid) DO UPDATE SET
                    activated_at=excluded.activated_at, next_index=excluded.next_index,
                    warned_at=excluded.warned_at, address_version=excluded.address_version,
                    generation=excluded.generation,
                    reminder_generation=excluded.reminder_generation,
                    warning_generation=excluded.warning_generation",
            )
            .bind(account.to_string())
            .bind(id.to_string())
            .bind(guid.to_string())
            .bind(c.activated_at)
            .bind(c.next_index)
            .bind(c.warned_at)
            .bind(c.address_version)
            .bind(c.generation)
            .bind(c.reminder_generation)
            .bind(c.warning_generation)
            .execute(&mut *self.tx)
            .await?;
            if result.rows_affected() != 1 {
                return Err(StoreError::Db("missing notice owner".into()));
            }
        } else {
            sqlx::query(
                "DELETE FROM notice_cursor WHERE envelope_id=$2 AND recipient_guid=$3
                 AND EXISTS (SELECT 1 FROM envelope WHERE account_id=$1 AND id=$2 AND kind = 'envelope')",
            )
            .bind(account.to_string())
            .bind(id.to_string())
            .bind(guid.to_string())
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }
    async fn lock_due(
        &mut self,
        lock: &crate::RightsLock,
        key: &DueKey,
    ) -> Result<Option<DueRow>, StoreError> {
        self.locks.check(lock)?;
        if key.account != lock.account() {
            return Ok(None);
        }
        self.due_under_envelope_lock(key).await
    }
    async fn due_under_envelope_lock(
        &mut self,
        key: &DueKey,
    ) -> Result<Option<DueRow>, StoreError> {
        let owner = sqlx::query("SELECT id FROM envelope WHERE account_id=$1 AND id=$2 AND kind = 'envelope' FOR UPDATE")
            .bind(key.account.to_string())
            .bind(key.envelope.to_string())
            .fetch_optional(&mut *self.tx)
            .await?;
        if owner.is_none() {
            return Ok(None);
        }
        let row = sqlx::query(
            "SELECT * FROM workflow_due WHERE envelope_id=$1 AND kind=$2 AND subject=$3",
        )
        .bind(key.envelope.to_string())
        .bind(&key.kind)
        .bind(&key.subject)
        .fetch_optional(&mut *self.tx)
        .await?;
        row.map(|r| {
            Ok(DueRow {
                key: key.clone(),
                generation: r.try_get("generation")?,
                occurrence: r.try_get("occurrence")?,
                due_at: r.try_get("due_at")?,
                retry_at: r.try_get("retry_at")?,
            })
        })
        .transpose()
    }
    async fn allocate_due(&mut self, key: &DueKey) -> Result<i64, StoreError> {
        Ok(sqlx::query_scalar(
            "UPDATE envelope SET timer_generation=timer_generation+1
             WHERE account_id=$1 AND id=$2 AND kind = 'envelope' AND policy_version>0
               AND timer_generation<9223372036854775807 RETURNING timer_generation",
        )
        .bind(key.account.to_string())
        .bind(key.envelope.to_string())
        .fetch_one(&mut *self.tx)
        .await?)
    }
    async fn save_due(&mut self, row: &DueRow) -> Result<(), StoreError> {
        let k = &row.key;
        let result = sqlx::query(
            "INSERT INTO workflow_due
                (envelope_id,kind,subject,generation,occurrence,due_at,retry_at)
             SELECT id,$3,$4,$5,$6,$7,$8 FROM envelope WHERE account_id=$1 AND id=$2 AND kind = 'envelope' AND timer_generation>=$5
             ON CONFLICT(envelope_id,kind,subject) DO UPDATE SET
                generation=excluded.generation, occurrence=excluded.occurrence,
                due_at=excluded.due_at,retry_at=excluded.retry_at
             WHERE workflow_due.generation<=excluded.generation",
        )
        .bind(k.account.to_string())
        .bind(k.envelope.to_string())
        .bind(&k.kind)
        .bind(&k.subject)
        .bind(row.generation)
        .bind(row.occurrence)
        .bind(row.due_at)
        .bind(row.retry_at)
        .execute(&mut *self.tx)
        .await?;
        if result.rows_affected() != 1 {
            return Err(StoreError::Conflict("timer changed".into()));
        }
        Ok(())
    }
    async fn take_due(&mut self, row: &DueRow) -> Result<bool, StoreError> {
        let k = &row.key;
        Ok(sqlx::query(
            "DELETE FROM workflow_due WHERE envelope_id=$2 AND kind=$3 AND subject=$4
               AND generation=$5 AND occurrence=$6 AND due_at=$7
               AND EXISTS(SELECT 1 FROM envelope WHERE account_id=$1 AND id=$2 AND kind = 'envelope')",
        )
        .bind(k.account.to_string())
        .bind(k.envelope.to_string())
        .bind(&k.kind)
        .bind(&k.subject)
        .bind(row.generation)
        .bind(row.occurrence)
        .bind(row.due_at)
        .execute(&mut *self.tx)
        .await?
        .rows_affected()
            == 1)
    }
    async fn scan_due(
        &mut self,
        now: i64,
        cursor: Option<&DueRow>,
        limit: u32,
    ) -> Result<Vec<DueRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT d.*,e.account_id FROM workflow_due d JOIN envelope e ON e.id=d.envelope_id AND e.kind = 'envelope'
             WHERE retry_at<=$1 AND (retry_at,d.envelope_id,d.kind,subject)>($2,$3,$4,$5)
             ORDER BY retry_at,d.envelope_id,d.kind,subject LIMIT $6",
        )
        .bind(now)
        .bind(cursor.map_or(i64::MIN, |r| r.retry_at))
        .bind(cursor.map_or_else(String::new, |r| r.key.envelope.to_string()))
        .bind(cursor.map_or("", |r| r.key.kind.as_str()))
        .bind(cursor.map_or("", |r| r.key.subject.as_str()))
        .bind(i64::from(limit))
        .fetch_all(&mut *self.tx)
        .await?;
        rows.into_iter()
            .map(|r| {
                Ok(DueRow {
                    key: DueKey {
                        account: r
                            .try_get::<&str, _>("account_id")?
                            .parse()
                            .map_err(|_| StoreError::Db("bad timer account".into()))?,
                        envelope: r
                            .try_get::<&str, _>("envelope_id")?
                            .parse()
                            .map_err(|_| StoreError::Db("bad timer envelope".into()))?,
                        kind: r.try_get("kind")?,
                        subject: r.try_get("subject")?,
                    },
                    generation: r.try_get("generation")?,
                    occurrence: r.try_get("occurrence")?,
                    due_at: r.try_get("due_at")?,
                    retry_at: r.try_get("retry_at")?,
                })
            })
            .collect()
    }

    async fn load_steps(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
    ) -> Result<Vec<StepRow>, StoreError> {
        let rows = sqlx::query(
            "SELECT s.* FROM workflow_step s JOIN envelope e ON e.id=s.envelope_id AND e.kind = 'envelope'
            WHERE e.account_id=$1 AND e.id=$2 ORDER BY s.routing_order",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_all(&mut *self.tx)
        .await?;
        rows.into_iter()
            .map(|r| {
                let step = StepRow {
                    step_id: r.try_get("step_id")?,
                    routing_order: crate::envelopes::u32_from_db(i64::from(
                        r.try_get::<i32, _>("routing_order")?,
                    ))?,
                    rule: json(r.try_get("rule")?)?,
                    status: match r.try_get("status")? {
                        "pending" => GateState::Pending,
                        "waiting" => GateState::Waiting,
                        "released" => GateState::Released,
                        "skipped" => GateState::Skipped,
                        _ => return Err(StoreError::Db("unknown workflow step state".into())),
                    },
                    triggered_at: r.try_get("triggered_at")?,
                    resume_at: r.try_get("resume_at")?,
                    completed_at: r.try_get("completed_at")?,
                    selected_rule_order: r
                        .try_get::<Option<i32>, _>("selected_rule_order")?
                        .map(|n| crate::envelopes::u32_from_db(i64::from(n)))
                        .transpose()?,
                    selected_label: r.try_get("selected_label")?,
                };
                step.validate()?;
                Ok(step)
            })
            .collect()
    }

    async fn save_steps(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        generation: u64,
        steps: &[StepRow],
    ) -> Result<(), StoreError> {
        if self
            .workflow_at(account, id, Some(generation))
            .await?
            .is_none()
        {
            return Err(StoreError::Conflict("missing workflow".into()));
        }
        for step in steps {
            step.validate()?;
        }
        sqlx::query(
            "DELETE FROM workflow_step WHERE envelope_id=$1 AND EXISTS
            (SELECT 1 FROM envelope WHERE id=$1 AND account_id=$2 AND policy_version=$3 AND kind = 'envelope')",
        )
        .bind(id.to_string())
        .bind(account.to_string())
        .bind(u64_to_db(generation)?)
        .execute(&mut *self.tx)
        .await?;
        for s in steps {
            let status = match s.status {
                GateState::Pending => "pending",
                GateState::Waiting => "waiting",
                GateState::Released => "released",
                GateState::Skipped => "skipped",
            };
            sqlx::query(
                "INSERT INTO workflow_step (envelope_id,step_id,routing_order,rule,status,
                triggered_at,resume_at,completed_at,selected_rule_order,selected_label)
                VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            )
            .bind(id.to_string())
            .bind(&s.step_id)
            .bind(crate::envelopes::u32_to_i32(s.routing_order)?)
            .bind(to_json(&s.rule))
            .bind(status)
            .bind(s.triggered_at)
            .bind(s.resume_at)
            .bind(s.completed_at)
            .bind(super::opt_i32(s.selected_rule_order)?)
            .bind(&s.selected_label)
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }

    async fn workflow_at(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        expected: Option<u64>,
    ) -> Result<Option<WorkflowRow>, StoreError> {
        // Read both markers in one snapshot, including an envelope missing its policy.
        let Some(r) = sqlx::query(
            "SELECT e.policy_version, (e.sent_at IS NOT NULL) AS sent, w.* FROM envelope e
             LEFT JOIN workflow w ON w.envelope_id=e.id
             WHERE e.account_id=$1 AND e.id=$2 AND e.kind = 'envelope'",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_optional(&mut *self.tx)
        .await?
        else {
            if expected.is_some() {
                return Err(StoreError::Conflict("envelope gone".into()));
            }
            return Ok(None);
        };
        let version: i64 = r.try_get("policy_version")?;
        if expected.is_some_and(|v| Some(v) != u64::try_from(version).ok()) {
            return Err(StoreError::Conflict("policy changed".into()));
        }
        let generation: Option<i64> = r.try_get("generation")?;
        match (version, generation) {
            (0, None) => return Ok(None),
            (v, Some(g)) if v == g && v > 0 => {}
            _ => return Err(StoreError::Db("inconsistent workflow version".into())),
        }
        let row = WorkflowRow {
            account_id: account,
            envelope_id: id,
            generation: u64_from_db(version)?,
            definition: json(r.try_get("definition")?)?,
            phase: r.try_get("phase")?,
            current_step_id: r.try_get("current_step_id")?,
            manual_hold: r.try_get("manual_hold")?,
            schedule_ready: r.try_get("schedule_ready")?,
            armed_at: r.try_get("armed_at")?,
            send_due: r.try_get("send_due")?,
            released_at: r.try_get("released_at")?,
            expires_at: r.try_get("expires_at")?,
            notification: r
                .try_get::<Option<String>, _>("notification")?
                .as_deref()
                .map(json)
                .transpose()?,
            visibility_enabled: r.try_get("visibility_enabled")?,
            failure_code: r.try_get("failure_code")?,
            trial_since: r.try_get("trial_since")?,
            trial_runs: u32::try_from(r.try_get::<i64, _>("trial_runs")?)
                .map_err(|_| StoreError::Db("invalid trial count".into()))?,
            trial_timeouts: u32::try_from(r.try_get::<i64, _>("trial_timeouts")?)
                .map_err(|_| StoreError::Db("invalid trial count".into()))?,
        };
        row.validate_sent(r.try_get("sent")?)?;
        Ok(Some(row))
    }

    async fn put_workflow(&mut self, row: &WorkflowRow) -> Result<(), StoreError> {
        row.validate()?;
        let generation = u64_to_db(row.generation)?;
        let changed = sqlx::query(
            "UPDATE envelope SET policy_version=$1
             WHERE account_id=$2 AND id=$3 AND policy_version=$4 AND kind = 'envelope'
             AND (sent_at IS NOT NULL)=$5
             AND policy_version=COALESCE((SELECT generation FROM workflow
                 WHERE envelope_id=envelope.id),0)",
        )
        .bind(generation)
        .bind(row.account_id.to_string())
        .bind(row.envelope_id.to_string())
        .bind(generation - 1)
        .bind(row.phase != "draft")
        .execute(&mut *self.tx)
        .await?;
        if changed.rows_affected() != 1 {
            return Err(StoreError::Conflict("workflow version".into()));
        }
        sqlx::query(
            "INSERT INTO workflow (envelope_id, generation, definition, phase, current_step_id,
                manual_hold, schedule_ready, armed_at, send_due, released_at, expires_at,
                notification, visibility_enabled, failure_code, trial_since, trial_runs,
                trial_timeouts)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17)
             ON CONFLICT (envelope_id) DO UPDATE SET
                generation=excluded.generation,
                definition=excluded.definition,
                phase=excluded.phase,
                current_step_id=excluded.current_step_id,
                manual_hold=excluded.manual_hold,
                schedule_ready=excluded.schedule_ready,
                armed_at=excluded.armed_at,
                send_due=excluded.send_due,
                released_at=excluded.released_at,
                expires_at=excluded.expires_at,
                notification=excluded.notification,
                visibility_enabled=excluded.visibility_enabled,
                failure_code=excluded.failure_code,
                trial_since=excluded.trial_since,
                trial_runs=excluded.trial_runs,
                trial_timeouts=excluded.trial_timeouts",
        )
        .bind(row.envelope_id.to_string())
        .bind(generation)
        .bind(to_json(&row.definition))
        .bind(&row.phase)
        .bind(&row.current_step_id)
        .bind(row.manual_hold)
        .bind(row.schedule_ready)
        .bind(row.armed_at)
        .bind(row.send_due)
        .bind(row.released_at)
        .bind(row.expires_at)
        .bind(row.notification.as_ref().map(to_json))
        .bind(row.visibility_enabled)
        .bind(&row.failure_code)
        .bind(row.trial_since)
        .bind(i64::from(row.trial_runs))
        .bind(i64::from(row.trial_timeouts))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn read_access(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
    ) -> Result<Vec<AccessPair>, StoreError> {
        sqlx::query(
            "SELECT a.* FROM document_access a JOIN envelope e ON e.id=a.envelope_id AND e.kind = 'envelope'
             WHERE e.account_id=$1 AND e.id=$2 ORDER BY recipient_guid,document_id",
        )
        .bind(account.to_string())
        .bind(id.to_string())
        .fetch_all(&mut *self.tx)
        .await?
        .into_iter()
        .map(|r| {
            Ok(AccessPair {
                recipient_guid: r
                    .try_get::<String, _>("recipient_guid")?
                    .parse()
                    .map_err(|_| StoreError::Db("invalid recipient guid".into()))?,
                document_id: u32::try_from(r.try_get::<i32, _>("document_id")?)
                    .map_err(|_| StoreError::Db("invalid document".into()))?,
                explicit_visible: r.try_get("explicit_visible")?,
                excluded: r.try_get("excluded")?,
                allowed: r.try_get("allowed")?,
            })
        })
        .collect()
    }
    async fn replace_access(
        &mut self,
        account: AccountId,
        id: EnvelopeId,
        generation: u64,
        pairs: &[AccessPair],
    ) -> Result<(), StoreError> {
        // Serialize replacement with send before reading the workflow.
        sqlx::query("SELECT id FROM envelope WHERE account_id=$1 AND id=$2 AND kind = 'envelope' FOR UPDATE")
            .bind(account.to_string())
            .bind(id.to_string())
            .fetch_optional(&mut *self.tx)
            .await?;
        if !self
            .workflow_at(account, id, Some(generation))
            .await?
            .is_some_and(|w| w.phase == "draft")
        {
            return Err(StoreError::Db("access requires a draft policy".into()));
        }
        sqlx::query("DELETE FROM document_access WHERE envelope_id=$1")
            .bind(id.to_string())
            .execute(&mut *self.tx)
            .await?;
        self.insert_pairs(id, pairs).await
    }
    async fn start_visibility(
        &mut self,
        row: &WorkflowRow,
        pairs: &[AccessPair],
    ) -> Result<(), StoreError> {
        if row.generation != 1 || !row.visibility_enabled {
            return Err(StoreError::Conflict("initial visibility".into()));
        }
        self.put_workflow(row).await?;
        self.insert_pairs(row.envelope_id, pairs).await
    }
}

impl PgTx {
    async fn insert_pairs(
        &mut self,
        id: EnvelopeId,
        pairs: &[AccessPair],
    ) -> Result<(), StoreError> {
        for pair in pairs {
            sqlx::query(
                "INSERT INTO document_access
                 (envelope_id,recipient_guid,document_id,explicit_visible,excluded,allowed)
                 VALUES ($1,$2,$3,$4,$5,$6)",
            )
            .bind(id.to_string())
            .bind(pair.recipient_guid.to_string())
            .bind(
                i32::try_from(pair.document_id)
                    .map_err(|_| StoreError::Db("invalid document".into()))?,
            )
            .bind(pair.explicit_visible)
            .bind(pair.excluded)
            .bind(pair.allowed)
            .execute(&mut *self.tx)
            .await?;
        }
        Ok(())
    }
}
