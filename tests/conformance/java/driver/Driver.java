import com.docusign.DSConfiguration;
import com.docusign.controller.eSignature.services.PhoneAuthenticationService;
import com.docusign.controller.eSignature.services.SMSDeliveryService;
import com.docusign.controller.eSignature.services.MultipleDeliveryService;
import com.docusign.controller.eSignature.services.CreateBrandService;
import com.docusign.controller.eSignature.services.ApplyBrandToEnvelopeService;
import com.docusign.controller.eSignature.services.ApplyBrandToTemplateService;
import com.docusign.controller.eSignature.services.CreateTemplateService;
import com.docusign.controller.eSignature.services.UseTemplateService;
import com.docusign.controller.eSignature.services.AddDocToTemplateService;
import com.docusign.controller.eSignature.services.SetTemplateTabValuesService;
import com.docusign.controller.eSignature.services.ResponsiveSigningService;
import com.docusign.controller.eSignature.services.SetDocumentVisibilityService;
import com.docusign.controller.eSignature.services.InPersonSigningService;
import com.docusign.controller.eSignature.services.DelayedRoutingService;
import com.docusign.controller.eSignature.services.ScheduledSendlingService;
import com.docusign.controller.eSignature.services.UseConditionalRecipientsService;
import com.docusign.controller.eSignature.services.UnpauseSignatureWorkflowService;
import com.docusign.controller.eSignature.services.PauseSignatureWorkflowService;
import com.docusign.controller.eSignature.services.BulkSendEnvelopesService;
import com.docusign.controller.eSignature.services.PermissionChangeSingleSettingService;
import com.docusign.controller.eSignature.services.PermissionCreateService;
import com.docusign.controller.eSignature.services.PermissionDeleteService;
import com.docusign.controller.eSignature.services.PermissionSetUserGroupsService;
import com.docusign.controller.eSignature.services.SharedAccessService;
import com.docusign.esign.api.UsersApi;
import com.docusign.esign.client.ApiException;
import com.docusign.esign.api.AccountsApi;
import com.docusign.esign.api.BulkEnvelopesApi;
import com.docusign.common.WorkArguments;
import com.docusign.controller.eSignature.examples.EG007ControllerEnvelopeGetDoc;
import com.docusign.controller.eSignature.examples.EnvelopeHelpers;
import com.docusign.controller.eSignature.services.AccessCodeAuthenticationService;
import com.docusign.controller.eSignature.services.DeleteRestoreEnvelopeService;
import com.docusign.controller.eSignature.services.EmbeddedConsoleService;
import com.docusign.controller.eSignature.services.EmbeddedSendingService;
import com.docusign.controller.eSignature.services.EmbeddedSigningService;
import com.docusign.controller.eSignature.services.EnvelopeCustomFieldValuesService;
import com.docusign.controller.eSignature.services.EnvelopeDocsService;
import com.docusign.controller.eSignature.services.EnvelopeInfoService;
import com.docusign.controller.eSignature.services.EnvelopeRecipientsService;
import com.docusign.controller.eSignature.services.GetTabValuesService;
import com.docusign.controller.eSignature.services.ListEnvelopesServices;
import com.docusign.controller.eSignature.services.SendBinaryDocsService;
import com.docusign.controller.eSignature.services.SetTabValuesService;
import com.docusign.controller.eSignature.services.SigningViaEmailService;
import com.docusign.core.model.EnvelopeDocumentInfo;
import com.docusign.core.model.Session;
import com.docusign.core.model.User;
import com.docusign.esign.api.EnvelopesApi;
import com.docusign.esign.client.ApiClient;
import com.docusign.esign.model.AccountSettingsInformation;
import com.docusign.esign.model.Folder;
import com.fasterxml.jackson.databind.JsonNode;
import com.fasterxml.jackson.databind.ObjectMapper;
import com.fasterxml.jackson.databind.node.ObjectNode;
import java.io.ByteArrayOutputStream;
import java.lang.reflect.Proxy;
import java.net.URI;
import java.util.ArrayList;
import java.util.List;
import javax.servlet.ServletOutputStream;
import javax.servlet.WriteListener;
import javax.servlet.http.HttpServletResponse;
import org.springframework.ui.ModelMap;

/**
 * Calls one of DocuSign's Java examples, as its own page would:
 *
 *   driver <scenario> <json>
 *
 * The input and the output are those of ../../node/driver.js. The pages
 * themselves aren't used, except for one: the others ask another site for a list
 * of all examples, or need a person who has signed in.
 */
