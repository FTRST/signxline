using System;
using System.Collections.Generic;
using System.IO;
using System.Linq;
using DocuSign.CodeExamples.Models;
using ESignature.Examples;
using Newtonsoft.Json;
using Newtonsoft.Json.Linq;
using Newtonsoft.Json.Serialization;

sealed class Driver
{
    const string Source = "/source/launcher-csharp/";
    const string Pdf = Source + "World_Wide_Corp_lorem.pdf";
    const string Plan = Source + "World_Wide_Corp_Battle_Plan_Trafalgar.docx";
    const string Salary = Source + "World_Wide_Corp_salary.docx";

    internal static string Serialize(object result) => JsonConvert.SerializeObject(result, new JsonSerializerSettings
    {
        ContractResolver = new CamelCasePropertyNamesContractResolver(),
        NullValueHandling = NullValueHandling.Ignore
    });

    readonly JObject page;
    readonly string token, basePath, account, id;

    Driver(string text)
    {
        page = JObject.Parse(text);
        token = (string)page["token"];
        basePath = (string)page["basePath"];
        account = (string)page["account"];
        id = (string)page["envelopeId"];
    }

    object Read(object data) => new { envelopeId = id, data };

    static object View((string envelopeId, string url) result) => new { result.envelopeId, result.url };

    // GetDocuments is public, but its declaring class is internal to the launcher.
    internal static Func<string, string, string, string, EnvelopeDocuments> DocumentReader() =>
        typeof(ListEnvelopeDocuments).Assembly
            .GetType("ESignature.Examples.ListEnvelopeDocumentsHelpers", throwOnError: true)
            .GetMethod("GetDocuments")
            .CreateDelegate<Func<string, string, string, string, EnvelopeDocuments>>();

    internal static object Documents(EnvelopeDocuments list) => new
    {
        envelopeId = list.EnvelopeId,
        data = new
        {
            envelopeId = list.EnvelopeId,
            // The first two entries are download options added by the example.
            envelopeDocuments = list.Documents.Skip(2)
        }
    };

    object Download()
    {
        var documents = page["documents"].ToObject<List<GetDocumentFromEnvelope.EnvelopeDocItem>>();
        var (stream, mimetype, docName) = GetDocumentFromEnvelope.DownloadDocument(
            token, basePath, account, id, documents, (string)page["documentId"]);
        using (stream)
        using (var bytes = new MemoryStream())
        {
            stream.CopyTo(bytes);
            return Read(new { base64 = bytes.ToArray(), mimetype, docName });
        }
    }

    object Shared()
    {
        string principal = (string)page["userId"];
        switch ((string)page["step"])
        {
            case "invite":
                string address = (string)page["email"];
                try
                {
                    var found = SharedAccess.GetUserInfo(token, basePath, account, address);
                    if (found != null) return Read(found);
                }
                catch (ArgumentNullException error) when (error.StackTrace.Contains("Int64.Parse"))
                {
                    return Read(new { missingReset = true });
                }
                return Read(SharedAccess.ShareAccess(token, basePath, account, (string)page["accessCode"],
                    address, (string)page["userName"]).NewUsers.First());
            case "list":
                return Read(SharedAccess.GetEnvelopesListStatus(token, basePath, account, principal));
            default:
                try
                {
                    SharedAccess.CreateUserAuthorization(token, basePath, account, principal, (string)page["agentUserId"]);
                    return Read(new { });
                }
                catch (DocuSign.eSign.Client.ApiException error)
                {
                    var body = JObject.Parse(error.ErrorContent.ToString());
                    return Read(new { status = error.ErrorCode, errorCode = (string)body["errorCode"] });
                }
        }
    }

    object Move()
    {
        var name = (string)page["folderName"];
        if (name == null)
            return Read(DeleteRestoreEnvelope.DeleteEnvelope(token, basePath, account, id));
        var folders = DeleteRestoreEnvelope.GetFolders(token, basePath, account);
        var folder = DeleteRestoreEnvelope.GetFolderByName(folders.Folders, name)
            ?? throw new Exception($"the example finds no folder {name}");
        return Read(DeleteRestoreEnvelope.MoveEnvelopeToFolder(
            token, basePath, account, id, folder.FolderId, "recyclebin"));
    }

    object Run(string scenario)
    {
        var email = (string)page["signer"]?["email"];
        var name = (string)page["signer"]?["name"];
        var ccEmail = (string)page["copy"]?["email"];
        var ccName = (string)page["copy"]?["name"];
        var secondName = (string)page["second"]?["name"];
        var secondEmail = (string)page["second"]?["email"];
        var returnUrl = (string)page["returnUrl"];
        string PingUrl() => new Uri(new Uri(returnUrl), "/").ToString();

