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
use crate::recipients;
use crate::state::ApiState;

/// The prefix of every row of [`ROUTES`].
pub const ACCOUNT_PREFIX: &str = "/restapi/v2.1/accounts/{accountId}";

/// The largest body, in bytes, of an operation that takes no document: an
/// update, a list by IDs, and the operations on recipients, custom fields and
/// the documents to delete (1 MiB). The limit that makes room for documents
/// would only let a caller make the server hold that much for nothing. It is
/// ample for what they read: a subject, a blurb and a reason, 1000 envelope
/// IDs (about 40 KB), or a list of recipients or fields.
const SMALL_BODY_LIMIT: usize = 1 << 20;

/// Documented paths of operations signxline doesn't have (D-0171) that
/// `/connect/{connectId}` would match.
const NOT_OFFERED: [&str; 3] = ["/connect/failures", "/connect/logs", "/connect/oauth"];

/// One operation of the contract, named after its `operationId` without
/// the `_`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Operation {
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
    RecipientsDeleteRecipients,
    RecipientsGetRecipients,
    RecipientsPostRecipients,
    RecipientsPutRecipients,
    RecipientsDeleteRecipient,
    ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientId,
    ConsumerDisclosureGetConsumerDisclosureEnvelopeIdRecipientIdLangCode,
    FoldersGetFolders,
    FoldersGetFolderItems,
    FoldersPutFolderById,
    ConnectGetConnectConfigs,
    ConnectPostConnectConfiguration,
    ConnectPutConnectConfiguration,
    ConnectGetConnectConfig,
    ConnectDeleteConnectConfig,
    ConnectHmacGetConnectSecret,
    ConnectHmacCreateConnectSecret,
    ConnectHmacDeleteConnectSecret,
}

impl Operation {
    /// The contract's `operationId`.
    pub fn operation_id(self) -> &'static str {
        match self {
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
            Operation::FoldersGetFolders => "Folders_GetFolders",
            Operation::FoldersGetFolderItems => "Folders_GetFolderItems",
            Operation::FoldersPutFolderById => "Folders_PutFolderById",
            Operation::ConnectGetConnectConfigs => "Connect_GetConnectConfigs",
            Operation::ConnectPostConnectConfiguration => "Connect_PostConnectConfiguration",
            Operation::ConnectPutConnectConfiguration => "Connect_PutConnectConfiguration",
            Operation::ConnectGetConnectConfig => "Connect_GetConnectConfig",
            Operation::ConnectDeleteConnectConfig => "Connect_DeleteConnectConfig",
            Operation::ConnectHmacGetConnectSecret => "ConnectHMAC_GetConnectSecret",
            Operation::ConnectHmacCreateConnectSecret => "ConnectHMAC_CreateConnectSecret",
            Operation::ConnectHmacDeleteConnectSecret => "ConnectHMAC_DeleteConnectSecret",
        }
    }
}

/// Every operation: its method, its axum path under [`ACCOUNT_PREFIX`]
/// (`""` for the account itself) and the operation. The test
/// `routes_match_contract` holds it to `api/esignature.yaml`.
pub const ROUTES: &[(Method, &str, Operation)] = &[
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
                handler_for(*op, body_limit, document_limit),
            )
        })
        .fallback(resource_not_found)
        .layer(DefaultBodyLimit::max(body_limit))
        .with_state(state)
}

/// The handler of each operation, with its method. No `_` arm: an
/// operation without a handler does not compile. The method of each arm is
/// the one of its row in [`ROUTES`]; `every_route_is_served` checks that.
/// A limit set here is inside the router's own, `body_limit`, and so replaces
/// it for that route: [`SMALL_BODY_LIMIT`], or `document_limit` for a body
/// that is one document.
fn handler_for(
    op: Operation,
    body_limit: usize,
    document_limit: usize,
) -> MethodRouter<Arc<ApiState>> {
    let small = DefaultBodyLimit::max(SMALL_BODY_LIMIT.min(body_limit));
    let one_document = DefaultBodyLimit::max(document_limit.min(body_limit));
    match op {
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
        Operation::DocumentsGetDocument => get(documents::get_document),
        Operation::DocumentsPutDocument => put(documents::put_document).layer(one_document),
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
        Operation::FoldersGetFolders => get(folders::get_folders),
        Operation::FoldersGetFolderItems => get(folders::get_folder_items),
        Operation::FoldersPutFolderById => put(folders::move_envelopes).layer(small),
        Operation::ConnectGetConnectConfigs => get(connect::list_configs),
        Operation::ConnectPostConnectConfiguration => post(connect::create_config).layer(small),
        Operation::ConnectPutConnectConfiguration => put(connect::update_config).layer(small),
        Operation::ConnectGetConnectConfig => get(connect::get_config),
        Operation::ConnectDeleteConnectConfig => delete(connect::delete_config),
        Operation::ConnectHmacGetConnectSecret => get(connect::list_secrets),
        Operation::ConnectHmacCreateConnectSecret => post(connect::create_secret),
        Operation::ConnectHmacDeleteConnectSecret => delete(connect::delete_secret),
    }
}

/// No operation matches the path.
async fn resource_not_found() -> ApiError {
    ApiError::ResourceNotFound
}