public final class Driver {
    private final JsonNode given;
    private final String account;
    private final String envelopeId;
    private final String email;
    private final String name;
    private final ApiClient client;
    private final EnvelopesApi envelopes;
    /**
     * The SDK's own, which gives the names of the API and leaves out what an object
     * doesn't have. It writes some fields twice, such as `xposition` beside
     * `xPosition`, with the same value (D-0180).
     */
    private final ObjectMapper json;
    private final ObjectNode answer;

    private Driver(String text) throws Exception {
        given = new ObjectMapper().readTree(text);
        account = text("account");
        envelopeId = text("envelopeId");
        email = given.at("/signer/email").textValue();
        name = given.at("/signer/name").textValue();
        client = new ApiClient(text("basePath"));
        client.addDefaultHeader("Authorization", "Bearer " + text("token"));
        envelopes = new EnvelopesApi(client);
        json = client.getObjectMapper();
        answer = json.createObjectNode();
        made(envelopeId);
    }

    /** What the harness gave, or null. */
    private String text(String key) {
        return given.path(key).textValue();
    }

    private void made(String envelopeId) {
        if (envelopeId != null) {
            answer.put("envelopeId", envelopeId);
        }
    }

    private void view(String url) {
        if (url != null) {
            answer.put("url", url);
        }
    }

    private void read(Object data) {
        if (data != null) {
            answer.set("data", json.valueToTree(data));
        }
    }

    /** What the form of a page would hold. */
    private WorkArguments form() {
        WorkArguments args = new WorkArguments();
        args.setSignerEmail(email);
        args.setSignerName(name);
        args.setCcEmail(given.at("/copy/email").textValue());
        args.setCcName(given.at("/copy/name").textValue());
        return args;
    }

    /** The root of the site that the signer returns to. */
    private String pingUrl() {
        return URI.create(text("returnUrl")).resolve("/").toString();
    }

    private void sharedAccess() throws Exception {
        SharedAccessService service = new SharedAccessService();
        switch (text("step")) {
            case "invite":
                UsersApi users = new UsersApi(client);
                var found = service.getUserInfo(users, account, text("email"));
                if (found != null) read(found);
                else read(service.createAgent(users, account, text("email"), text("userName"),
                        text("accessCode")).getNewUsers().get(0));
                break;
            case "authorize":
                try {
                    service.activateAgent(new AccountsApi(client), account, text("userId"), text("agentUserId"));
                    read(json.createObjectNode());
                } catch (ApiException error) {
                    ObjectNode body = (ObjectNode) json.readTree(error.getResponseBody());
                    read(body.put("status", error.getCode()));
                }
                break;
            case "list":
                client.addDefaultHeader("X-DocuSign-Act-On-Behalf", text("userId"));
                read(service.getEnvelopeInfo(envelopes, account));
                break;
        }
    }

