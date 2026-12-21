// signxline SDK smoke kit, C# client: the JWT grant, userinfo and the
// envelope calls of Plan 1.3 through DocuSign's C# SDK (DocuSign.eSign.dll,
// MIT), run as a test client against signxline. While D-0007 accepts only
// RS256, the grant is expected to be refused with invalid_grant, so the
// envelope calls use an access token that the kit's plain-HTTP code flow got
// (codeflow.py, `handoff`). Two result lines. The grant, one of:
//   SMOKE csharp EXPECTED-REFUSAL invalid_grant  (what D-0007 expects; never a pass)
//   SMOKE csharp UNEXPECTED-PASS                 (the grant succeeded)
//   SMOKE csharp FAIL <reason>                   (anything else)
// The envelope calls: `SMOKE csharp-envelopes PASS` or `... FAIL <reason>`.
// It never prints a token or a key.

using System;
using System.Collections.Generic;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Text;
using System.Text.Json;
using System.Text.RegularExpressions;
using DocuSign.eSign.Api;
using DocuSign.eSign.Client;
using DocuSign.eSign.Model;

namespace SdkSmoke
{
    internal static class Program
    {
        private const string Lang = "csharp";
        private const string OAuthHost = "account-d.docusign.com";
        private const string RestBase = "https://demo.docusign.net/restapi";
        private const string KeyFile = "/state/jwt/jwt.key";
        private const string TokenFile = "/handoff/access_token";

        // The error code of an OAuth answer and of a REST answer. The grant's
        // expected refusal counts only in the OAuth form.
        private const string OAuthCode = "\"error\"\\s*:\\s*\"([a-z_]+)\"";
        private const string RestCode = "\"errorCode\"\\s*:\\s*\"([A-Za-z_]+)\"";

        private static readonly JsonSerializerOptions Fields = new JsonSerializerOptions { IncludeFields = true };

        private static int Finish(string result, int code)
        {
            Console.WriteLine($"SMOKE {Lang} {result}");
            return code;
        }

        private static int Main()
        {
            string clientId = Environment.GetEnvironmentVariable("SMOKE_CLIENT_ID");
            string userId = Environment.GetEnvironmentVariable("SMOKE_USER_A_ID");
            string accountId = Environment.GetEnvironmentVariable("SMOKE_ACCOUNT_ID");
            if (string.IsNullOrEmpty(clientId) || string.IsNullOrEmpty(userId) || string.IsNullOrEmpty(accountId))
            {
                return Finish("FAIL the run's IDs are not set", 1);
            }
            int grant = Grant(clientId, userId, accountId);
            int envelopes = EnvelopeCalls(accountId);
            return grant != 0 ? grant : envelopes;
        }

        /// The JWT grant (and userinfo, should it succeed), with its line.
        private static int Grant(string clientId, string userId, string accountId)
        {
            try
            {
                byte[] key = File.ReadAllBytes(KeyFile);
                var api = new DocuSignClient(RestBase);
                api.SetOAuthBasePath(OAuthHost);

                string access;
                try
                {
                    var token = api.RequestJWTUserToken(clientId, userId, OAuthHost, key, 1,
                        new List<string> { "signature", "impersonation" });
                    access = FindString(token, "access_token", "accesstoken");
                }
                catch (Exception e)
                {
                    var (status, error) = Describe(e);
                    if (error == "invalid_grant")
                    {
                        Console.WriteLine($"jwt grant: refused, HTTP {status} invalid_grant (expected while D-0007 accepts RS256 only)");
                        return Finish("EXPECTED-REFUSAL invalid_grant", 0);
                    }
                    return Finish($"FAIL jwt grant: HTTP {status} {error}", 1);
                }

                // The grant succeeded, which D-0007 does not expect. Report what
                // userinfo says, then UNEXPECTED-PASS.
                Console.WriteLine("jwt grant: succeeded (an access token came back; not printed)");
                if (string.IsNullOrEmpty(access))
                {
                    Console.WriteLine("jwt grant: no access_token could be read from the answer");
                }
                else
                {
                    try
                    {
                        var info = api.GetUserInfo(access);
                        string sub = FindString(info, "sub");
                        bool listed = JsonSerializer.Serialize(info, Fields).Contains(accountId);
                        Console.WriteLine($"userinfo: sub is user A: {sub == userId}; seeded account listed: {listed}");
                    }
                    catch (Exception e)
                    {
                        var (status, error) = Describe(e);
                        Console.WriteLine($"userinfo: failed, HTTP {status} {error}");
                    }
                }
                return Finish("UNEXPECTED-PASS", 1);
            }
            catch (Exception e)
            {
                var (status, error) = Describe(e);
                return Finish($"FAIL unexpected: HTTP {status} {error}", 1);
            }
        }

