//! What an admin sets for an account: its settings, its custom fields, and the
//! record of each change (Plan 3.5 spec §8, §9).
use crate::{DateSettings, StoreError};
use std::ops::Range;

use async_trait::async_trait;
use serde_json::Value;
use signxline_core::{AccountId, UserId};
use time::OffsetDateTime;

/// One change of an account's settings. It is never changed or deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountChange {
    pub account_id: AccountId,
    pub at: OffsetDateTime,
    /// The user and their name then. None for the operator.
    pub actor: Option<(UserId, String)>,
    pub client_ip: Option<String>,
    /// What was changed; opaque to the store.
    pub action: String,
    /// The old and the new values.
    pub details: Value,
}

/// A custom field that each new envelope of the account gets.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountFieldRow {
    pub account_id: AccountId,
    pub field_id: u32,
    /// `text` or `list`; opaque to the store.
    pub kind: String,
    pub name: String,
    pub value: String,
    pub show: bool,
    pub required: bool,
    pub list_items: Vec<String>,
}

/// The first `field_id` that an account gives out.
pub const FIRST_ACCOUNT_FIELD_ID: u32 = 1_000_000_000;

/// The custom fields of an account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountFields {
    /// By ID, so the oldest first.
    pub rows: Vec<AccountFieldRow>,
    /// The IDs given out so far, those of deleted fields too.
    pub ids: Range<u32>,
}

/// What an envelope takes from its account, all of one moment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountSetup {
    pub name: String,
    pub settings: Value,
    pub dates: DateSettings,
    pub fields: AccountFields,
}

#[async_trait]
pub trait AccountSettingsTx: Send {
    /// The account's settings. Until this transaction ends, no other one can
    /// lock them, and new envelopes don't wait. `NotFound` without the account.
    async fn lock_account_settings(&mut self, account: AccountId) -> Result<Value, StoreError>;
    /// Replaces the settings. The caller has locked and read them before.
    async fn set_account_settings(
        &mut self,
        account: AccountId,
        settings: &Value,
    ) -> Result<(), StoreError>;

    /// Adds the change under the lock of [`lock_account_settings`], and returns
    /// its number in the account, from 1.
    ///
    /// [`lock_account_settings`]: Self::lock_account_settings
    async fn append_account_change(&mut self, change: &AccountChange) -> Result<u64, StoreError>;
    /// The account's changes with their numbers, the oldest first.
    async fn account_changes(
        &mut self,
        account: AccountId,
    ) -> Result<Vec<(u64, AccountChange)>, StoreError>;

    /// Read in one statement: PostgreSQL could show another admin's commit
    /// between two. `NotFound` without the account.
    async fn account_setup(&mut self, account: AccountId) -> Result<AccountSetup, StoreError>;
    /// The fields of [`account_setup`] alone.
    ///
    /// [`account_setup`]: Self::account_setup
    async fn account_fields(&mut self, account: AccountId) -> Result<AccountFields, StoreError> {
        Ok(self.account_setup(account).await?.fields)
    }
    /// Adds the field under a new ID, whatever `field_id` says, and returns that.
    /// An ID is never given out twice, also after a deletion. `Conflict` if the
    /// account has a field of this name.
    async fn insert_account_field(&mut self, field: &AccountFieldRow) -> Result<u32, StoreError>;
    /// False if the account has no such field. `Conflict` as for a new one.
    async fn update_account_field(&mut self, field: &AccountFieldRow) -> Result<bool, StoreError>;
    /// False if the account has no such field.
    async fn delete_account_field(
        &mut self,
        account: AccountId,
        field_id: u32,
    ) -> Result<bool, StoreError>;
}