    private void run(String scenario) throws Exception {
        WorkArguments form = form();
        String secondName = given.at("/second/name").textValue();
        String secondEmail = given.at("/second/email").textValue();
        String pdf = "World_Wide_Corp_lorem.pdf";
        switch (scenario) {
            case "37": {
                var accounts = new AccountsApi(client);
                var workflows = accounts.getAccountIdentityVerificationWithHttpInfo(account,
                        accounts.new GetAccountIdentityVerificationOptions()).getData().getIdentityVerification();
                String workflow = workflows.stream().filter(w -> "Phone Authentication".equals(w.getDefaultName()))
                        .findFirst().orElseThrow().getWorkflowId();
                made(PhoneAuthenticationService.phoneAuthentication(envelopes, account,
                        PhoneAuthenticationService.createEnvelope(name, email, "1", text("phoneNumber"), workflow))
                        .getEnvelopeId());
                break;
            }
            case "38":
                made(SMSDeliveryService.smsDelivery(envelopes, account,
                        SMSDeliveryService.makeEnvelope("1", text("phoneNumber"), name, "SMS", "1",
                                text("ccPhoneNumber"), form.getCcName(), "sent")).getEnvelopeId());
                break;
            case "39":
                made(SMSDeliveryService.smsDelivery(envelopes, account,
                        MultipleDeliveryService.makeEnvelope(name, email, "1", text("phoneNumber"),
                                form.getCcName(), form.getCcEmail(), "1", text("ccPhoneNumber"), "SMS", "sent"))
                        .getEnvelopeId());
                break;
            case "34":
                read(CreateBrandService.createBrand(new AccountsApi(client), text("brandName"),
                        text("defaultBrandLanguage"), account));
                break;
            case "35":
                made(ApplyBrandToEnvelopeService.applyBrandToEnvelope(envelopes, account,
                        ApplyBrandToEnvelopeService.makeEnvelope(email, name, text("brandId"))).getEnvelopeId());
                break;
            case "36":
                made(ApplyBrandToTemplateService.applyBrandToTemplate(envelopes, account,
                        ApplyBrandToTemplateService.makeEnvelope(email, name, form.getCcEmail(), form.getCcName(),
                                text("templateId"), text("brandId"))).getEnvelopeId());
                break;
            case "29": {
                String title = "Example Signer and CC template";
                var found = CreateTemplateService.searchTemplatesByName(client, account, title);
                ObjectNode data = json.createObjectNode();
                if (Integer.parseInt(found.getResultSetSize()) > 0) {
                    var template = found.getEnvelopeTemplates().get(0);
                    data.put("createdNewTemplate", false).put("templateId", template.getTemplateId())
                            .put("templateName", template.getName());
                } else {
                    var template = CreateTemplateService.createTemplate(client, account, CreateTemplateService.makeTemplate(title));
                    data.put("createdNewTemplate", true).put("templateId", template.getTemplateId())
                            .put("templateName", template.getName());
                }
                read(data);
                break;
            }
            case "30":
                made(UseTemplateService.createEnvelopeTemplate(envelopes, account, UseTemplateService.makeEnvelope(
                        name, email, form.getCcEmail(), form.getCcName(), text("templateId"))).getEnvelopeId());
                break;
            case "31":
                form.setItem("Avocados");
                form.setQuantity("20");
                form.setStatus(EnvelopeHelpers.ENVELOPE_STATUS_SENT);
                view(AddDocToTemplateService.addDocumentToTemplate(envelopes, email, name, "1000", form.getCcEmail(),
                        form.getCcName(), text("templateId"), account, text("returnUrl"), pingUrl(), form).getUrl());
                break;
            case "32": {
                var definition = SetTemplateTabValuesService.makeEnvelope(email, name, form.getCcEmail(),
                        form.getCcName(), text("templateId"), "1000");
                var id = envelopes.createEnvelopeWithHttpInfo(account, definition,
                        envelopes.new CreateEnvelopeOptions()).getData().getEnvelopeId();
                made(id);
                view(SetTemplateTabValuesService.setTemplateTabValues(envelopes, account, id,
                        SetTemplateTabValuesService.makeRecipientViewRequest(email, name, text("returnUrl"),
                                "1000", pingUrl())).getUrl());
                break;
            }
            case "33": {
                var definition = ResponsiveSigningService.makeEnvelope(email, name, "1000", form.getCcEmail(),
                        form.getCcName(), form);
                try {
                    made(envelopes.createEnvelopeWithHttpInfo(account, definition,
                            envelopes.new CreateEnvelopeOptions()).getData().getEnvelopeId());
                } catch (ApiException error) {
                    read(json.readTree(error.getResponseBody()));
                }
                break;
            }
            case "14": {
                BulkEnvelopesApi bulk = new BulkEnvelopesApi(client);
                String batch = BulkSendEnvelopesService.bulkSendEnvelopes(bulk, client, name, email,
                        form.getCcName(), form.getCcEmail(), secondName, secondEmail,
                        given.at("/copy2/name").textValue(), given.at("/copy2/email").textValue(), account);
                read(BulkSendEnvelopesService.getBulkSendBatchStatus(bulk, account, batch, 15L));
                break;
            }
            case "15":
                made(PauseSignatureWorkflowService.pauseSignatureWorkflow(envelopes, account,
                        PauseSignatureWorkflowService.createEnvelope(name, email, secondName, secondEmail)).getEnvelopeId());
                break;
            case "16":
                made(UnpauseSignatureWorkflowService.unpauseSignatureWorkflow(envelopes, account, envelopeId).getEnvelopeId());
                break;
            case "17":
                made(UseConditionalRecipientsService.useConditionalRecipients(envelopes, account,
                        UseConditionalRecipientsService.createEnvelope(secondName, secondEmail,
                                given.at("/alternate/name").textValue(), given.at("/alternate/email").textValue(),
                                name, email)).getEnvelopeId());
                break;
            case "18":
                made(envelopes.createEnvelope(account, ScheduledSendlingService.makeEnvelope(
                        email, name, text("date"), "sent")).getEnvelopeId());
                break;
            case "19":
                made(envelopes.createEnvelope(account, DelayedRoutingService.makeEnvelope(
                        name, email, secondName, secondEmail, "12", "sent")).getEnvelopeId());
                break;
            case "20": {
                String hostEmail = given.at("/host/email").textValue();
                String hostName = given.at("/host/name").textValue();
                String id = envelopes.createEnvelope(account, InPersonSigningService.makeEnvelope(
                        hostEmail, hostName, name, 10, 20, pdf, "Lorem Ipsum")).getEnvelopeId();
                made(id);
                DSConfiguration site = new DSConfiguration() {
                    public String getDsReturnUrl() { return text("returnUrl"); }
                    public String getDsPingUrl() { return pingUrl(); }
                };
                view(InPersonSigningService.inPersonSigning(envelopes, account, id,
                        InPersonSigningService.makeRecipientViewRequest(hostEmail, hostName, site)).getUrl());
                break;
            }
            case "24":
                read(PermissionCreateService.createNewProfile(new AccountsApi(client), account, text("profileName")));
                break;
            case "25":
                read(PermissionSetUserGroupsService.permissionSetUserGroups(client, text("groupId"), text("profileId"), account));
                break;
            case "26":
                read(PermissionChangeSingleSettingService.permissionChangeSingleSetting(
                        new AccountsApi(client), account, text("profileId")));
                break;
            case "27":
                PermissionDeleteService.permissionDelete(new AccountsApi(client), account, text("profileId"));
                read(json.createObjectNode());
                break;
            case "28":
                sharedAccess();
                break;
            case "22": {
                String draft = EmbeddedSendingService.createEnvelopeWithDraftStatus(envelopes, email, name,
                        form.getCcEmail(), form.getCcName(), EnvelopeHelpers.ENVELOPE_STATUS_CREATED, form, account)
                        .getEnvelopeId();
                made(draft);
                view(EmbeddedSendingService.createSenderView(envelopes, account, draft,
                        text("returnUrl"), text("startingView")).getUrl());
                break;
            }
            case "23":
                view(EmbeddedConsoleService.createConsoleView(envelopes, text("returnUrl"), envelopeId,
                        text("startingView"), account).getUrl());
                break;
            case "21":
                made(envelopes.createEnvelope(account, SetDocumentVisibilityService.makeEnvelope(
                        email, name, secondEmail, secondName, form.getCcEmail(), form.getCcName(), pdf,
                        "World_Wide_Corp_Battle_Plan_Trafalgar.docx", "doc_1.html")).getEnvelopeId());
                break;
            case "1": {
                String clientId = "1000";
                String made = EmbeddedSigningService.createEnvelope(client, account, EmbeddedSigningService.makeEnvelope(
                        email, name, clientId, 20, 10, "World_Wide_Corp_lorem.pdf", "Lorem Ipsum"));
                made(made);
                view(EmbeddedSigningService.embeddedSigning(client, account, made,
                        EmbeddedSigningService.makeRecipientViewRequest(email, name, clientId, text("returnUrl"), pingUrl())).getUrl());
                break;
            }
            case "2":
                made(SigningViaEmailService.signingViaEmail(envelopes, account, SigningViaEmailService.makeEnvelope(
                        email, name, form.getCcEmail(), form.getCcName(), EnvelopeHelpers.ENVELOPE_STATUS_SENT, form))
                        .getEnvelopeId());
                break;
            case "3":
                // The text of the answer.
                made(json.readTree(SendBinaryDocsService.sendBinaryDocs(form, name, email, form.getCcName(),
                        form.getCcEmail(), text("basePath"), account, text("token"))).path("envelopeId").textValue());
                break;
            case "4":
                read(ListEnvelopesServices.listEnvelopes(envelopes, account));
                break;
            case "5":
                read(EnvelopeInfoService.envelopeInfo(envelopes, account, envelopeId));
                break;
            case "6":
                read(EnvelopeRecipientsService.envelopeRecipients(envelopes, account, envelopeId));
                break;
            case "7":
                read(EnvelopeDocsService.envelopeDocs(envelopes, account, envelopeId));
                break;
            case "8":
                read(new Download().get());
                break;
            case "9":
                read(GetTabValuesService.getTabValues(envelopes, account, envelopeId));
                break;
            case "10": {
                String made = SetTabValuesService.createEnvelope(
                        envelopes, account, SetTabValuesService.makeEnvelope(email, name)).getEnvelopeId();
                made(made);
                view(SetTabValuesService.createRecipientView(envelopes, account, made,
                        SetTabValuesService.makeRecipientViewRequest(email, name, text("returnUrl"), pingUrl())).getUrl());
                break;
            }
            case "11":
                made(AccessCodeAuthenticationService.accessCodeAuthentication(envelopes, account,
                        AccessCodeAuthenticationService.createEnvelope(name, email, text("accessCode"))).getEnvelopeId());
                break;
            case "12":
                read(EnvelopeCustomFieldValuesService.envelopeCustomFieldValues(envelopes, account, envelopeId));
                break;
            case "13":
                read(deleteOrRestore(text("folderName")));
                break;
            // Not an example: signxline's own check of the SDK.
            case "settings": {
                AccountsApi accounts = new AccountsApi(client);
                AccountSettingsInformation before = accounts.listSettings(account);
                accounts.updateSettings(account, before);
                AccountSettingsInformation change = new AccountSettingsInformation();
                change.setSignDateFormat(text("signDateFormat"));
                accounts.updateSettings(account, change);
                ObjectNode data = json.createObjectNode();
                data.set("before", json.valueToTree(before));
                data.set("after", json.valueToTree(accounts.listSettings(account)));
                read(data);
                break;
            }
            default:
                throw new Refused("no driver for scenario " + scenario);
        }
    }

