//! The REST routes (spec §6): one row per operation of
//! `api/esignature.yaml` in [`ROUTES`], and the router built from it alone.
//! Every route sits behind [`require_rest_host`] (D-0132); every handler
//! takes [`Caller`](crate::guard::Caller), so the bearer check, the account
//! guard and the `signature` scope run on each one.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::extract::DefaultBodyLimit;
use axum::http::Method;
use axum::middleware;
use axum::routing::{MethodRouter, any, delete, get, post, put};

use crate::account;
use crate::account_fields;
use crate::account_settings;
use crate::audit;
use crate::connect;
use crate::custom_fields;
use crate::disclosure;
use crate::documents;
use crate::envelopes;
use crate::error::ApiError;
use crate::folders;
use crate::host::require_rest_host;
use crate::list;
use crate::pages;
use crate::password_rules;
use crate::recipients;
use crate::state::ApiState;
use crate::tabs;
use crate::views;

/// The prefix of every row of [`ROUTES`].
pub const ACCOUNT_PREFIX: &str = "/restapi/v2.1/accounts/{accountId}";

/// The largest body, in bytes, of an operation that takes no document: an
/// update, a list by IDs, a view, and the operations on recipients, custom fields and
/// the documents to delete (1 MiB). The limit that makes room for documents
/// would only let a caller make the server hold that much for nothing. It is
/// ample for what they read: a subject, a blurb and a reason, 1000 envelope
/// IDs (about 40 KB), or a list of recipients or fields.
const SMALL_BODY_LIMIT: usize = 1 << 20;

/// The largest body, in bytes, of `POST`, `PUT` and `DELETE
/// …/recipients/{recipientId}/tabs` (8 MiB, capped by `api.body_limit()`;
/// Plan 1.4b reading 10): up to 1000 tab items, each with its anchor,
/// label, value and list items, do not fit in [`SMALL_BODY_LIMIT`]. Every
/// other route keeps its limit.
pub const TABS_BODY_LIMIT: usize = 8 << 20;

/// Documented paths of operations signxline doesn't have (D-0171) that
/// `/connect/{connectId}` would match.
const NOT_OFFERED: [&str; 3] = ["/connect/failures", "/connect/logs", "/connect/oauth"];

/// One operation of the contract, named after its `operationId` without
/// the `_`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operation {
    BulkSendV2BatchGetBulkSendBatches,
    BulkSendV2BatchGetBulkSendBatchStatus,
    BulkSendV2BatchPutBulkSendBatchStatus,
    BulkSendV2BatchPutBulkSendBatchAction,
    BulkSendV2EnvelopesGetBulkSendBatchEnvelopes,
    BulkSendV2CRUDGetBulkSendLists,
    BulkSendV2CRUDPostBulkSendList,
    BulkSendV2CRUDGetBulkSendList,
    BulkSendV2CRUDPutBulkSendList,
    BulkSendV2CRUDDeleteBulkSendList,
    BulkSendV2SendPostBulkSendRequest,
    BulkSendV2TestPostBulkSendTestRequest,
    NotificationGetEnvelopesEnvelopeIdNotification,
    NotificationPutEnvelopesEnvelopeIdNotification,
    RecipientsGetRecipientDocumentVisibility,
    RecipientsPutRecipientDocumentVisibility,
    RecipientsPutRecipientsDocumentVisibility,
    EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition,
    EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition,
    EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition,
    EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition,
    EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition,
    EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition,
    EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition,
    EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition,
    EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition,
    EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition,
    EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition,
    EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition,
    EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition,
    NotificationDefaultsGetNotificationDefaults,
    NotificationDefaultsPutNotificationDefaults,

    AccountsGetAccount,
    ConsumerDisclosureGetConsumerDisclosure,
    ConsumerDisclosureGetConsumerDisclosureLangCode,
    ConsumerDisclosurePutConsumerDisclosure,
    EnvelopesGetEnvelopes,
    EnvelopesPostEnvelopes,
    EnvelopesPutStatus,
    EnvelopesGetEnvelope,
    EnvelopesPutEnvelope,
    AuditEventsGetAuditEvents,
    CustomFieldsDeleteCustomFields,
    CustomFieldsGetCustomFields,
    CustomFieldsPostCustomFields,
    CustomFieldsPutCustomFields,
    DocumentsDeleteDocuments,
    DocumentsGetDocuments,
    DocumentsPutDocuments,
    DocumentsGetDocument,
    DocumentsPutDocument,
    ResponsiveHtmlGetEnvelopeHtmlDefinitions,
    ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions,
    ResponsiveHtmlPostResponsiveHtmlPreview,
    ResponsiveHtmlPostDocumentResponsiveHtmlPreview,
    RecipientsDeleteRecipients,
    RecipientsGetRecipients,
    RecipientsPostRecipients,
    RecipientsPutRecipients,
    RecipientsDeleteRecipient,
    ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId,
    ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode,
    ViewsPostEnvelopeRecipientView,
    ViewsPostEnvelopeSenderView,
    ViewsPostEnvelopeEditView,
    ViewsPostEnvelopeCorrectView,
    ViewsPostAccountConsoleView,
    FoldersGetFolders,
    FoldersGetFolderItems,
    FoldersPutFolderById,
    RecipientsGetRecipientTabs,
    RecipientsPostRecipientTabs,
    RecipientsPutRecipientTabs,
    RecipientsDeleteRecipientTabs,
    TabsGetDocumentTabs,
    PagesGetPageImages,
    PagesGetPageImage,
    FormDataGetFormData,
    ConnectGetConnectConfigs,
    ConnectPostConnectConfiguration,
    ConnectPutConnectConfiguration,
    ConnectGetConnectConfig,
    ConnectDeleteConnectConfig,
    ConnectHmacGetConnectSecret,
    ConnectHmacCreateConnectSecret,
    ConnectHmacDeleteConnectSecret,

    TemplatesPostTemplates,
    TemplatesGetTemplates,
    TemplatesGetTemplate,
    TemplatesPutTemplate,
    DocumentsGetTemplateDocuments,
    DocumentsPutTemplateDocuments,
    DocumentsDeleteTemplateDocuments,
    DocumentsGetTemplateDocument,
    DocumentsPutTemplateDocument,
    RecipientsGetTemplateRecipients,
    RecipientsPostTemplateRecipients,
    RecipientsPutTemplateRecipients,
    RecipientsDeleteTemplateRecipients,
    RecipientsDeleteTemplateRecipient,
    RecipientsGetTemplateRecipientTabs,
    RecipientsPostTemplateRecipientTabs,
    RecipientsPutTemplateRecipientTabs,
    RecipientsDeleteTemplateRecipientTabs,
    TabsGetTemplateDocumentTabs,
    CustomFieldsGetTemplateCustomFields,
    CustomFieldsPostTemplateCustomFields,
    CustomFieldsPutTemplateCustomFields,
    CustomFieldsDeleteTemplateCustomFields,
    PagesGetTemplatePageImages,
    PagesGetTemplatePageImage,
    SettingsGetSettings,
    SettingsPutSettings,
    AccountPasswordRulesGetAccountPasswordRules,
    AccountPasswordRulesPutAccountPasswordRules,
    TabSettingsGetTabSettings,
    UserAuthorizationCreateUserAuthorization,
    UserAuthorizationGetUserAuthorization,
    UserAuthorizationUpdateUserAuthorization,
    UserAuthorizationDeleteUserAuthorization,
    UserAuthorizationsGetPrincipalUserAuthorizations,
    UserAuthorizationsPostUserAuthorizations,
    UserAuthorizationsDeleteUserAuthorizations,
    UserAgentAuthorizationsGetAgentUserAuthorizations,
    UsersGetUsers,
    UsersPostUsers,
    UsersPutUsers,
    UsersDeleteUsers,
    UserGetUser,
    UserPutUser,
    BrandsGetBrands,
    BrandsPostBrands,
    BrandsDeleteBrands,
    BrandGetBrand,
    BrandPutBrand,
    BrandDeleteBrand,
    BrandExportGetBrandExportFile,
    BrandLogoGetBrandLogo,
    BrandLogoPutBrandLogo,
    BrandLogoDeleteBrandLogo,
    BrandResourcesGetBrandResourcesList,
    BrandResourcesGetBrandResources,
    BrandResourcesPutBrandResources,
    BrandsGetGroupBrands,
    BrandsPutGroupBrands,
    BrandsDeleteGroupBrands,
    AccountIdentityVerificationGetAccountIdentityVerification,
    SigningGroupsGetSigningGroups,
    SigningGroupsPutSigningGroups,
    SigningGroupsPostSigningGroups,
    SigningGroupsDeleteSigningGroups,
    SigningGroupsGetSigningGroup,
    SigningGroupsPutSigningGroup,
    SigningGroupsGetSigningGroupUsers,
    SigningGroupsPutSigningGroupUsers,
    SigningGroupsDeleteSigningGroupUsers,
    GroupsGetGroups,
    GroupsPostGroups,
    GroupsPutGroups,
    GroupsDeleteGroups,
    GroupsGetGroupUsers,
    GroupsPutGroupUsers,
    GroupsDeleteGroupUsers,
    PermissionProfilesGetPermissionProfiles,
    PermissionProfilesPostPermissionProfiles,
    PermissionProfilesGetPermissionProfile,
    PermissionProfilesPutPermissionProfiles,
    PermissionProfilesDeletePermissionProfiles,
    TabSettingsPutSettings,
    AccountCustomFieldsGetAccountCustomFields,
    AccountCustomFieldsPostAccountCustomFields,
    AccountCustomFieldsPutAccountCustomFields,
    AccountCustomFieldsDeleteAccountCustomFields,
}

