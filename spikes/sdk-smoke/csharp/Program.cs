// signxline SDK smoke kit, C# client: the JWT grant and userinfo through
// DocuSign's C# SDK (DocuSign.eSign.dll, MIT), run as a test client against
// signxline. While D-0007 accepts only RS256, the grant is expected to be
// refused with invalid_grant. Final line, one of:
//   SMOKE csharp EXPECTED-REFUSAL invalid_grant  (what D-0007 expects; never a pass)
//   SMOKE csharp UNEXPECTED-PASS                 (the grant succeeded)
//   SMOKE csharp FAIL <reason>                   (anything else)
// It never prints a token or a key.

using System;
using System.Collections.Generic;
using System.IO;
using System.Text.Json;
using System.Text.RegularExpressions;
using DocuSign.eSign.Client;

namespace SdkSmoke
{
    internal static class Program
    {
        private const string Lang = "csharp";
        private const string OAuthHost = "account-d.docusign.com";
        private const string KeyFile = "/state/jwt/jwt.key";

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
            try
            {
                byte[] key = File.ReadAllBytes(KeyFile);
                var api = new DocuSignClient("https://demo.docusign.net/restapi");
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

        /// The HTTP status and the OAuth `error` code of a failed call, read
        /// from the SDK's ApiException by reflection (ErrorCode,
        /// ErrorContent), else the exception types; never the body as a whole.
        private static (string, string) Describe(Exception e)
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
            var m = Regex.Match((text ?? "") + " " + (e.Message ?? ""), "\"error\"\\s*:\\s*\"([a-z_]+)\"");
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