    /** The example has two pages: one deletes, and one restores to a folder that the person names. */
    private Object deleteOrRestore(String folderName) throws Exception {
        if (folderName == null) {
            return DeleteRestoreEnvelopeService.deleteEnvelope(client, account, envelopeId);
        }
        Folder folder = DeleteRestoreEnvelopeService.getFolderIdByName(
                DeleteRestoreEnvelopeService.getFolders(client, account).getFolders(), folderName);
        if (folder == null) {
            throw new Refused("the example finds no folder " + folderName);
        }
        return DeleteRestoreEnvelopeService.moveEnvelopeToFolder(
                client, account, envelopeId, folder.getFolderId(), DeleteRestoreEnvelopeService.RECYCLE_BIN_FOLDER_ID);
    }

    /**
     * The page itself, which asks nobody else. Only it knows the name and the type
     * of what it downloads; the service gives the bytes alone.
     */
    private final class Download extends EG007ControllerEnvelopeGetDoc {
        Download() {
            super(null, new Session(), new User());
        }

        ObjectNode get() throws Exception {
            user.setAccessToken(text("token"));
            session.setBasePath(text("basePath"));
            session.setAccountId(account);
            session.setEnvelopeId(envelopeId);
            // What the page before has kept.
            List<EnvelopeDocumentInfo> documents = new ArrayList<>();
            for (JsonNode item : given.path("documents")) {
                documents.add(new EnvelopeDocumentInfo(item.path("name").textValue(), item.path("type").textValue(),
                        item.path("documentId").textValue()));
            }
            session.setEnvelopeDocuments(documents);
            WorkArguments args = new WorkArguments();
            args.setDocSelect(text("documentId"));

            ObjectNode data = json.createObjectNode();
            ByteArrayOutputStream content = new ByteArrayOutputStream();
            doWork(args, new ModelMap(), response(data, content));
            return data.put("base64", content.toByteArray());
        }