impl Operation {
    /// The contract's `operationId`.
    pub fn operation_id(self) -> &'static str {
        match self {
            Operation::BulkSendV2BatchGetBulkSendBatches => "BulkSendV2Batch_GetBulkSendBatches",
            Operation::BulkSendV2BatchGetBulkSendBatchStatus => {
                "BulkSendV2Batch_GetBulkSendBatchStatus"
            }
            Operation::BulkSendV2BatchPutBulkSendBatchStatus => {
                "BulkSendV2Batch_PutBulkSendBatchStatus"
            }
            Operation::BulkSendV2BatchPutBulkSendBatchAction => {
                "BulkSendV2Batch_PutBulkSendBatchAction"
            }
            Operation::BulkSendV2EnvelopesGetBulkSendBatchEnvelopes => {
                "BulkSendV2Envelopes_GetBulkSendBatchEnvelopes"
            }
            Operation::BulkSendV2CRUDGetBulkSendLists => "BulkSendV2CRUD_GetBulkSendLists",
            Operation::BulkSendV2CRUDPostBulkSendList => "BulkSendV2CRUD_PostBulkSendList",
            Operation::BulkSendV2CRUDGetBulkSendList => "BulkSendV2CRUD_GetBulkSendList",
            Operation::BulkSendV2CRUDPutBulkSendList => "BulkSendV2CRUD_PutBulkSendList",
            Operation::BulkSendV2CRUDDeleteBulkSendList => "BulkSendV2CRUD_DeleteBulkSendList",
            Operation::BulkSendV2SendPostBulkSendRequest => "BulkSendV2Send_PostBulkSendRequest",
            Operation::BulkSendV2TestPostBulkSendTestRequest => {
                "BulkSendV2Test_PostBulkSendTestRequest"
            }
            Operation::NotificationGetEnvelopesEnvelopeIdNotification => {
                "Notification_GetEnvelopesEnvelopeIdNotification"
            }
            Operation::NotificationPutEnvelopesEnvelopeIdNotification => {
                "Notification_PutEnvelopesEnvelopeIdNotification"
            }
            Operation::RecipientsGetRecipientDocumentVisibility => {
                "Recipients_GetRecipientDocumentVisibility"
            }
            Operation::RecipientsPutRecipientDocumentVisibility => {
                "Recipients_PutRecipientDocumentVisibility"
            }
            Operation::RecipientsPutRecipientsDocumentVisibility => {
                "Recipients_PutRecipientsDocumentVisibility"
            }
            Operation::EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition => {
                "EnvelopeWorkflowDefinitionV2_GetEnvelopeWorkflowDefinition"
            }
            Operation::EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition => {
                "EnvelopeWorkflowDefinitionV2_PutEnvelopeWorkflowDefinition"
            }
            Operation::EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition => {
                "EnvelopeWorkflowDefinitionV2_DeleteEnvelopeWorkflowDefinition"
            }
            Operation::EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition => {
                "EnvelopeWorkflowScheduledSending_GetEnvelopeScheduledSendingDefinition"
            }
            Operation::EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition => {
                "EnvelopeWorkflowScheduledSending_PutEnvelopeScheduledSendingDefinition"
            }
            Operation::EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition => {
                "EnvelopeWorkflowScheduledSending_DeleteEnvelopeScheduledSendingDefinition"
            }
            Operation::EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition => {
                "EnvelopeWorkflowStep_PostEnvelopeWorkflowStepDefinition"
            }
            Operation::EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition => {
                "EnvelopeWorkflowStep_GetEnvelopeWorkflowStepDefinition"
            }
            Operation::EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition => {
                "EnvelopeWorkflowStep_PutEnvelopeWorkflowStepDefinition"
            }
            Operation::EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition => {
                "EnvelopeWorkflowStep_DeleteEnvelopeWorkflowStepDefinition"
            }
            Operation::EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition => {
                "EnvelopeWorkflowDelayedRouting_GetEnvelopeDelayedRoutingDefinition"
            }
            Operation::EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition => {
                "EnvelopeWorkflowDelayedRouting_PutEnvelopeDelayedRoutingDefinition"
            }
            Operation::EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition => {
                "EnvelopeWorkflowDelayedRouting_DeleteEnvelopeDelayedRoutingDefinition"
            }
            Operation::NotificationDefaultsGetNotificationDefaults => {
                "NotificationDefaults_GetNotificationDefaults"
            }
            Operation::NotificationDefaultsPutNotificationDefaults => {
                "NotificationDefaults_PutNotificationDefaults"
            }

            Operation::AccountsGetAccount => "Accounts_GetAccount",
            Operation::ConsumerDisclosureGetConsumerDisclosure => {
                "ConsumerDisclosure_GetConsumerDisclosure"
            }
            Operation::ConsumerDisclosureGetConsumerDisclosureLangCode => {
                "ConsumerDisclosure_GetConsumerDisclosureLangCode"
            }
            Operation::ConsumerDisclosurePutConsumerDisclosure => {
                "ConsumerDisclosure_PutConsumerDisclosure"
            }
            Operation::EnvelopesGetEnvelopes => "Envelopes_GetEnvelopes",
            Operation::EnvelopesPostEnvelopes => "Envelopes_PostEnvelopes",
            Operation::EnvelopesPutStatus => "Envelopes_PutStatus",
            Operation::EnvelopesGetEnvelope => "Envelopes_GetEnvelope",
            Operation::EnvelopesPutEnvelope => "Envelopes_PutEnvelope",
            Operation::AuditEventsGetAuditEvents => "AuditEvents_GetAuditEvents",
            Operation::CustomFieldsDeleteCustomFields => "CustomFields_DeleteCustomFields",
            Operation::CustomFieldsGetCustomFields => "CustomFields_GetCustomFields",
            Operation::CustomFieldsPostCustomFields => "CustomFields_PostCustomFields",
            Operation::CustomFieldsPutCustomFields => "CustomFields_PutCustomFields",
            Operation::DocumentsDeleteDocuments => "Documents_DeleteDocuments",
            Operation::DocumentsGetDocuments => "Documents_GetDocuments",
            Operation::DocumentsPutDocuments => "Documents_PutDocuments",
            Operation::DocumentsGetDocument => "Documents_GetDocument",
            Operation::DocumentsPutDocument => "Documents_PutDocument",
            Operation::ResponsiveHtmlGetEnvelopeHtmlDefinitions => {
                "ResponsiveHtml_GetEnvelopeHtmlDefinitions"
            }
            Operation::ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions => {
                "ResponsiveHtml_GetEnvelopeDocumentHtmlDefinitions"
            }
            Operation::ResponsiveHtmlPostResponsiveHtmlPreview => {
                "ResponsiveHtml_PostResponsiveHtmlPreview"
            }
            Operation::ResponsiveHtmlPostDocumentResponsiveHtmlPreview => {
                "ResponsiveHtml_PostDocumentResponsiveHtmlPreview"
            }
            Operation::RecipientsDeleteRecipients => "Recipients_DeleteRecipients",
            Operation::RecipientsGetRecipients => "Recipients_GetRecipients",
            Operation::RecipientsPostRecipients => "Recipients_PostRecipients",
            Operation::RecipientsPutRecipients => "Recipients_PutRecipients",
            Operation::RecipientsDeleteRecipient => "Recipients_DeleteRecipient",
            Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId => {
                "ConsumerDisclosure_GetConsumerDisclosureEnvelopeIdRecipientId"
            }
            Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode => {
                "ConsumerDisclosure_GetConsumerDisclosureEnvelopeIdRecipientIdLangCode"
            }
            Operation::ViewsPostEnvelopeRecipientView => "Views_PostEnvelopeRecipientView",
            Operation::ViewsPostEnvelopeSenderView => "Views_PostEnvelopeSenderView",
            Operation::ViewsPostEnvelopeEditView => "Views_PostEnvelopeEditView",
            Operation::ViewsPostEnvelopeCorrectView => "Views_PostEnvelopeCorrectView",
            Operation::ViewsPostAccountConsoleView => "Views_PostAccountConsoleView",
            Operation::FoldersGetFolders => "Folders_GetFolders",
            Operation::FoldersGetFolderItems => "Folders_GetFolderItems",
            Operation::FoldersPutFolderById => "Folders_PutFolderById",
            Operation::RecipientsGetRecipientTabs => "Recipients_GetRecipientTabs",
            Operation::RecipientsPostRecipientTabs => "Recipients_PostRecipientTabs",
            Operation::RecipientsPutRecipientTabs => "Recipients_PutRecipientTabs",
            Operation::RecipientsDeleteRecipientTabs => "Recipients_DeleteRecipientTabs",
            Operation::TabsGetDocumentTabs => "Tabs_GetDocumentTabs",
            Operation::PagesGetPageImages => "Pages_GetPageImages",
            Operation::PagesGetPageImage => "Pages_GetPageImage",
            Operation::FormDataGetFormData => "FormData_GetFormData",
            Operation::ConnectGetConnectConfigs => "Connect_GetConnectConfigs",
            Operation::ConnectPostConnectConfiguration => "Connect_PostConnectConfiguration",
            Operation::ConnectPutConnectConfiguration => "Connect_PutConnectConfiguration",
            Operation::ConnectGetConnectConfig => "Connect_GetConnectConfig",
            Operation::ConnectDeleteConnectConfig => "Connect_DeleteConnectConfig",
            Operation::ConnectHmacGetConnectSecret => "ConnectHMAC_GetConnectSecret",
            Operation::ConnectHmacCreateConnectSecret => "ConnectHMAC_CreateConnectSecret",
            Operation::ConnectHmacDeleteConnectSecret => "ConnectHMAC_DeleteConnectSecret",
            Operation::TemplatesPostTemplates => "Templates_PostTemplates",
            Operation::TemplatesGetTemplates => "Templates_GetTemplates",
            Operation::TemplatesGetTemplate => "Templates_GetTemplate",
            Operation::TemplatesPutTemplate => "Templates_PutTemplate",
            Operation::DocumentsGetTemplateDocuments => "Documents_GetTemplateDocuments",
            Operation::DocumentsPutTemplateDocuments => "Documents_PutTemplateDocuments",
            Operation::DocumentsDeleteTemplateDocuments => "Documents_DeleteTemplateDocuments",
            Operation::DocumentsGetTemplateDocument => "Documents_GetTemplateDocument",
            Operation::DocumentsPutTemplateDocument => "Documents_PutTemplateDocument",
            Operation::RecipientsGetTemplateRecipients => "Recipients_GetTemplateRecipients",
            Operation::RecipientsPostTemplateRecipients => "Recipients_PostTemplateRecipients",
            Operation::RecipientsPutTemplateRecipients => "Recipients_PutTemplateRecipients",
            Operation::RecipientsDeleteTemplateRecipients => "Recipients_DeleteTemplateRecipients",
            Operation::RecipientsDeleteTemplateRecipient => "Recipients_DeleteTemplateRecipient",
            Operation::RecipientsGetTemplateRecipientTabs => "Recipients_GetTemplateRecipientTabs",
            Operation::RecipientsPostTemplateRecipientTabs => {
                "Recipients_PostTemplateRecipientTabs"
            }
            Operation::RecipientsPutTemplateRecipientTabs => "Recipients_PutTemplateRecipientTabs",
            Operation::RecipientsDeleteTemplateRecipientTabs => {
                "Recipients_DeleteTemplateRecipientTabs"
            }
            Operation::TabsGetTemplateDocumentTabs => "Tabs_GetTemplateDocumentTabs",
            Operation::CustomFieldsGetTemplateCustomFields => {
                "CustomFields_GetTemplateCustomFields"
            }
            Operation::CustomFieldsPostTemplateCustomFields => {
                "CustomFields_PostTemplateCustomFields"
            }
            Operation::CustomFieldsPutTemplateCustomFields => {
                "CustomFields_PutTemplateCustomFields"
            }
            Operation::CustomFieldsDeleteTemplateCustomFields => {
                "CustomFields_DeleteTemplateCustomFields"
            }
            Operation::PagesGetTemplatePageImages => "Pages_GetTemplatePageImages",
            Operation::PagesGetTemplatePageImage => "Pages_GetTemplatePageImage",
            Operation::SettingsGetSettings => "Settings_GetSettings",
            Operation::SettingsPutSettings => "Settings_PutSettings",
            Operation::AccountPasswordRulesGetAccountPasswordRules => {
                "AccountPasswordRules_GetAccountPasswordRules"
            }
            Operation::AccountPasswordRulesPutAccountPasswordRules => {
                "AccountPasswordRules_PutAccountPasswordRules"
            }
            Operation::TabSettingsGetTabSettings => "TabSettings_GetTabSettings",
            Operation::UserAuthorizationCreateUserAuthorization => {
                "UserAuthorization_CreateUserAuthorization"
            }
            Operation::UserAuthorizationGetUserAuthorization => {
                "UserAuthorization_GetUserAuthorization"
            }
            Operation::UserAuthorizationUpdateUserAuthorization => {
                "UserAuthorization_UpdateUserAuthorization"
            }
            Operation::UserAuthorizationDeleteUserAuthorization => {
                "UserAuthorization_DeleteUserAuthorization"
            }
            Operation::UserAuthorizationsGetPrincipalUserAuthorizations => {
                "UserAuthorizations_GetPrincipalUserAuthorizations"
            }
            Operation::UserAuthorizationsPostUserAuthorizations => {
                "UserAuthorizations_PostUserAuthorizations"
            }
            Operation::UserAuthorizationsDeleteUserAuthorizations => {
                "UserAuthorizations_DeleteUserAuthorizations"
            }
            Operation::UserAgentAuthorizationsGetAgentUserAuthorizations => {
                "UserAgentAuthorizations_GetAgentUserAuthorizations"
            }
            Operation::UsersGetUsers => "Users_GetUsers",
            Operation::UsersPostUsers => "Users_PostUsers",
            Operation::UsersPutUsers => "Users_PutUsers",
            Operation::UsersDeleteUsers => "Users_DeleteUsers",
            Operation::UserGetUser => "User_GetUser",
            Operation::UserPutUser => "User_PutUser",
            Operation::BrandsGetBrands => "Brands_GetBrands",
            Operation::BrandsPostBrands => "Brands_PostBrands",
            Operation::BrandsDeleteBrands => "Brands_DeleteBrands",
            Operation::BrandGetBrand => "Brand_GetBrand",
            Operation::BrandPutBrand => "Brand_PutBrand",
            Operation::BrandDeleteBrand => "Brand_DeleteBrand",
            Operation::BrandExportGetBrandExportFile => "BrandExport_GetBrandExportFile",
            Operation::BrandLogoGetBrandLogo => "BrandLogo_GetBrandLogo",
            Operation::BrandLogoPutBrandLogo => "BrandLogo_PutBrandLogo",
            Operation::BrandLogoDeleteBrandLogo => "BrandLogo_DeleteBrandLogo",
            Operation::BrandResourcesGetBrandResourcesList => {
                "BrandResources_GetBrandResourcesList"
            }
            Operation::BrandResourcesGetBrandResources => "BrandResources_GetBrandResources",
            Operation::BrandResourcesPutBrandResources => "BrandResources_PutBrandResources",
            Operation::BrandsGetGroupBrands => "Brands_GetGroupBrands",
            Operation::BrandsPutGroupBrands => "Brands_PutGroupBrands",
            Operation::BrandsDeleteGroupBrands => "Brands_DeleteGroupBrands",
            Operation::AccountIdentityVerificationGetAccountIdentityVerification => {
                "AccountIdentityVerification_GetAccountIdentityVerification"
            }
            Operation::SigningGroupsGetSigningGroups => "SigningGroups_GetSigningGroups",
            Operation::SigningGroupsPutSigningGroups => "SigningGroups_PutSigningGroups",
            Operation::SigningGroupsPostSigningGroups => "SigningGroups_PostSigningGroups",
            Operation::SigningGroupsDeleteSigningGroups => "SigningGroups_DeleteSigningGroups",
            Operation::SigningGroupsGetSigningGroup => "SigningGroups_GetSigningGroup",
            Operation::SigningGroupsPutSigningGroup => "SigningGroups_PutSigningGroup",
            Operation::SigningGroupsGetSigningGroupUsers => "SigningGroups_GetSigningGroupUsers",
            Operation::SigningGroupsPutSigningGroupUsers => "SigningGroups_PutSigningGroupUsers",
            Operation::SigningGroupsDeleteSigningGroupUsers => {
                "SigningGroups_DeleteSigningGroupUsers"
            }
            Operation::GroupsGetGroups => "Groups_GetGroups",
            Operation::GroupsPostGroups => "Groups_PostGroups",
            Operation::GroupsPutGroups => "Groups_PutGroups",
            Operation::GroupsDeleteGroups => "Groups_DeleteGroups",
            Operation::GroupsGetGroupUsers => "Groups_GetGroupUsers",
            Operation::GroupsPutGroupUsers => "Groups_PutGroupUsers",
            Operation::GroupsDeleteGroupUsers => "Groups_DeleteGroupUsers",
            Operation::PermissionProfilesGetPermissionProfiles => {
                "PermissionProfiles_GetPermissionProfiles"
            }
            Operation::PermissionProfilesPostPermissionProfiles => {
                "PermissionProfiles_PostPermissionProfiles"
            }
            Operation::PermissionProfilesGetPermissionProfile => {
                "PermissionProfiles_GetPermissionProfile"
            }
            Operation::PermissionProfilesPutPermissionProfiles => {
                "PermissionProfiles_PutPermissionProfiles"
            }
            Operation::PermissionProfilesDeletePermissionProfiles => {
                "PermissionProfiles_DeletePermissionProfiles"
            }
            Operation::TabSettingsPutSettings => "TabSettings_PutSettings",
            Operation::AccountCustomFieldsGetAccountCustomFields => {
                "AccountCustomFields_GetAccountCustomFields"
            }
            Operation::AccountCustomFieldsPostAccountCustomFields => {
                "AccountCustomFields_PostAccountCustomFields"
            }
            Operation::AccountCustomFieldsPutAccountCustomFields => {
                "AccountCustomFields_PutAccountCustomFields"
            }
            Operation::AccountCustomFieldsDeleteAccountCustomFields => {
                "AccountCustomFields_DeleteAccountCustomFields"
            }
        }
    }
}

