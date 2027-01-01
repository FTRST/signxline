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
        | ResponsiveHtmlGetEnvelopeHtmlDefinitions
        | ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions
        | ResponsiveHtmlPostResponsiveHtmlPreview
        | ResponsiveHtmlPostDocumentResponsiveHtmlPreview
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
        | UserAuthorizationCreateUserAuthorization
        | UserAuthorizationGetUserAuthorization
        | UserAuthorizationUpdateUserAuthorization
        | UserAuthorizationDeleteUserAuthorization
        | UserAuthorizationsGetPrincipalUserAuthorizations
        | UserAuthorizationsPostUserAuthorizations
        | UserAuthorizationsDeleteUserAuthorizations
        | UserAgentAuthorizationsGetAgentUserAuthorizations
        | UsersGetUsers
        | UserGetUser
        | UserPutUser
        | BrandsGetBrands
        | BrandGetBrand
        | BrandExportGetBrandExportFile
        | BrandLogoGetBrandLogo
        | BrandResourcesGetBrandResourcesList
        | BrandResourcesGetBrandResources
        | BrandResourcesPutBrandResources
        | BrandsGetGroupBrands
        | SigningGroupsGetSigningGroups
        | SigningGroupsGetSigningGroup
        | SigningGroupsGetSigningGroupUsers
        | GroupsGetGroups
        | GroupsGetGroupUsers
        | PermissionProfilesGetPermissionProfiles
        | PermissionProfilesGetPermissionProfile
        | TabSettingsGetTabSettings
        | AccountCustomFieldsGetAccountCustomFields
        | TemplatesGetTemplates
        | TemplatesGetTemplate
        | DocumentsGetTemplateDocuments
        | DocumentsGetTemplateDocument
        | RecipientsGetTemplateRecipients
        | RecipientsGetTemplateRecipientTabs
        | TabsGetTemplateDocumentTabs
        | CustomFieldsGetTemplateCustomFields
        | PagesGetTemplatePageImages
        | PagesGetTemplatePageImage => Need::Member,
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
        | RecipientsDeleteRecipientTabs
        | TemplatesPostTemplates
        | TemplatesPutTemplate
        | DocumentsDeleteTemplateDocuments
        | RecipientsPostTemplateRecipients
        | RecipientsPutTemplateRecipients
        | RecipientsDeleteTemplateRecipients
        | RecipientsDeleteTemplateRecipient
        | RecipientsPostTemplateRecipientTabs
        | RecipientsPutTemplateRecipientTabs
        | RecipientsDeleteTemplateRecipientTabs
        | CustomFieldsPostTemplateCustomFields
        | CustomFieldsPutTemplateCustomFields
        | AccountIdentityVerificationGetAccountIdentityVerification
        | CustomFieldsDeleteTemplateCustomFields => Need::Right(Right::Send),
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
        | BrandsPostBrands
        | BrandsDeleteBrands
        | BrandsPutGroupBrands
        | BrandsDeleteGroupBrands
        | BrandPutBrand
        | BrandDeleteBrand
        | BrandLogoPutBrandLogo
        | BrandLogoDeleteBrandLogo
        | SigningGroupsPutSigningGroups
        | SigningGroupsPostSigningGroups
        | SigningGroupsDeleteSigningGroups
        | SigningGroupsPutSigningGroup
        | SigningGroupsPutSigningGroupUsers
        | SigningGroupsDeleteSigningGroupUsers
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
        DocumentsPutDocuments
        | DocumentsPutDocument
        | DocumentsPutTemplateDocuments
        | DocumentsPutTemplateDocument => Need::Right(Right::Upload),
    }
}
pub(crate) fn for_others(op: Operation) -> bool {
    use Operation::*;
    match op {
        NotificationGetEnvelopesEnvelopeIdNotification
        | RecipientsGetRecipientDocumentVisibility
        | EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition
        | EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition
        | EnvelopesGetEnvelopes
        | EnvelopesPutStatus
        | EnvelopesGetEnvelope
        | AuditEventsGetAuditEvents
        | CustomFieldsGetCustomFields
        | DocumentsGetDocuments
        | DocumentsGetDocument
        | ResponsiveHtmlGetEnvelopeHtmlDefinitions
        | ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions
        | ResponsiveHtmlPostResponsiveHtmlPreview
        | ResponsiveHtmlPostDocumentResponsiveHtmlPreview
        | RecipientsGetRecipients
        | FoldersGetFolders
        | FoldersGetFolderItems
        | RecipientsGetRecipientTabs
        | TabsGetDocumentTabs
        | PagesGetPageImages
        | PagesGetPageImage
        | FormDataGetFormData
        | NotificationPutEnvelopesEnvelopeIdNotification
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
        | FoldersPutFolderById
        | RecipientsPostRecipientTabs
        | RecipientsPutRecipientTabs
        | RecipientsDeleteRecipientTabs
        | DocumentsPutDocuments
        | DocumentsPutDocument => true,
        BulkSendV2BatchGetBulkSendBatches
        | BulkSendV2BatchGetBulkSendBatchStatus
        | BulkSendV2EnvelopesGetBulkSendBatchEnvelopes
        | BulkSendV2CRUDGetBulkSendLists
        | BulkSendV2CRUDGetBulkSendList
        | NotificationDefaultsGetNotificationDefaults
        | NotificationDefaultsPutNotificationDefaults
        | AccountsGetAccount
        | ConsumerDisclosureGetConsumerDisclosure
        | ConsumerDisclosureGetConsumerDisclosureLangCode
        | ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId
        | ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode
        | SettingsGetSettings
        | AccountPasswordRulesGetAccountPasswordRules
        | UsersGetUsers
        | UserGetUser
        | UserPutUser
        | BrandsGetBrands
        | BrandGetBrand
        | BrandExportGetBrandExportFile
        | BrandLogoGetBrandLogo
        | BrandResourcesGetBrandResourcesList
        | BrandResourcesGetBrandResources
        | BrandResourcesPutBrandResources
        | BrandsGetGroupBrands
        | AccountIdentityVerificationGetAccountIdentityVerification
        | SigningGroupsGetSigningGroups
        | SigningGroupsGetSigningGroup
        | SigningGroupsGetSigningGroupUsers
        | GroupsGetGroups
        | GroupsGetGroupUsers
        | PermissionProfilesGetPermissionProfiles
        | PermissionProfilesGetPermissionProfile
        | TabSettingsGetTabSettings
        | AccountCustomFieldsGetAccountCustomFields
        | BulkSendV2BatchPutBulkSendBatchStatus
        | BulkSendV2BatchPutBulkSendBatchAction
        | BulkSendV2CRUDPostBulkSendList
        | BulkSendV2CRUDPutBulkSendList
        | BulkSendV2CRUDDeleteBulkSendList
        | BulkSendV2SendPostBulkSendRequest
        | BulkSendV2TestPostBulkSendTestRequest
        | ViewsPostEnvelopeRecipientView
        | ViewsPostEnvelopeSenderView
        | ViewsPostEnvelopeEditView
        | ViewsPostEnvelopeCorrectView
        | ViewsPostAccountConsoleView
        | ConsumerDisclosurePutConsumerDisclosure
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
        | BrandsPostBrands
        | BrandsDeleteBrands
        | BrandsPutGroupBrands
        | BrandsDeleteGroupBrands
        | BrandPutBrand
        | BrandDeleteBrand
        | BrandLogoPutBrandLogo
        | BrandLogoDeleteBrandLogo
        | SigningGroupsPutSigningGroups
        | SigningGroupsPostSigningGroups
        | SigningGroupsDeleteSigningGroups
        | SigningGroupsPutSigningGroup
        | SigningGroupsPutSigningGroupUsers
        | SigningGroupsDeleteSigningGroupUsers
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
        | UserAuthorizationCreateUserAuthorization
        | UserAuthorizationGetUserAuthorization
        | UserAuthorizationUpdateUserAuthorization
        | UserAuthorizationDeleteUserAuthorization
        | UserAuthorizationsGetPrincipalUserAuthorizations
        | UserAuthorizationsPostUserAuthorizations
        | UserAuthorizationsDeleteUserAuthorizations
        | UserAgentAuthorizationsGetAgentUserAuthorizations
        | AccountCustomFieldsDeleteAccountCustomFields
        | TemplatesPostTemplates
        | TemplatesGetTemplates
        | TemplatesGetTemplate
        | TemplatesPutTemplate
        | DocumentsGetTemplateDocuments
        | DocumentsPutTemplateDocuments
        | DocumentsDeleteTemplateDocuments
        | DocumentsGetTemplateDocument
        | DocumentsPutTemplateDocument
        | RecipientsGetTemplateRecipients
        | RecipientsPostTemplateRecipients
        | RecipientsPutTemplateRecipients
        | RecipientsDeleteTemplateRecipients
        | RecipientsDeleteTemplateRecipient
        | RecipientsGetTemplateRecipientTabs
        | RecipientsPostTemplateRecipientTabs
        | RecipientsPutTemplateRecipientTabs
        | RecipientsDeleteTemplateRecipientTabs
        | TabsGetTemplateDocumentTabs
        | CustomFieldsGetTemplateCustomFields
        | CustomFieldsPostTemplateCustomFields
        | CustomFieldsPutTemplateCustomFields
        | CustomFieldsDeleteTemplateCustomFields
        | PagesGetTemplatePageImages
        | PagesGetTemplatePageImage => false,
    }
}
#[derive(Clone, Copy)]
pub(crate) struct Check {
    op: Option<Operation>,
    need: Need,
    api: bool,
    pub send: bool,
    pub writes: bool,
    upload: bool,
}
impl Check {
    pub fn folder_move(self) -> bool {
        self.op == Some(Operation::FoldersPutFolderById)
    }
    pub fn rest(op: Operation) -> Self {
        Self {
            op: Some(op),
            writes: writes(op),
            api: true,
            // Documents change an envelope, as every other change does.
            send: matches!(
                op,
                Operation::DocumentsPutDocuments
                    | Operation::DocumentsPutDocument
                    | Operation::DocumentsPutTemplateDocuments
                    | Operation::DocumentsPutTemplateDocument
            ),
            ..Self::console(least(op))
        }
    }
    pub fn console(need: Need) -> Self {
        Self {
            need,
            op: None,
            writes: false,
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
                Need::Right(right) => r.has(right)
                    || (self.op
                        == Some(
                            Operation::AccountIdentityVerificationGetAccountIdentityVerification,
                        )
                        && r.has(Right::Admin)),
            }
    }
    pub fn member(
        self,
        r: Rights,
        level: Option<signxline_store::SuspensionLevel>,
    ) -> Result<(), ApiError> {
        self.require(r)?;
        if self.writes {
            crate::limits::check(level, self.op == Some(Operation::UsersPostUsers))?;
        }
        Ok(())
    }
    pub fn require(self, r: Rights) -> Result<(), ApiError> {
        if self.allows(r) {
            Ok(())
        } else {
            Err(ApiError::UserLacksPermissions)
        }
    }
    fn delegation(self, held: &Held, clock: &dyn signxline_oauth::Clock) -> Result<(), ApiError> {
        use signxline_store::Permission::*;
        let denied = ApiError::UserLacksPermissions;
        let permission = held.permission.ok_or(ApiError::UserLacksPermissions)?;
        let r = held.rights;
        self.require(
            held.current_rights(clock.now())
                .ok_or(ApiError::UserLacksPermissions)?,
        )?;
        if permission >= Edit && !r.has(Right::Send)
            || permission == Send && !r.has(Right::ActForOthers)
            || permission < Send && self.op == Some(Operation::EnvelopesPostEnvelopes)
            || permission == Manage && self.need != Need::Member && !self.folder_move()
        {
            return Err(denied);
        }
        Ok(())
    }
    pub async fn hold_current(
        self,
        tx: &mut dyn Tx,
        account: AccountId,
        v: Viewer,
        clock: Option<&dyn signxline_oauth::Clock>,
    ) -> Result<Held, ApiError> {
        let lock = tx.share_rights(account).await.map_err(store_error)?;
        let held = tx
            .rights_of(&lock, v.actor, v.owner)
            .await
            .map_err(store_error)?
            .ok_or(ApiError::UserLacksPermissions)?;
        self.member(held.rights, held.suspension)?;
        if v.owner != v.actor {
            self.delegation(&held, clock.ok_or(ApiError::Internal)?)?;
        }
        Ok(held)
    }