        /// A failed check of an envelope call; its text is fixed.
        private sealed class CheckFailed : Exception
        {
            public CheckFailed(string reason) : base(reason) { }
        }

        private static void Check(bool ok, string reason)
        {
            if (!ok)
            {
                throw new CheckFailed(reason);
            }
        }

        private static int FinishEnvelopes(string result, int code)
        {
            Console.WriteLine($"SMOKE {Lang}-envelopes {result}");
            return code;
        }

        /// A one-page PDF with an empty page, with a correct cross-reference
        /// table.
        private static byte[] SmokePdf()
        {
            string[] objects =
            {
                "<< /Type /Catalog /Pages 2 0 R >>",
                "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> >>",
            };
            int size = objects.Length + 1;
            var pdf = new StringBuilder("%PDF-1.4\n");
            var xref = new StringBuilder($"xref\n0 {size}\n0000000000 65535 f \n");
            for (int i = 0; i < objects.Length; i++)
            {
                xref.Append(pdf.Length.ToString("D10", CultureInfo.InvariantCulture)).Append(" 00000 n \n");
                pdf.Append($"{i + 1} 0 obj\n{objects[i]}\nendobj\n");
            }
            int start = pdf.Length;
            pdf.Append(xref.ToString())
                .Append($"trailer\n<< /Size {size} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n");
            return Encoding.ASCII.GetBytes(pdf.ToString());
        }

        private static bool Has(EnvelopesInformation list, string id) =>
            list.Envelopes != null && list.Envelopes.Any(e => e.EnvelopeId == id);

        private static bool Moved(FoldersResponse answer, string id) =>
            answer.Envelopes != null && answer.Envelopes.Any(e => e.EnvelopeId == id);