/// Every operation: its method, its axum path under [`ACCOUNT_PREFIX`]
/// (`""` for the account itself) and the operation. The test
/// `routes_match_contract` holds it to `api/esignature.yaml`.
pub const ROUTES: &[(Method, &str, Operation)] = &[
    (
        Method::GET,
        "/bulk_send_batch",
        Operation::BulkSendV2BatchGetBulkSendBatches,
    ),
    (
        Method::GET,
        "/bulk_send_batch/{bulkSendBatchId}",
        Operation::BulkSendV2BatchGetBulkSendBatchStatus,
    ),
    (
        Method::PUT,
        "/bulk_send_batch/{bulkSendBatchId}",
        Operation::BulkSendV2BatchPutBulkSendBatchStatus,
    ),
    (
        Method::PUT,
        "/bulk_send_batch/{bulkSendBatchId}/{bulkAction}",
        Operation::BulkSendV2BatchPutBulkSendBatchAction,
    ),
    (
        Method::GET,
        "/bulk_send_batch/{bulkSendBatchId}/envelopes",
        Operation::BulkSendV2EnvelopesGetBulkSendBatchEnvelopes,
    ),
    (
        Method::GET,
        "/bulk_send_lists",
        Operation::BulkSendV2CRUDGetBulkSendLists,
    ),
    (
        Method::POST,
        "/bulk_send_lists",
        Operation::BulkSendV2CRUDPostBulkSendList,
    ),
    (
        Method::GET,
        "/bulk_send_lists/{bulkSendListId}",
        Operation::BulkSendV2CRUDGetBulkSendList,
    ),
    (
        Method::PUT,
        "/bulk_send_lists/{bulkSendListId}",
        Operation::BulkSendV2CRUDPutBulkSendList,
    ),
    (
        Method::DELETE,
        "/bulk_send_lists/{bulkSendListId}",
        Operation::BulkSendV2CRUDDeleteBulkSendList,
    ),
    (
        Method::POST,
        "/bulk_send_lists/{bulkSendListId}/send",
        Operation::BulkSendV2SendPostBulkSendRequest,
    ),
    (
        Method::POST,
        "/bulk_send_lists/{bulkSendListId}/test",
        Operation::BulkSendV2TestPostBulkSendTestRequest,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/notification",
        Operation::NotificationGetEnvelopesEnvelopeIdNotification,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/notification",
        Operation::NotificationPutEnvelopesEnvelopeIdNotification,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/recipients/{recipientId}/document_visibility",
        Operation::RecipientsGetRecipientDocumentVisibility,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/recipients/{recipientId}/document_visibility",
        Operation::RecipientsPutRecipientDocumentVisibility,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/recipients/document_visibility",
        Operation::RecipientsPutRecipientsDocumentVisibility,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/workflow",
        Operation::EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/workflow",
        Operation::EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/workflow",
        Operation::EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/workflow/scheduledSending",
        Operation::EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/workflow/scheduledSending",
        Operation::EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/workflow/scheduledSending",
        Operation::EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/workflow/steps",
        Operation::EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/workflow/steps/{workflowStepId}",
        Operation::EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/workflow/steps/{workflowStepId}",
        Operation::EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/workflow/steps/{workflowStepId}",
        Operation::EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/workflow/steps/{workflowStepId}/delayedRouting",
        Operation::EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/workflow/steps/{workflowStepId}/delayedRouting",
        Operation::EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/workflow/steps/{workflowStepId}/delayedRouting",
        Operation::EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition,
    ),
    (
        Method::GET,
        "/settings/notification_defaults",
        Operation::NotificationDefaultsGetNotificationDefaults,
    ),
    (
        Method::PUT,
        "/settings/notification_defaults",
        Operation::NotificationDefaultsPutNotificationDefaults,
    ),
    (Method::GET, "", Operation::AccountsGetAccount),
    (
        Method::GET,
        "/consumer_disclosure",
        Operation::ConsumerDisclosureGetConsumerDisclosure,
    ),
    (
        Method::GET,
        "/consumer_disclosure/{langCode}",
        Operation::ConsumerDisclosureGetConsumerDisclosureLangCode,
    ),
    (
        Method::PUT,
        "/consumer_disclosure/{langCode}",
        Operation::ConsumerDisclosurePutConsumerDisclosure,
    ),
    (Method::GET, "/envelopes", Operation::EnvelopesGetEnvelopes),
    (
        Method::POST,
        "/envelopes",
        Operation::EnvelopesPostEnvelopes,
    ),
    (
        Method::PUT,
        "/envelopes/status",
        Operation::EnvelopesPutStatus,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}",
        Operation::EnvelopesGetEnvelope,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}",
        Operation::EnvelopesPutEnvelope,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/audit_events",
        Operation::AuditEventsGetAuditEvents,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/custom_fields",
        Operation::CustomFieldsDeleteCustomFields,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/custom_fields",
        Operation::CustomFieldsGetCustomFields,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/custom_fields",
        Operation::CustomFieldsPostCustomFields,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/custom_fields",
        Operation::CustomFieldsPutCustomFields,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/documents",
        Operation::DocumentsDeleteDocuments,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/documents",
        Operation::DocumentsGetDocuments,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/documents",
        Operation::DocumentsPutDocuments,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/documents/{documentId}",
        Operation::DocumentsGetDocument,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/documents/{documentId}",
        Operation::DocumentsPutDocument,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/html_definitions",
        Operation::ResponsiveHtmlGetEnvelopeHtmlDefinitions,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/documents/{documentId}/html_definitions",
        Operation::ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/responsive_html_preview",
        Operation::ResponsiveHtmlPostResponsiveHtmlPreview,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/documents/{documentId}/responsive_html_preview",
        Operation::ResponsiveHtmlPostDocumentResponsiveHtmlPreview,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/recipients",
        Operation::RecipientsDeleteRecipients,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/recipients",
        Operation::RecipientsGetRecipients,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/recipients",
        Operation::RecipientsPostRecipients,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/recipients",
        Operation::RecipientsPutRecipients,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/recipients/{recipientId}",
        Operation::RecipientsDeleteRecipient,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/recipients/{recipientId}/consumer_disclosure",
        Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/recipients/{recipientId}/consumer_disclosure/{langCode}",
        Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/views/recipient",
        Operation::ViewsPostEnvelopeRecipientView,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/views/sender",
        Operation::ViewsPostEnvelopeSenderView,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/views/edit",
        Operation::ViewsPostEnvelopeEditView,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/views/correct",
        Operation::ViewsPostEnvelopeCorrectView,
    ),
    (
        Method::POST,
        "/views/console",
        Operation::ViewsPostAccountConsoleView,
    ),
    (Method::GET, "/folders", Operation::FoldersGetFolders),
    (
        Method::GET,
        "/folders/{folderId}",
        Operation::FoldersGetFolderItems,
    ),
    (
        Method::PUT,
        "/folders/{folderId}",
        Operation::FoldersPutFolderById,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/recipients/{recipientId}/tabs",
        Operation::RecipientsGetRecipientTabs,
    ),
    (
        Method::POST,
        "/envelopes/{envelopeId}/recipients/{recipientId}/tabs",
        Operation::RecipientsPostRecipientTabs,
    ),
    (
        Method::PUT,
        "/envelopes/{envelopeId}/recipients/{recipientId}/tabs",
        Operation::RecipientsPutRecipientTabs,
    ),
    (
        Method::DELETE,
        "/envelopes/{envelopeId}/recipients/{recipientId}/tabs",
        Operation::RecipientsDeleteRecipientTabs,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/documents/{documentId}/tabs",
        Operation::TabsGetDocumentTabs,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/documents/{documentId}/pages",
        Operation::PagesGetPageImages,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/documents/{documentId}/pages/{pageNumber}/page_image",
        Operation::PagesGetPageImage,
    ),
    (
        Method::GET,
        "/envelopes/{envelopeId}/form_data",
        Operation::FormDataGetFormData,
    ),
    (Method::GET, "/connect", Operation::ConnectGetConnectConfigs),
    (
        Method::POST,
        "/connect",
        Operation::ConnectPostConnectConfiguration,
    ),
    (
        Method::PUT,
        "/connect",
        Operation::ConnectPutConnectConfiguration,
    ),
    (
        Method::GET,
        "/connect/{connectId}",
        Operation::ConnectGetConnectConfig,
    ),
    (
        Method::DELETE,
        "/connect/{connectId}",
        Operation::ConnectDeleteConnectConfig,
    ),
    (
        Method::GET,
        "/connect/secret",
        Operation::ConnectHmacGetConnectSecret,
    ),
    (
        Method::POST,
        "/connect/secret",
        Operation::ConnectHmacCreateConnectSecret,
    ),
    (
        Method::DELETE,
        "/connect/secret/{keyId}",
        Operation::ConnectHmacDeleteConnectSecret,
    ),
    (
        Method::POST,
        "/templates",
        Operation::TemplatesPostTemplates,
    ),
    (Method::GET, "/templates", Operation::TemplatesGetTemplates),
    (
        Method::GET,
        "/templates/{templateId}",
        Operation::TemplatesGetTemplate,
    ),
    (
        Method::PUT,
        "/templates/{templateId}",
        Operation::TemplatesPutTemplate,
    ),
    (
        Method::GET,
        "/templates/{templateId}/documents",
        Operation::DocumentsGetTemplateDocuments,
    ),
    (
        Method::PUT,
        "/templates/{templateId}/documents",
        Operation::DocumentsPutTemplateDocuments,
    ),
    (
        Method::DELETE,
        "/templates/{templateId}/documents",
        Operation::DocumentsDeleteTemplateDocuments,
    ),
    (
        Method::GET,
        "/templates/{templateId}/documents/{documentId}",
        Operation::DocumentsGetTemplateDocument,
    ),
    (
        Method::PUT,
        "/templates/{templateId}/documents/{documentId}",
        Operation::DocumentsPutTemplateDocument,
    ),
    (
        Method::GET,
        "/templates/{templateId}/recipients",
        Operation::RecipientsGetTemplateRecipients,
    ),
    (
        Method::POST,
        "/templates/{templateId}/recipients",
        Operation::RecipientsPostTemplateRecipients,
    ),
    (
        Method::PUT,
        "/templates/{templateId}/recipients",
        Operation::RecipientsPutTemplateRecipients,
    ),
    (
        Method::DELETE,
        "/templates/{templateId}/recipients",
        Operation::RecipientsDeleteTemplateRecipients,
    ),
    (
        Method::DELETE,
        "/templates/{templateId}/recipients/{recipientId}",
        Operation::RecipientsDeleteTemplateRecipient,
    ),
    (
        Method::GET,
        "/templates/{templateId}/recipients/{recipientId}/tabs",
        Operation::RecipientsGetTemplateRecipientTabs,
    ),
    (
        Method::POST,
        "/templates/{templateId}/recipients/{recipientId}/tabs",
        Operation::RecipientsPostTemplateRecipientTabs,
    ),
    (
        Method::PUT,
        "/templates/{templateId}/recipients/{recipientId}/tabs",
        Operation::RecipientsPutTemplateRecipientTabs,
    ),
    (
        Method::DELETE,
        "/templates/{templateId}/recipients/{recipientId}/tabs",
        Operation::RecipientsDeleteTemplateRecipientTabs,
    ),
    (
        Method::GET,
        "/templates/{templateId}/documents/{documentId}/tabs",
        Operation::TabsGetTemplateDocumentTabs,
    ),
    (
        Method::GET,
        "/templates/{templateId}/custom_fields",
        Operation::CustomFieldsGetTemplateCustomFields,
    ),
    (
        Method::POST,
        "/templates/{templateId}/custom_fields",
        Operation::CustomFieldsPostTemplateCustomFields,
    ),
    (
        Method::PUT,
        "/templates/{templateId}/custom_fields",
        Operation::CustomFieldsPutTemplateCustomFields,
    ),
    (
        Method::DELETE,
        "/templates/{templateId}/custom_fields",
        Operation::CustomFieldsDeleteTemplateCustomFields,
    ),
    (
        Method::GET,
        "/templates/{templateId}/documents/{documentId}/pages",
        Operation::PagesGetTemplatePageImages,
    ),
    (
        Method::GET,
        "/templates/{templateId}/documents/{documentId}/pages/{pageNumber}/page_image",
        Operation::PagesGetTemplatePageImage,
    ),
    (Method::GET, "/settings", Operation::SettingsGetSettings),
    (Method::PUT, "/settings", Operation::SettingsPutSettings),
    (
        Method::GET,
        "/settings/password_rules",
        Operation::AccountPasswordRulesGetAccountPasswordRules,
    ),
    (
        Method::PUT,
        "/settings/password_rules",
        Operation::AccountPasswordRulesPutAccountPasswordRules,
    ),
    (
        Method::GET,
        "/settings/tabs",
        Operation::TabSettingsGetTabSettings,
    ),
    (
        Method::POST,
        "/users/{userId}/authorization",
        Operation::UserAuthorizationCreateUserAuthorization,
    ),
    (
        Method::GET,
        "/users/{userId}/authorization/{authorizationId}",
        Operation::UserAuthorizationGetUserAuthorization,
    ),
    (
        Method::PUT,
        "/users/{userId}/authorization/{authorizationId}",
        Operation::UserAuthorizationUpdateUserAuthorization,
    ),
    (
        Method::DELETE,
        "/users/{userId}/authorization/{authorizationId}",
        Operation::UserAuthorizationDeleteUserAuthorization,
    ),
    (
        Method::GET,
        "/users/{userId}/authorizations",
        Operation::UserAuthorizationsGetPrincipalUserAuthorizations,
    ),
    (
        Method::POST,
        "/users/{userId}/authorizations",
        Operation::UserAuthorizationsPostUserAuthorizations,
    ),
    (
        Method::DELETE,
        "/users/{userId}/authorizations",
        Operation::UserAuthorizationsDeleteUserAuthorizations,
    ),
    (
        Method::GET,
        "/users/{userId}/authorizations/agent",
        Operation::UserAgentAuthorizationsGetAgentUserAuthorizations,
    ),
    (Method::GET, "/users", Operation::UsersGetUsers),
    (Method::POST, "/users", Operation::UsersPostUsers),
    (Method::PUT, "/users", Operation::UsersPutUsers),
    (Method::DELETE, "/users", Operation::UsersDeleteUsers),
    (Method::GET, "/users/{userId}", Operation::UserGetUser),
    (Method::PUT, "/users/{userId}", Operation::UserPutUser),
    (Method::GET, "/brands", Operation::BrandsGetBrands),
    (Method::POST, "/brands", Operation::BrandsPostBrands),
    (Method::DELETE, "/brands", Operation::BrandsDeleteBrands),
    (Method::GET, "/brands/{brandId}", Operation::BrandGetBrand),
    (Method::PUT, "/brands/{brandId}", Operation::BrandPutBrand),
    (
        Method::DELETE,
        "/brands/{brandId}",
        Operation::BrandDeleteBrand,
    ),
    (
        Method::GET,
        "/brands/{brandId}/file",
        Operation::BrandExportGetBrandExportFile,
    ),
    (
        Method::GET,
        "/brands/{brandId}/logos/{logoType}",
        Operation::BrandLogoGetBrandLogo,
    ),
    (
        Method::PUT,
        "/brands/{brandId}/logos/{logoType}",
        Operation::BrandLogoPutBrandLogo,
    ),
    (
        Method::DELETE,
        "/brands/{brandId}/logos/{logoType}",
        Operation::BrandLogoDeleteBrandLogo,
    ),
    (
        Method::GET,
        "/brands/{brandId}/resources",
        Operation::BrandResourcesGetBrandResourcesList,
    ),
    (
        Method::GET,
        "/brands/{brandId}/resources/{resourceContentType}",
        Operation::BrandResourcesGetBrandResources,
    ),
    (
        Method::PUT,
        "/brands/{brandId}/resources/{resourceContentType}",
        Operation::BrandResourcesPutBrandResources,
    ),
    (
        Method::GET,
        "/groups/{groupId}/brands",
        Operation::BrandsGetGroupBrands,
    ),
    (
        Method::PUT,
        "/groups/{groupId}/brands",
        Operation::BrandsPutGroupBrands,
    ),
    (
        Method::DELETE,
        "/groups/{groupId}/brands",
        Operation::BrandsDeleteGroupBrands,
    ),
    (
        Method::GET,
        "/identity_verification",
        Operation::AccountIdentityVerificationGetAccountIdentityVerification,
    ),
    (
        Method::GET,
        "/signing_groups",
        Operation::SigningGroupsGetSigningGroups,
    ),
    (
        Method::PUT,
        "/signing_groups",
        Operation::SigningGroupsPutSigningGroups,
    ),
    (
        Method::POST,
        "/signing_groups",
        Operation::SigningGroupsPostSigningGroups,
    ),
    (
        Method::DELETE,
        "/signing_groups",
        Operation::SigningGroupsDeleteSigningGroups,
    ),
    (
        Method::GET,
        "/signing_groups/{signingGroupId}",
        Operation::SigningGroupsGetSigningGroup,
    ),
    (
        Method::PUT,
        "/signing_groups/{signingGroupId}",
        Operation::SigningGroupsPutSigningGroup,
    ),
    (
        Method::GET,
        "/signing_groups/{signingGroupId}/users",
        Operation::SigningGroupsGetSigningGroupUsers,
    ),
    (
        Method::PUT,
        "/signing_groups/{signingGroupId}/users",
        Operation::SigningGroupsPutSigningGroupUsers,
    ),
    (
        Method::DELETE,
        "/signing_groups/{signingGroupId}/users",
        Operation::SigningGroupsDeleteSigningGroupUsers,
    ),
    (Method::GET, "/groups", Operation::GroupsGetGroups),
    (Method::POST, "/groups", Operation::GroupsPostGroups),
    (Method::PUT, "/groups", Operation::GroupsPutGroups),
    (Method::DELETE, "/groups", Operation::GroupsDeleteGroups),
    (
        Method::GET,
        "/groups/{groupId}/users",
        Operation::GroupsGetGroupUsers,
    ),
    (
        Method::PUT,
        "/groups/{groupId}/users",
        Operation::GroupsPutGroupUsers,
    ),
    (
        Method::DELETE,
        "/groups/{groupId}/users",
        Operation::GroupsDeleteGroupUsers,
    ),
    (
        Method::GET,
        "/permission_profiles",
        Operation::PermissionProfilesGetPermissionProfiles,
    ),
    (
        Method::POST,
        "/permission_profiles",
        Operation::PermissionProfilesPostPermissionProfiles,
    ),
    (
        Method::GET,
        "/permission_profiles/{permissionProfileId}",
        Operation::PermissionProfilesGetPermissionProfile,
    ),
    (
        Method::PUT,
        "/permission_profiles/{permissionProfileId}",
        Operation::PermissionProfilesPutPermissionProfiles,
    ),
    (
        Method::DELETE,
        "/permission_profiles/{permissionProfileId}",
        Operation::PermissionProfilesDeletePermissionProfiles,
    ),
    (
        Method::PUT,
        "/settings/tabs",
        Operation::TabSettingsPutSettings,
    ),
    (
        Method::GET,
        "/custom_fields",
        Operation::AccountCustomFieldsGetAccountCustomFields,
    ),
    (
        Method::POST,
        "/custom_fields",
        Operation::AccountCustomFieldsPostAccountCustomFields,
    ),
    (
        Method::PUT,
        "/custom_fields/{customFieldId}",
        Operation::AccountCustomFieldsPutAccountCustomFields,
    ),
    (
        Method::DELETE,
        "/custom_fields/{customFieldId}",
        Operation::AccountCustomFieldsDeleteAccountCustomFields,
    ),
];