        /** Keeps what the page answers a browser. */
        private HttpServletResponse response(ObjectNode data, ByteArrayOutputStream content) {
            ServletOutputStream stream = new ServletOutputStream() {
                @Override
                public void write(int part) {
                    content.write(part);
                }

                @Override
                public boolean isReady() {
                    return true;
                }

                @Override
                public void setWriteListener(WriteListener listener) {
                    throw new UnsupportedOperationException();
                }
            };
            Class<?>[] types = {HttpServletResponse.class};
            return (HttpServletResponse) Proxy.newProxyInstance(Driver.class.getClassLoader(), types, (self, method, args) -> {
                switch (method.getName()) {
                    case "getOutputStream":
                        return stream;
                    case "setContentType":
                        data.put("mimetype", (String) args[0]);
                        return null;
                    case "setHeader":
                        data.put("docName", ((String) args[1]).replaceFirst("^inline;filename=", ""));
                        return null;
                    case "setContentLength":
                    case "flushBuffer":
                        return null;
                    default:
                        throw new UnsupportedOperationException(method.getName());
                }
            });
        }
    }

    /** What the driver itself has to say. */
    private static final class Refused extends Exception {
        Refused(String message) {
            super(message);
        }
    }

    public static void main(String[] args) throws Exception {
        ObjectNode said;
        int status = 0;
        try {
            Driver driver = new Driver(args[1]);
            driver.run(args[0]);
            said = driver.answer;
        } catch (ApiException error) {
            said = new ObjectMapper().createObjectNode().put("error", error.getCode() + " " + error.getResponseBody());
            status = 1;
        } catch (Throwable error) {
            // Also a class that can't be loaded, which is no Exception.
            said = new ObjectMapper().createObjectNode().put("error", error instanceof Refused ? error.getMessage() : error.toString());
            status = 1;
        }
        System.out.println(said);
        System.exit(status);
    }
}