        switch (scenario)
        {
            case "1":
                return View(EmbeddedSigningCeremony.SendEnvelopeForEmbeddedSigning(
                    email, name, "1000", token, basePath, account, Pdf, returnUrl, PingUrl()));
            case "2":
                return new { envelopeId = SigningViaEmail.SendEnvelopeViaEmail(
                    email, name, ccEmail, ccName, token, basePath, account, Plan, Pdf, "sent") };
            case "3":
                var sent = CreateEnvelopeWithMultipleDocumentTypes.CreateAndSendEnvelope(
                    email, name, ccEmail, ccName, Plan, Pdf, token, basePath, account);
                if (!sent.statusOk)
                    throw new Exception($"{sent.errorCode}: {sent.errorMessage ?? sent.webEx?.Message}");
                return new { sent.envelopeId };
            case "4":
                return Read(ListAccountEnvelopes.ListAllEnvelope(token, basePath, account));
            case "5":
                return Read(GetEnvelopeInformation.GetEnvelope(token, basePath, account, id));
            case "6":
                return Read(ListEnvelopeRecipients.GetRecipients(token, basePath, account, id));
            case "7":
                return Documents(DocumentReader()(token, basePath, account, id));
            case "8":
                return Download();
            case "9":
                return Read(GetEnvelopeTabData.GetEnvelopeFormData(token, basePath, account, id));
            case "10":
                return View(SetEnvelopeTabValue.CreateEnvelopeAndUpdateTabData(
                    email, name, "1000", token, basePath, account, Salary, returnUrl, PingUrl()));
            case "11":
                return new { envelopeId = RecipientAuthAccessCode.CreateEnvelopeWithRecipientUsingAccessCodeAuth(
                    email, name, token, basePath, account, (string)page["accessCode"]) };
            case "12":
                return Read(GetCustomFields.ListAllCustomFieldsForEnvelope(token, basePath, account, id));
            case "13":
                return Move();
            case "14":
                return Read(SendBulkEnvelopes.GetStatus(name, email, ccName, ccEmail, secondName, secondEmail,
                    (string)page["copy2"]["name"], (string)page["copy2"]["email"],
                    token, basePath, account, Pdf, "true", "Bulk signatures"));
            case "15":
                return new { envelopeId = PauseSignatureWorkflow.PauseWorkflow(
                    email, name, secondEmail, secondName, token, basePath, account).EnvelopeId };
            case "16":
                return new { envelopeId = UnpauseSignatureWorkflow.UnpauseWorkflow(token, basePath, account, id).EnvelopeId };
            case "17":
                return new { envelopeId = ConditionalRecipientsWorkflow.SendEnvelope(token, basePath, account,
                    email, name, secondEmail, secondName,
                    (string)page["alternate"]["email"], (string)page["alternate"]["name"]).EnvelopeId };
            case "18":
                var date = DateTime.ParseExact((string)page["date"], "yyyy-MM-dd", System.Globalization.CultureInfo.InvariantCulture);
                return new { envelopeId = ScheduledSending.ScheduleEnvelope(email, name, token, basePath, account, Pdf, date) };
            case "19":
                return new { envelopeId = DelayedRouting.SendEnvelopeWithDelayedRouting(
                    email, name, secondEmail, secondName, token, basePath, account, Pdf, 12) };
            case "20":
                return new { url = InPersonSigning.SendEnvelopeForInPersonSigning(
                    (string)page["host"]["email"], (string)page["host"]["name"], name,
                    token, basePath, account, Pdf, returnUrl, PingUrl()) };
            case "37":
                return new { envelopeId = RecipientAuthPhone.CreateEnvelopeWithRecipientUsingPhoneAuth(
                    email, name, token, basePath, account, "1", (string)page["phoneNumber"], Pdf) };
            case "38":
                return new { envelopeId = SmsDelivery.SendRequestViaSms(token, basePath, account,
                    name, "1", (string)page["phoneNumber"], ccName, "1", (string)page["ccPhoneNumber"],
                    Plan, Pdf, "sent", "SMS") };
            case "39":
                return new { envelopeId = MultipleDelivery.SendRequestByMultipleChannels(token, basePath, account,
                    MultipleDelivery.MakeEnvelope(name, email, "1", (string)page["phoneNumber"],
                        ccName, ccEmail, "1", (string)page["ccPhoneNumber"], Plan, Pdf, "sent", "SMS")) };
            case "34":
                return Read(CreateBrand.Create((string)page["brandName"], (string)page["defaultBrandLanguage"],
                    token, basePath, account));
            case "35":
                return new { envelopeId = ApplyBrandToEnvelope.CreateEnvelopeWithBranding(
                    email, name, (string)page["brandId"], token, basePath, account, "sent", Pdf).EnvelopeId };
            case "36":
                return new { envelopeId = ApplyBrandToTemplate.CreateEnvelopeFromTemplateWithBrand(
                    email, name, ccEmail, ccName, (string)page["brandId"], (string)page["templateId"],
                    token, basePath, account, "sent").EnvelopeId };
            case "29":
                var template = CreateNewTemplate.CreateTemplate(token, basePath, account, Pdf);
                return Read(new { template.templateId, template.createdNewTemplate, templateName = template.resultsTemplateName });
            case "30":
                return new { envelopeId = CreateEnvelopeFromTemplate.SendEnvelopeFromTemplate(
                    email, name, ccEmail, ccName, token, basePath, account, (string)page["templateId"]) };
            case "31":
                return new { url = CreateEnvelopeUsingCompositeTemplate.CreateEnvelopeFromCompositeTemplate(
                    email, name, ccEmail, ccName, token, basePath, account, "Avocados", "20",
                    returnUrl, "1000", (string)page["templateId"]) };
            case "32":
                return View(SetTemplateTabValues.CreateEnvelopeFromTempalteAndUpdateTabValues(
                    email, name, ccEmail, ccName, "1000", token, basePath, account,
                    (string)page["templateId"], returnUrl, PingUrl()));
            case "33":
                // The example reads order_form.html relative to the launcher.
                Directory.SetCurrentDirectory(Source);
                try
                {
                    return new { url = ResponsiveSigning.CreateEnvelopeFromHtml(
                        email, name, ccEmail, ccName, "1000", token, basePath, account, returnUrl, PingUrl()) };
                }
                catch (DocuSign.eSign.Client.ApiException error)
                {
                    return Read(JObject.Parse(error.ErrorContent.ToString()));
                }
            case "24":
                // The form posts the name and a hidden AllowApiAccess. The other switches keep their defaults.
                var role = new CreatePermissionProfile.AccountRoleSettingsExtension
                {
                    PowerFormRole = "admin", VaultingMode = "none", AllowedTemplateAccess = "share",
                    AllowedAddressBookAccess = "personalAndShared", SigningUiVersion = "2",
                    UseNewDocuSignExperienceInterface = "1", EnableSequentialSigningInterface = "True",
                    AllowTaggingInSendAndCorrect = "True", AllowBulkSending = "False",
                    AllowEnvelopeSending = "False", AllowSignerAttachments = "False",
                    AllowApiAccess = "False", AllowApiAccessToAccount = "False",
                    AllowApiSequentialSigning = "False", EnableApiRequestLogging = "False",
                    AllowApiSendingOnBehalfOfOthers = "False", AllowWetSigningOverride = "False",
                    EnableRecipientViewingNotifications = "False", UseNewSendingInterface = "False",
                    ReceiveCompletedSelfSignedDocumentsAsEmailLinks = "False", AllowDocuSignDesktopClient = "False",
                    AllowSendersToSetRecipientEmailLanguage = "False", AllowVaulting = "False",
                    AllowedToBeEnvelopeTransferRecipient = "False", EnableTransactionPointIntegration = "False"
                };
                return Read(CreatePermissionProfile.Create((string)page["profileName"], role, token, basePath, account));
            case "25":
                return Read(SetUserGroupPermission.GetGroupInformation(
                    (string)page["profileId"], (string)page["groupId"], token, basePath, account));
            case "26":
                return Read(ChangePermissionSingleSetting.UpdatePermissionProfile(
                    (string)page["profileId"], token, basePath, account));
            case "27":
                DeletePermission.DeletePermissionProfile((string)page["profileId"], token, basePath, account);
                return Read(new { });
            case "28":
                return Shared();
            case "22":
                return new { url = EmbeddedSending.SendEnvelopeUsingEmbeddedSending(
                    email, name, ccEmail, ccName, Plan, Pdf, token, basePath, account, (string)page["startingView"], returnUrl) };
            case "23":
                return new { url = ShowEmbeddedConsole.CreateEmbeddedConsoleView(
                    token, basePath, account, (string)page["startingView"], returnUrl, id) };
            case "21":
                return new { envelopeId = SetDocumentVisibility.SendEnvelopeWithEnvelopeVisibility(
                    email, name, secondEmail, secondName, ccEmail, ccName,
                    token, basePath, account, Pdf, Plan, Source + "doc_1.html") };
            // Not an example: signxline's own check of the SDK.
            case "settings":
                var client = new DocuSign.eSign.Client.DocuSignClient(basePath);
                client.Configuration.DefaultHeader.Add("Authorization", "Bearer " + token);
                var accounts = new DocuSign.eSign.Api.AccountsApi(client);
                var before = accounts.ListSettings(account);
                accounts.UpdateSettings(account, before);
                accounts.UpdateSettings(account, new DocuSign.eSign.Model.AccountSettingsInformation
                    { SignDateFormat = (string)page["signDateFormat"] });
                return new { data = new { before, after = accounts.ListSettings(account) } };
            default:
                throw new Exception($"no driver for scenario {scenario}");
        }
    }

    public static int Main(string[] args)
    {
        var output = Console.Out;
        Console.SetOut(Console.Error);
        var suite = args[0] == "suite";
        var name = args[1];
        try
        {
            object result;
            if (suite)
            {
                new Suite().Run(name);
                result = new { name, result = "pass" };
            }
            else
            {
                result = new Driver(args[2]).Run(name);
            }
            output.WriteLine(Serialize(result));
            return 0;
        }
        catch (Exception exception)
        {
            var error = exception.GetBaseException().Message;
            output.WriteLine(JsonConvert.SerializeObject(suite ? (object)new { name, result = "fail", error } : new { error }));
            return 1;
        }
    }
}