/// The REST routes, answering only on the REST hosts (D-0132). As the
/// OAuth router does, the host check wraps the whole inner router, so it
/// runs before routing by method: another host gets `404` with an empty
/// body, never a `405` with an `Allow` header (axum adds that header
/// outside a route's layers).
pub fn router(state: Arc<ApiState>) -> Router {
    let guarded = Router::new()
        .fallback_service(inner(state.clone()))
        .layer(middleware::from_fn_with_state(state, require_rest_host))
        // `route_service` takes a service, not a `Router`.
        .into_service::<Body>();
    Router::new()
        .route_service("/restapi", guarded.clone())
        .route_service("/restapi/{*rest}", guarded)
}

/// The routes of [`ROUTES`] by method, without the host check. A path no
/// row matches is `404` `RESOURCE_NOT_FOUND` (no token needed), and so is one
/// of [`NOT_OFFERED`]; a known
/// path with another method is axum's `405` with `Allow`. Bodies are
/// limited to `api`'s [`body_limit`](crate::config::ApiConfig::body_limit),
/// and to less where [`handler_for`] says so.
fn inner(state: Arc<ApiState>) -> Router {
    let body_limit = state.config.body_limit();
    let document_limit = usize::try_from(state.config.document_max_bytes).unwrap_or(usize::MAX);
    let not_offered = NOT_OFFERED.iter().fold(Router::new(), |router, path| {
        router.route(&format!("{ACCOUNT_PREFIX}{path}"), any(resource_not_found))
    });
    ROUTES
        .iter()
        .fold(not_offered, |router, (_, path, op)| {
            router.route(
                &format!("{ACCOUNT_PREFIX}{path}"),
                handler_for(*op, body_limit, document_limit).layer(axum::Extension(*op)),
            )
        })
        .fallback(resource_not_found)
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(middleware::from_fn(crate::limits::headers))
        .with_state(state)
}