    pub async fn hold(
        self,
        tx: &mut dyn Tx,
        account: AccountId,
        v: Viewer,
        clock: Option<&dyn signxline_oauth::Clock>,
    ) -> Result<Held, ApiError> {
        let held = self.hold_current(tx, account, v, clock).await?;
        if v.is_admin() && held.scope != v.scope {
            return Err(ApiError::UserLacksPermissions);
        }
        Ok(held)
    }
}

pub(crate) fn writes(op: Operation) -> bool {
    use Operation::*;
    match op {
        AccountsGetAccount
        | EnvelopesGetEnvelopes
        | EnvelopesGetEnvelope
        | EnvelopesPutStatus
        | RecipientsGetRecipients
        | DocumentsGetDocuments
        | DocumentsGetDocument
        | ResponsiveHtmlGetEnvelopeHtmlDefinitions
        | ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions
        | ResponsiveHtmlPostResponsiveHtmlPreview
        | ResponsiveHtmlPostDocumentResponsiveHtmlPreview
        | CustomFieldsGetCustomFields
        | FoldersGetFolders
        | FoldersGetFolderItems
        | AuditEventsGetAuditEvents
        | ConsumerDisclosureGetConsumerDisclosure
        | ConsumerDisclosureGetConsumerDisclosureLangCode
        | ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId
        | ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode
        | ConnectGetConnectConfigs
        | ConnectGetConnectConfig
        | ConnectHmacGetConnectSecret
        | RecipientsGetRecipientTabs
        | TabsGetDocumentTabs
        | PagesGetPageImages
        | PagesGetPageImage
        | FormDataGetFormData
        | BulkSendV2BatchGetBulkSendBatches
        | BulkSendV2BatchGetBulkSendBatchStatus
        | BulkSendV2EnvelopesGetBulkSendBatchEnvelopes
        | BulkSendV2CRUDGetBulkSendLists
        | BulkSendV2CRUDGetBulkSendList
        | BulkSendV2TestPostBulkSendTestRequest
        | NotificationGetEnvelopesEnvelopeIdNotification
        | RecipientsGetRecipientDocumentVisibility
        | EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition
        | EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition
        | NotificationDefaultsGetNotificationDefaults
        | TemplatesGetTemplates
        | TemplatesGetTemplate
        | DocumentsGetTemplateDocuments
        | DocumentsGetTemplateDocument
        | RecipientsGetTemplateRecipients
        | RecipientsGetTemplateRecipientTabs
        | TabsGetTemplateDocumentTabs
        | CustomFieldsGetTemplateCustomFields
        | PagesGetTemplatePageImages
        | PagesGetTemplatePageImage
        | SettingsGetSettings
        | AccountPasswordRulesGetAccountPasswordRules
        | TabSettingsGetTabSettings
        | PermissionProfilesGetPermissionProfiles
        | PermissionProfilesGetPermissionProfile
        | AccountCustomFieldsGetAccountCustomFields
        | UsersGetUsers
        | UserGetUser
        | GroupsGetGroups
        | GroupsGetGroupUsers
        | UserAuthorizationGetUserAuthorization
        | UserAuthorizationsGetPrincipalUserAuthorizations
        | UserAgentAuthorizationsGetAgentUserAuthorizations
        | BrandsGetBrands
        | BrandGetBrand
        | BrandExportGetBrandExportFile
        | BrandLogoGetBrandLogo
        | BrandResourcesGetBrandResourcesList
        | BrandResourcesGetBrandResources
        | BrandsGetGroupBrands
        | SigningGroupsGetSigningGroups
        | SigningGroupsGetSigningGroup
        | SigningGroupsGetSigningGroupUsers
        | AccountIdentityVerificationGetAccountIdentityVerification => false,
        AccountCustomFieldsDeleteAccountCustomFields
        | AccountCustomFieldsPostAccountCustomFields
        | AccountCustomFieldsPutAccountCustomFields
        | AccountPasswordRulesPutAccountPasswordRules
        | BrandDeleteBrand
        | BrandLogoDeleteBrandLogo
        | BrandLogoPutBrandLogo
        | BrandPutBrand
        | BrandResourcesPutBrandResources
        | BrandsDeleteBrands
        | BrandsDeleteGroupBrands
        | BrandsPostBrands
        | BrandsPutGroupBrands
        | BulkSendV2BatchPutBulkSendBatchAction
        | BulkSendV2BatchPutBulkSendBatchStatus
        | BulkSendV2CRUDDeleteBulkSendList
        | BulkSendV2CRUDPostBulkSendList
        | BulkSendV2CRUDPutBulkSendList
        | BulkSendV2SendPostBulkSendRequest
        | ConnectDeleteConnectConfig
        | ConnectHmacCreateConnectSecret
        | ConnectHmacDeleteConnectSecret
        | ConnectPostConnectConfiguration
        | ConnectPutConnectConfiguration
        | ConsumerDisclosurePutConsumerDisclosure
        | CustomFieldsDeleteCustomFields
        | CustomFieldsDeleteTemplateCustomFields
        | CustomFieldsPostCustomFields
        | CustomFieldsPostTemplateCustomFields
        | CustomFieldsPutCustomFields
        | CustomFieldsPutTemplateCustomFields
        | DocumentsDeleteDocuments
        | DocumentsDeleteTemplateDocuments
        | DocumentsPutDocument
        | DocumentsPutDocuments
        | DocumentsPutTemplateDocument
        | DocumentsPutTemplateDocuments
        | EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition
        | EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition
        | EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition
        | EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition
        | EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition
        | EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition
        | EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition
        | EnvelopesPostEnvelopes
        | EnvelopesPutEnvelope
        | FoldersPutFolderById
        | GroupsDeleteGroupUsers
        | GroupsDeleteGroups
        | GroupsPostGroups
        | GroupsPutGroupUsers
        | GroupsPutGroups
        | NotificationDefaultsPutNotificationDefaults
        | NotificationPutEnvelopesEnvelopeIdNotification
        | PermissionProfilesDeletePermissionProfiles
        | PermissionProfilesPostPermissionProfiles
        | PermissionProfilesPutPermissionProfiles
        | RecipientsDeleteRecipient
        | RecipientsDeleteRecipientTabs
        | RecipientsDeleteRecipients
        | RecipientsDeleteTemplateRecipient
        | RecipientsDeleteTemplateRecipientTabs
        | RecipientsDeleteTemplateRecipients
        | RecipientsPostRecipientTabs
        | RecipientsPostRecipients
        | RecipientsPostTemplateRecipientTabs
        | RecipientsPostTemplateRecipients
        | RecipientsPutRecipientDocumentVisibility
        | RecipientsPutRecipientTabs
        | RecipientsPutRecipients
        | RecipientsPutRecipientsDocumentVisibility
        | RecipientsPutTemplateRecipientTabs
        | RecipientsPutTemplateRecipients
        | SettingsPutSettings
        | SigningGroupsDeleteSigningGroupUsers
        | SigningGroupsDeleteSigningGroups
        | SigningGroupsPostSigningGroups
        | SigningGroupsPutSigningGroup
        | SigningGroupsPutSigningGroupUsers
        | SigningGroupsPutSigningGroups
        | TabSettingsPutSettings
        | TemplatesPostTemplates
        | TemplatesPutTemplate
        | UserAuthorizationCreateUserAuthorization
        | UserAuthorizationDeleteUserAuthorization
        | UserAuthorizationUpdateUserAuthorization
        | UserAuthorizationsDeleteUserAuthorizations
        | UserAuthorizationsPostUserAuthorizations
        | UserPutUser
        | UsersDeleteUsers
        | UsersPostUsers
        | UsersPutUsers
        | ViewsPostAccountConsoleView
        | ViewsPostEnvelopeCorrectView
        | ViewsPostEnvelopeEditView
        | ViewsPostEnvelopeRecipientView
        | ViewsPostEnvelopeSenderView => true,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Operation::*;
    #[test]
    fn classified_operations() {
        let names = include_str!("../../../api/operations.yaml")
            .lines()
            .filter_map(|l| l.strip_prefix("- operationId: "))
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(
            names,
            crate::ROUTES
                .iter()
                .map(|(_, _, op)| {
                    let _ = writes(*op);
                    op.operation_id()
                })
                .collect()
        );
    }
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
        for op in [DocumentsPutTemplateDocuments, DocumentsPutTemplateDocument] {
            assert!(!Check::rest(op).allows(no_send));
            assert!(!Check::rest(op).allows(no_upload));
        }
    }
}
