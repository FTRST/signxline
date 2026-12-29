//! Requirements checked before parsing and again under the account lock.
use crate::{Operation, envelopes::store_error, error::ApiError};
use signxline_core::{
    AccountId,
    rights::{Right, Rights},
};
use signxline_store::{Held, Tx, Viewer};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Need {
    Member,
    Right(Right),
}
/// Changing the notification defaults is not supported, and every member is told so.
pub(crate) fn least(op: Operation) -> Need {
    use Operation::*;
    match op {
        BulkSendV2BatchGetBulkSendBatches
        | BulkSendV2BatchGetBulkSendBatchStatus
        | BulkSendV2EnvelopesGetBulkSendBatchEnvelopes
        | BulkSendV2CRUDGetBulkSendLists
        | BulkSendV2CRUDGetBulkSendList
        | NotificationGetEnvelopesEnvelopeIdNotification
        | RecipientsGetRecipientDocumentVisibility
        | EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition
        | EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition
        | NotificationDefaultsGetNotificationDefaults
        | NotificationDefaultsPutNotificationDefaults
        | AccountsGetAccount
        | ConsumerDisclosureGetConsumerDisclosure
        | ConsumerDisclosureGetConsumerDisclosureLangCode
        | EnvelopesGetEnvelopes
        | EnvelopesPutStatus
        | EnvelopesGetEnvelope
        | AuditEventsGetAuditEvents
        | CustomFieldsGetCustomFields
        | DocumentsGetDocuments
        | DocumentsGetDocument
        | RecipientsGetRecipients
        | ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId
        | ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode
        | FoldersGetFolders
        | FoldersGetFolderItems
        | RecipientsGetRecipientTabs
        | TabsGetDocumentTabs
        | PagesGetPageImages
        | PagesGetPageImage
        | FormDataGetFormData
        | SettingsGetSettings
        | AccountPasswordRulesGetAccountPasswordRules
        | UsersGetUsers
        | UserGetUser
        | UserPutUser
        | GroupsGetGroups
        | GroupsGetGroupUsers
        | PermissionProfilesGetPermissionProfiles
        | PermissionProfilesGetPermissionProfile
        | TabSettingsGetTabSettings
        | AccountCustomFieldsGetAccountCustomFields => Need::Member,
        BulkSendV2BatchPutBulkSendBatchStatus
        | BulkSendV2BatchPutBulkSendBatchAction
        | BulkSendV2CRUDPostBulkSendList
        | BulkSendV2CRUDPutBulkSendList
        | BulkSendV2CRUDDeleteBulkSendList
        | BulkSendV2SendPostBulkSendRequest
        | BulkSendV2TestPostBulkSendTestRequest => Need::Right(Right::Bulk),
        NotificationPutEnvelopesEnvelopeIdNotification
        | RecipientsPutRecipientDocumentVisibility
        | RecipientsPutRecipientsDocumentVisibility
        | EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition
        | EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition
        | EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition
        | EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition
        | EnvelopesPostEnvelopes
        | EnvelopesPutEnvelope
        | CustomFieldsDeleteCustomFields
        | CustomFieldsPostCustomFields
        | CustomFieldsPutCustomFields
        | DocumentsDeleteDocuments
        | RecipientsDeleteRecipients
        | RecipientsPostRecipients
        | RecipientsPutRecipients
        | RecipientsDeleteRecipient
        | ViewsPostEnvelopeRecipientView
        | ViewsPostEnvelopeSenderView
        | ViewsPostEnvelopeEditView
        | ViewsPostEnvelopeCorrectView
        | ViewsPostAccountConsoleView
        | FoldersPutFolderById
        | RecipientsPostRecipientTabs
        | RecipientsPutRecipientTabs
        | RecipientsDeleteRecipientTabs => Need::Right(Right::Send),
        ConsumerDisclosurePutConsumerDisclosure
        | ConnectGetConnectConfigs
        | ConnectPostConnectConfiguration
        | ConnectPutConnectConfiguration
        | ConnectGetConnectConfig
        | ConnectDeleteConnectConfig
        | ConnectHmacGetConnectSecret
        | ConnectHmacCreateConnectSecret
        | ConnectHmacDeleteConnectSecret
        | SettingsPutSettings
        | AccountPasswordRulesPutAccountPasswordRules
        | UsersPostUsers
        | UsersPutUsers
        | UsersDeleteUsers
        | GroupsPostGroups
        | GroupsPutGroups
        | GroupsDeleteGroups
        | GroupsPutGroupUsers
        | GroupsDeleteGroupUsers
        | PermissionProfilesPostPermissionProfiles
        | PermissionProfilesPutPermissionProfiles
        | PermissionProfilesDeletePermissionProfiles
        | TabSettingsPutSettings
        | AccountCustomFieldsPostAccountCustomFields
        | AccountCustomFieldsPutAccountCustomFields
        | AccountCustomFieldsDeleteAccountCustomFields => Need::Right(Right::Admin),
        DocumentsPutDocuments | DocumentsPutDocument => Need::Right(Right::Upload),
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Check {
    need: Need,
    api: bool,
    pub send: bool,
    upload: bool,
}
impl Check {
    pub fn rest(op: Operation) -> Self {
        Self {
            api: true,
            // Documents change an envelope, as every other change does.
            send: matches!(
                op,
                Operation::DocumentsPutDocuments | Operation::DocumentsPutDocument
            ),
            ..Self::console(least(op))
        }
    }
    pub fn console(need: Need) -> Self {
        Self {
            need,
            api: false,
            send: false,
            upload: false,
        }
    }
    /// What the body brings: `upload` for new documents.
    pub fn body(mut self, upload: bool) -> Self {
        self.upload |= upload;
        self
    }
    pub fn allows(self, r: Rights) -> bool {
        (!self.api || r.has(Right::Api))
            && (!self.send || r.has(Right::Send))
            && (!self.upload || r.has(Right::Upload))
            && match self.need {
                Need::Member => true,
                Need::Right(right) => r.has(right),
            }
    }
    pub fn require(self, r: Rights) -> Result<(), ApiError> {
        if self.allows(r) {
            Ok(())
        } else {
            Err(ApiError::UserLacksPermissions)
        }
    }
    pub async fn hold_current(
        self,
        tx: &mut dyn Tx,
        account: AccountId,
        v: Viewer,
    ) -> Result<Held, ApiError> {
        let lock = tx.share_rights(account).await.map_err(store_error)?;
        let held = tx
            .rights_of(&lock, v.actor, v.owner)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::UserLacksPermissions)?;
        self.require(held.rights)?;
        Ok(held)
    }

    pub async fn hold(
        self,
        tx: &mut dyn Tx,
        account: AccountId,
        v: Viewer,
    ) -> Result<Held, ApiError> {
        let held = self.hold_current(tx, account, v).await?;
        if v.is_admin() && held.scope != v.scope {
            return Err(ApiError::UserLacksPermissions);
        }
        Ok(held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Operation::*;
    #[test]
    fn every_operation_has_a_need() {
        for (_, _, op) in crate::ROUTES {
            let _ = least(*op);
        }
    }
    #[test]
    fn documents_need_send_and_upload() {
        use signxline_core::rights::{Builtin, ProfileSettings};
        let mut own = ProfileSettings::builtin(Builtin::Sender);
        own.disable_document_upload = true;
        let no_upload = Rights::of(&own);
        assert!(Check::rest(EnvelopesPostEnvelopes).allows(no_upload));
        let create = Check::rest(EnvelopesPostEnvelopes).body(true);
        assert!(!create.allows(no_upload));
        assert!(!Check::rest(DocumentsPutDocuments).allows(no_upload));
        own.disable_document_upload = false;
        own.allow_envelope_sending = false;
        let no_send = Rights::of(&own);
        assert!(!Check::rest(DocumentsPutDocuments).allows(no_send));
        assert!(!Check::rest(DocumentsPutDocument).allows(no_send));
    }
}