/// The handler of each operation, with its method. No `_` arm: an
/// operation without a handler does not compile. The method of each arm is
/// the one of its row in [`ROUTES`]; `every_route_is_served` checks that.
/// A limit set here is inside the router's own, `body_limit`, and so replaces
/// it for that route: [`SMALL_BODY_LIMIT`], [`TABS_BODY_LIMIT`] for the
/// three tab writes, or `document_limit` for a body that is one document.
fn handler_for(
    op: Operation,
    body_limit: usize,
    document_limit: usize,
) -> MethodRouter<Arc<ApiState>> {
    let small = DefaultBodyLimit::max(SMALL_BODY_LIMIT.min(body_limit));
    let tab_rows = DefaultBodyLimit::max(TABS_BODY_LIMIT.min(body_limit));
    let list = DefaultBodyLimit::max(crate::bulk::LIST_LIMIT.min(body_limit));
    let one_document = DefaultBodyLimit::max(document_limit.min(body_limit));
    match op {
        Operation::BulkSendV2BatchGetBulkSendBatchStatus => get(crate::bulk::get_batch),
        Operation::BulkSendV2EnvelopesGetBulkSendBatchEnvelopes => {
            get(crate::bulk::get_batch_envelopes)
        }
        Operation::BulkSendV2BatchGetBulkSendBatches
        | Operation::NotificationDefaultsGetNotificationDefaults => {
            get(unsupported).layer(axum::Extension(op))
        }
        Operation::BulkSendV2BatchPutBulkSendBatchStatus => {
            put(unsupported_body::<crate::names::BulkSendBatchRequest>)
                .route_layer(small)
                .layer(axum::Extension(op))
        }
        Operation::BulkSendV2BatchPutBulkSendBatchAction => {
            put(unsupported_body::<crate::names::BulkSendBatchActionRequest>)
                .route_layer(small)
                .layer(axum::Extension(op))
        }
        Operation::BulkSendV2CRUDGetBulkSendLists => get(crate::bulk::get_lists),
        Operation::BulkSendV2CRUDGetBulkSendList => get(crate::bulk::get_list),
        Operation::BulkSendV2CRUDPostBulkSendList => post(crate::bulk::post_list).layer(list),
        Operation::BulkSendV2CRUDPutBulkSendList => put(crate::bulk::put_list).layer(list),
        Operation::BulkSendV2CRUDDeleteBulkSendList => delete(crate::bulk::delete_list),
        Operation::BulkSendV2TestPostBulkSendTestRequest => {
            post(crate::bulk::test_bulk).layer(small)
        }
        Operation::BulkSendV2SendPostBulkSendRequest => post(crate::bulk::send_bulk).layer(small),
        Operation::EnvelopeWorkflowDefinitionV2GetEnvelopeWorkflowDefinition => {
            get(crate::workflow::get_workflow)
        }
        Operation::EnvelopeWorkflowDefinitionV2PutEnvelopeWorkflowDefinition => {
            put(crate::workflow::put_workflow).layer(small)
        }
        Operation::EnvelopeWorkflowDefinitionV2DeleteEnvelopeWorkflowDefinition => {
            delete(crate::workflow::delete_workflow)
        }
        Operation::EnvelopeWorkflowStepPostEnvelopeWorkflowStepDefinition => {
            post(crate::workflow::post_workflow_step).layer(small)
        }
        Operation::EnvelopeWorkflowStepGetEnvelopeWorkflowStepDefinition => {
            get(crate::workflow::get_workflow_step)
        }
        Operation::EnvelopeWorkflowStepPutEnvelopeWorkflowStepDefinition => {
            put(crate::workflow::put_workflow_step).layer(small)
        }
        Operation::EnvelopeWorkflowStepDeleteEnvelopeWorkflowStepDefinition => {
            delete(crate::workflow::delete_workflow_step)
        }
        Operation::NotificationGetEnvelopesEnvelopeIdNotification => {
            get(crate::notices::get_notification)
        }
        Operation::NotificationPutEnvelopesEnvelopeIdNotification => {
            put(crate::notices::put_notification).layer(small)
        }
        Operation::RecipientsGetRecipientDocumentVisibility => {
            get(crate::visibility::get_visibility)
        }
        Operation::RecipientsPutRecipientDocumentVisibility => {
            put(crate::visibility::put_visibility).layer(small)
        }
        Operation::RecipientsPutRecipientsDocumentVisibility => {
            put(crate::visibility::put_all_visibility).layer(small)
        }
        Operation::EnvelopeWorkflowScheduledSendingGetEnvelopeScheduledSendingDefinition => {
            get(crate::workflow::get_scheduled_sending)
        }
        Operation::EnvelopeWorkflowScheduledSendingPutEnvelopeScheduledSendingDefinition => {
            put(crate::workflow::put_scheduled_sending).layer(small)
        }
        Operation::EnvelopeWorkflowScheduledSendingDeleteEnvelopeScheduledSendingDefinition => {
            delete(crate::workflow::delete_scheduled_sending)
        }
        Operation::EnvelopeWorkflowDelayedRoutingGetEnvelopeDelayedRoutingDefinition => {
            get(crate::workflow::get_delayed_routing)
        }
        Operation::EnvelopeWorkflowDelayedRoutingPutEnvelopeDelayedRoutingDefinition => {
            put(crate::workflow::put_delayed_routing).layer(small)
        }
        Operation::EnvelopeWorkflowDelayedRoutingDeleteEnvelopeDelayedRoutingDefinition => {
            delete(crate::workflow::delete_delayed_routing)
        }
        Operation::NotificationDefaultsPutNotificationDefaults => {
            put(unsupported_body::<crate::names::NotificationDefaults>)
                .route_layer(small)
                .layer(axum::Extension(op))
        }
        Operation::AccountsGetAccount => get(account::get_account),
        Operation::ConsumerDisclosureGetConsumerDisclosure => get(disclosure::get_disclosure),
        Operation::ConsumerDisclosureGetConsumerDisclosureLangCode => {
            get(disclosure::get_disclosure_lang)
        }
        Operation::ConsumerDisclosurePutConsumerDisclosure => {
            put(disclosure::put_disclosure).layer(small)
        }
        Operation::EnvelopesGetEnvelopes => get(list::list_envelopes),
        Operation::EnvelopesPostEnvelopes => post(envelopes::create_envelope),
        Operation::EnvelopesPutStatus => put(list::status_of_many).layer(small),
        Operation::EnvelopesGetEnvelope => get(envelopes::get_envelope),
        Operation::EnvelopesPutEnvelope => put(envelopes::put_envelope).layer(small),
        Operation::AuditEventsGetAuditEvents => get(audit::get_audit_events),
        Operation::CustomFieldsDeleteCustomFields => {
            delete(custom_fields::delete_custom_fields).layer(small)
        }
        Operation::CustomFieldsGetCustomFields => get(custom_fields::get_custom_fields),
        Operation::CustomFieldsPostCustomFields => {
            post(custom_fields::add_custom_fields).layer(small)
        }
        Operation::CustomFieldsPutCustomFields => {
            put(custom_fields::update_custom_fields).layer(small)
        }
        Operation::DocumentsDeleteDocuments => delete(documents::delete_documents).layer(small),
        Operation::DocumentsGetDocuments => get(documents::get_documents),
        Operation::DocumentsPutDocuments => put(documents::put_documents),
        Operation::DocumentsGetDocument => get(crate::download::get_document),
        Operation::DocumentsPutDocument => put(documents::put_document).layer(one_document),
        Operation::ResponsiveHtmlGetEnvelopeHtmlDefinitions => {
            get(crate::responsive::get_envelope_definitions)
        }
        Operation::ResponsiveHtmlGetEnvelopeDocumentHtmlDefinitions => {
            get(crate::responsive::get_document_definitions)
        }
        Operation::ResponsiveHtmlPostResponsiveHtmlPreview => {
            post(crate::responsive::post_envelope_preview).layer(small)
        }
        Operation::ResponsiveHtmlPostDocumentResponsiveHtmlPreview => {
            post(crate::responsive::post_document_preview).layer(small)
        }
        Operation::RecipientsDeleteRecipients => delete(recipients::remove_recipients).layer(small),
        Operation::RecipientsGetRecipients => get(recipients::get_recipients),
        Operation::RecipientsPostRecipients => post(recipients::add_recipients).layer(small),
        Operation::RecipientsPutRecipients => put(recipients::update_recipients).layer(small),
        Operation::RecipientsDeleteRecipient => delete(recipients::remove_recipient),
        Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId => {
            get(disclosure::get_recipient_disclosure)
        }
        Operation::ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode => {
            get(disclosure::get_recipient_disclosure_lang)
        }
        Operation::ViewsPostEnvelopeRecipientView => {
            post(views::create_recipient_view).layer(small)
        }
        Operation::ViewsPostEnvelopeSenderView => post(views::create_sender_view).layer(small),
        Operation::ViewsPostEnvelopeEditView => post(views::create_edit_view).layer(small),
        Operation::ViewsPostEnvelopeCorrectView => post(views::create_correct_view).layer(small),
        Operation::ViewsPostAccountConsoleView => post(views::create_console_view).layer(small),
        Operation::FoldersGetFolders => get(folders::get_folders),
        Operation::FoldersGetFolderItems => get(folders::get_folder_items),
        Operation::FoldersPutFolderById => put(folders::move_envelopes).layer(small),
        Operation::RecipientsGetRecipientTabs => get(tabs::get_recipient_tabs),
        Operation::RecipientsPostRecipientTabs => post(tabs::post_recipient_tabs).layer(tab_rows),
        Operation::RecipientsPutRecipientTabs => put(tabs::put_recipient_tabs).layer(tab_rows),
        Operation::RecipientsDeleteRecipientTabs => {
            delete(tabs::delete_recipient_tabs).layer(tab_rows)
        }
        Operation::TabsGetDocumentTabs => get(tabs::get_document_tabs),
        Operation::FormDataGetFormData => get(tabs::get_form_data),
        Operation::PagesGetPageImages => get(pages::get_page_images),
        Operation::PagesGetPageImage => get(pages::get_page_image),
        Operation::ConnectGetConnectConfigs => get(connect::list_configs),
        Operation::ConnectPostConnectConfiguration => post(connect::create_config).layer(small),
        Operation::ConnectPutConnectConfiguration => put(connect::update_config).layer(small),
        Operation::ConnectGetConnectConfig => get(connect::get_config),
        Operation::ConnectDeleteConnectConfig => delete(connect::delete_config),
        Operation::ConnectHmacGetConnectSecret => get(connect::list_secrets),
        Operation::ConnectHmacCreateConnectSecret => post(connect::create_secret),
        Operation::ConnectHmacDeleteConnectSecret => delete(connect::delete_secret),
        Operation::TemplatesPostTemplates => post(crate::templates::create_template),
        Operation::TemplatesGetTemplates => get(crate::templates::list_templates),
        Operation::TemplatesGetTemplate => get(crate::templates::get_template),
        Operation::TemplatesPutTemplate => put(crate::templates::put_template).route_layer(small),
        Operation::DocumentsGetTemplateDocuments => get(crate::templates::get_template_documents),
        Operation::DocumentsPutTemplateDocuments => put(crate::templates::put_template_documents),
        Operation::DocumentsDeleteTemplateDocuments => {
            delete(crate::templates::delete_template_documents).layer(small)
        }
        Operation::DocumentsGetTemplateDocument => get(crate::templates::get_template_document),
        Operation::DocumentsPutTemplateDocument => put(crate::templates::put_template_document),
        Operation::RecipientsGetTemplateRecipients => {
            get(crate::templates::get_template_recipients)
        }
        Operation::RecipientsPostTemplateRecipients => {
            post(crate::templates::add_template_recipients).layer(small)
        }
        Operation::RecipientsPutTemplateRecipients => {
            put(crate::templates::update_template_recipients).layer(small)
        }
        Operation::RecipientsDeleteTemplateRecipients => {
            delete(crate::templates::remove_template_recipients).layer(small)
        }
        Operation::RecipientsDeleteTemplateRecipient => {
            delete(crate::templates::remove_template_recipient)
        }
        Operation::RecipientsGetTemplateRecipientTabs => {
            get(crate::templates::get_template_recipient_tabs)
        }
        Operation::RecipientsPostTemplateRecipientTabs => {
            post(crate::templates::add_template_recipient_tabs).layer(tab_rows)
        }
        Operation::RecipientsPutTemplateRecipientTabs => {
            put(crate::templates::update_template_recipient_tabs).layer(tab_rows)
        }
        Operation::RecipientsDeleteTemplateRecipientTabs => {
            delete(crate::templates::remove_template_recipient_tabs).layer(tab_rows)
        }
        Operation::TabsGetTemplateDocumentTabs => get(crate::templates::get_template_document_tabs),
        Operation::CustomFieldsGetTemplateCustomFields => {
            get(crate::templates::get_template_custom_fields)
        }
        Operation::CustomFieldsPostTemplateCustomFields => {
            post(crate::templates::add_template_custom_fields).layer(small)
        }
        Operation::CustomFieldsPutTemplateCustomFields => {
            put(crate::templates::update_template_custom_fields).layer(small)
        }
        Operation::CustomFieldsDeleteTemplateCustomFields => {
            delete(crate::templates::remove_template_custom_fields).layer(small)
        }
        Operation::PagesGetTemplatePageImages => get(crate::templates::get_template_page_images),
        Operation::PagesGetTemplatePageImage => get(crate::templates::get_template_page_image),
        Operation::SettingsGetSettings => get(account_settings::get_settings),
        Operation::TabSettingsGetTabSettings => get(account_settings::get_tab_settings),
        Operation::SettingsPutSettings => put(account_settings::put_settings).layer(small),
        Operation::UserAuthorizationCreateUserAuthorization => {
            post(crate::authorizations::handle).layer(small)
        }
        Operation::UserAuthorizationGetUserAuthorization => {
            get(crate::authorizations::handle).layer(small)
        }
        Operation::UserAuthorizationUpdateUserAuthorization => {
            put(crate::authorizations::handle).layer(small)
        }
        Operation::UserAuthorizationDeleteUserAuthorization => {
            delete(crate::authorizations::handle).layer(small)
        }
        Operation::UserAuthorizationsGetPrincipalUserAuthorizations => {
            get(crate::authorizations::handle).layer(small)
        }
        Operation::UserAuthorizationsPostUserAuthorizations => {
            post(crate::authorizations::handle).layer(small)
        }
        Operation::UserAuthorizationsDeleteUserAuthorizations => {
            delete(crate::authorizations::handle).layer(small)
        }
        Operation::UserAgentAuthorizationsGetAgentUserAuthorizations => {
            get(crate::authorizations::handle).layer(small)
        }
        Operation::UsersGetUsers => get(crate::users::handle).layer(small),
        Operation::UsersPostUsers => post(crate::users::handle).layer(small),
        Operation::UsersPutUsers => put(crate::users::handle).layer(small),
        Operation::UsersDeleteUsers => delete(crate::users::handle).layer(small),
        Operation::UserGetUser => get(crate::users::handle).layer(small),
        Operation::UserPutUser => put(crate::users::handle).layer(small),
        Operation::BrandsGetBrands => get(crate::brands::handle).layer(small),
        Operation::BrandsPostBrands => post(crate::brands::handle).layer(small),
        Operation::BrandsDeleteBrands => delete(crate::brands::handle).layer(small),
        Operation::BrandGetBrand => get(crate::brands::handle).layer(small),
        Operation::BrandPutBrand => put(crate::brands::handle).layer(small),
        Operation::BrandDeleteBrand => delete(crate::brands::handle).layer(small),
        Operation::BrandExportGetBrandExportFile => get(unsupported).layer(small),
        Operation::BrandLogoGetBrandLogo => get(crate::brands::handle).layer(small),
        Operation::BrandLogoPutBrandLogo => put(crate::brands::handle).layer(small),
        Operation::BrandLogoDeleteBrandLogo => delete(crate::brands::handle).layer(small),
        Operation::BrandResourcesGetBrandResourcesList => get(unsupported).layer(small),
        Operation::BrandResourcesGetBrandResources => get(unsupported).layer(small),
        Operation::BrandResourcesPutBrandResources => put(unsupported).layer(small),
        Operation::BrandsGetGroupBrands => get(crate::brands::handle).layer(small),
        Operation::BrandsPutGroupBrands => put(crate::brands::handle).layer(small),
        Operation::BrandsDeleteGroupBrands => delete(crate::brands::handle).layer(small),
        Operation::AccountIdentityVerificationGetAccountIdentityVerification => {
            get(crate::phone::list).layer(small)
        }
        Operation::SigningGroupsGetSigningGroups => get(crate::signing_groups::handle).layer(small),
        Operation::SigningGroupsPutSigningGroups => put(crate::signing_groups::handle).layer(small),
        Operation::SigningGroupsPostSigningGroups => {
            post(crate::signing_groups::handle).layer(small)
        }
        Operation::SigningGroupsDeleteSigningGroups => {
            delete(crate::signing_groups::handle).layer(small)
        }
        Operation::SigningGroupsGetSigningGroup => get(crate::signing_groups::handle).layer(small),
        Operation::SigningGroupsPutSigningGroup => put(crate::signing_groups::handle).layer(small),
        Operation::SigningGroupsGetSigningGroupUsers => {
            get(crate::signing_groups::handle).layer(small)
        }
        Operation::SigningGroupsPutSigningGroupUsers => {
            put(crate::signing_groups::handle).layer(small)
        }
        Operation::SigningGroupsDeleteSigningGroupUsers => {
            delete(crate::signing_groups::handle).layer(small)
        }
        Operation::GroupsGetGroups => get(crate::users::handle).layer(small),
        Operation::GroupsPostGroups => post(crate::users::handle).layer(small),
        Operation::GroupsPutGroups => put(crate::users::handle).layer(small),
        Operation::GroupsDeleteGroups => delete(crate::users::handle).layer(small),
        Operation::GroupsGetGroupUsers => get(crate::users::handle).layer(small),
        Operation::GroupsPutGroupUsers => put(crate::users::handle).layer(small),
        Operation::GroupsDeleteGroupUsers => delete(crate::users::handle).layer(small),
        Operation::PermissionProfilesGetPermissionProfiles => get(crate::profiles::list),
        Operation::PermissionProfilesPostPermissionProfiles => {
            post(crate::profiles::create).layer(small)
        }
        Operation::PermissionProfilesGetPermissionProfile => get(crate::profiles::get),
        Operation::PermissionProfilesPutPermissionProfiles => {
            put(crate::profiles::update).layer(small)
        }
        Operation::PermissionProfilesDeletePermissionProfiles => delete(crate::profiles::remove),
        Operation::TabSettingsPutSettings => put(account_settings::put_tab_settings).layer(small),
        Operation::AccountPasswordRulesGetAccountPasswordRules => {
            get(password_rules::get_password_rules)
        }
        Operation::AccountPasswordRulesPutAccountPasswordRules => {
            put(password_rules::put_password_rules).layer(small)
        }
        Operation::AccountCustomFieldsGetAccountCustomFields => {
            get(account_fields::get_account_fields)
        }
        Operation::AccountCustomFieldsPostAccountCustomFields => {
            post(account_fields::add_account_field).layer(small)
        }
        Operation::AccountCustomFieldsPutAccountCustomFields => {
            put(account_fields::update_account_field).layer(small)
        }
        Operation::AccountCustomFieldsDeleteAccountCustomFields => {
            delete(account_fields::delete_account_field)
        }
    }
}

/// No operation matches the path.
async fn resource_not_found() -> ApiError {
    ApiError::ResourceNotFound
}

async fn unsupported_body<T: crate::names::RequestBody>(
    caller: crate::guard::Caller,
    op: axum::Extension<Operation>,
    _: crate::json::ApiJson<T>,
) -> ApiError {
    unsupported(caller, op).await
}

async fn unsupported(
    _: crate::guard::Caller,
    axum::Extension(op): axum::Extension<Operation>,
) -> ApiError {
    ApiError::NotImplementedInThisRelease {
        field: op.operation_id(),
    }
}