        /// The calls of the Plan 1.3 spec, section 10: a draft with a PDF, sent,
        /// read, listed, its recipients, documents and custom fields, then to
        /// the recycle bin and back; with the token of the kit's code flow as
        /// the bearer header.
        private static int EnvelopeCalls(string accountId)
        {
            string step = "read the code flow's token";
            try
            {
                Check(File.Exists(TokenFile), "there is none; see csharp-token.log");
                string token = File.ReadAllText(TokenFile).Trim();
                Check(token.Length > 0, "it is empty");
                var api = new DocuSignClient(RestBase);
                api.Configuration.AddDefaultHeader("Authorization", "Bearer " + token);
                var envelopes = new EnvelopesApi(api);
                var folders = new FoldersApi(api);
                var byDate = new EnvelopesApi.ListStatusChangesOptions
                {
                    fromDate = DateTime.UtcNow.AddHours(-1)
                        .ToString("yyyy-MM-dd'T'HH:mm:ss'Z'", CultureInfo.InvariantCulture),
                };
                var inBin = new EnvelopesApi.ListStatusChangesOptions { folderIds = "recyclebin" };

                step = "create draft";
                var draft = envelopes.CreateEnvelope(accountId, new EnvelopeDefinition
                {
                    EmailSubject = "SDK smoke",
                    Status = "created",
                    Documents = new List<Document>
                    {
                        new Document
                        {
                            DocumentId = "1",
                            Name = "smoke.pdf",
                            FileExtension = "pdf",
                            DocumentBase64 = Convert.ToBase64String(SmokePdf()),
                        },
                    },
                    Recipients = new Recipients
                    {
                        Signers = new List<Signer>
                        {
                            new Signer
                            {
                                RecipientId = "1",
                                RoutingOrder = "1",
                                Name = "Smoke Signer",
                                Email = "signer@example.test",
                            },
                        },
                    },
                    CustomFields = new CustomFields
                    {
                        TextCustomFields = new List<TextCustomField>
                        {
                            new TextCustomField { Name = "smokeRun", Value = Lang, Show = "true" },
                        },
                    },
                });
                string id = draft.EnvelopeId;
                Check(!string.IsNullOrEmpty(id), "no envelopeId");
                Check(draft.Status == "created", "status is not created");
                Console.WriteLine("create draft: ok");

                step = "send";
                var sent = envelopes.Update(accountId, id, new Envelope { Status = "sent" });
                Check(sent.EnvelopeId == id, "the answer names another envelope");
                Console.WriteLine("send: ok");

                step = "get";
                var read = envelopes.GetEnvelope(accountId, id);
                Check(read.EnvelopeId == id, "the answer names another envelope");
                Check(read.Status == "sent", "status is not sent");
                Console.WriteLine("get: ok, status sent");

                step = "list status changes";
                Check(Has(envelopes.ListStatusChanges(accountId, byDate), id), "the envelope is not listed");
                Console.WriteLine("list status changes from a date: ok");

                step = "list recipients";
                var signers = envelopes.ListRecipients(accountId, id).Signers;
                Check(signers != null && signers.Count == 1 && signers[0].RecipientId == "1", "not the one signer");
                Check(signers[0].Email == "signer@example.test", "not the email sent");
                Check(signers[0].Status == "sent", "the signer is not sent");
                Console.WriteLine("list recipients: ok");

                step = "list documents";
                var documents = envelopes.ListDocuments(accountId, id).EnvelopeDocuments;
                Check(documents != null && documents.Count == 1 && documents[0].DocumentId == "1",
                    "not the one document");
                Check(documents[0].Name == "smoke.pdf", "not the name sent");
                Console.WriteLine("list documents: ok");

                step = "list custom fields";
                var fields = envelopes.ListCustomFields(accountId, id).TextCustomFields;
                Check(fields != null && fields.Count == 1 && fields[0].Name == "smokeRun" && fields[0].Value == Lang,
                    "not the one field");
                Console.WriteLine("list custom fields: ok");

                step = "move to the recycle bin";
                var request = new FoldersRequest { EnvelopeIds = new List<string> { id } };
                Check(Moved(folders.MoveEnvelopes(accountId, "recyclebin", request), id),
                    "the answer does not name the envelope");
                Check(!Has(envelopes.ListStatusChanges(accountId, byDate), id), "the envelope is still listed");
                Check(Has(envelopes.ListStatusChanges(accountId, inBin), id),
                    "the recycle bin does not list the envelope");
                Console.WriteLine("move to the recycle bin: ok");

                step = "move back";
                Check(Moved(folders.MoveEnvelopes(accountId, "sentitems", request), id),
                    "the answer does not name the envelope");
                Check(Has(envelopes.ListStatusChanges(accountId, byDate), id), "the envelope is not listed again");
                // The bin voids an envelope in process, and a restore leaves it voided (D-0004).
                Check(envelopes.GetEnvelope(accountId, id).Status == "voided", "status is not voided");
                Console.WriteLine("move back: ok, voided by the recycle bin (D-0004)");
                return FinishEnvelopes("PASS", 0);
            }
            catch (CheckFailed e)
            {
                return FinishEnvelopes($"FAIL {step}: {e.Message}", 1);
            }
            catch (Exception e)
            {
                var (status, error) = Describe(e, RestCode);
                return FinishEnvelopes($"FAIL {step}: HTTP {status} {error}", 1);
            }
        }

        /// The HTTP status and the OAuth `error` or REST `errorCode` of a
        /// failed call, read from the SDK's ApiException by reflection (ErrorCode,
        /// ErrorContent), else the exception types; never the body as a whole.
        private static (string, string) Describe(Exception e, string pattern = OAuthCode)
        {
            string status = "-";
            string text = null;
            var type = e.GetType();
            var code = type.GetProperty("ErrorCode")?.GetValue(e);
            if (code != null)
            {
                status = code.ToString();
            }
            var content = type.GetProperty("ErrorContent")?.GetValue(e);
            if (content != null)
            {
                text = content.ToString();
            }
            var m = Regex.Match((text ?? "") + " " + (e.Message ?? ""), pattern);
            if (m.Success)
            {
                return (status, m.Groups[1].Value);
            }
            string what = type.Name;
            if (e.InnerException != null)
            {
                what += " caused by " + e.InnerException.GetType().Name;
            }
            return (status, what);
        }

        /// The first string member of `value`, serialised to JSON, whose name
        /// matches one of `names` without case and without '_'. This reads the
        /// SDK's models without naming their C# members.
        private static string FindString(object value, params string[] names)
        {
            if (value == null)
            {
                return null;
            }
            using var doc = JsonDocument.Parse(JsonSerializer.Serialize(value, Fields));
            if (doc.RootElement.ValueKind != JsonValueKind.Object)
            {
                return null;
            }
            foreach (var p in doc.RootElement.EnumerateObject())
            {
                string name = p.Name.Replace("_", "").ToLowerInvariant();
                foreach (var wanted in names)
                {
                    if (name == wanted.Replace("_", "").ToLowerInvariant() && p.Value.ValueKind == JsonValueKind.String)
                    {
                        return p.Value.GetString();
                    }
                }
            }
            return null;
        }
    }
}
