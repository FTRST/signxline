// signxline SDK smoke kit, Java client: the JWT grant and userinfo through
// DocuSign's Java SDK (docusign-esign-java, MIT), run as a test client
// against signxline. Prints one final line, `SMOKE java PASS` or
// `SMOKE java FAIL <reason>`. It never prints a token or a key.

import com.docusign.esign.client.ApiClient;
import com.docusign.esign.client.ApiException;
import com.docusign.esign.client.auth.OAuth;

import java.nio.file.Files;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

public final class Smoke {
    private static final String LANG = "java";
    private static final String OAUTH_HOST = "account-d.docusign.com";
    private static final String KEY_FILE = "/state/jwt/jwt.key";
    private static final Pattern ERROR = Pattern.compile("\"error\"\\s*:\\s*\"([a-z_]+)\"");

    private Smoke() {}

    private static void finish(String result, int code) {
        System.out.println("SMOKE " + LANG + " " + result);
        System.out.flush();
        System.exit(code);
    }

    /** The HTTP status and the OAuth error code of a failed call, or the
     *  exception's type and its root cause's; never the body as a whole. */
    private static String describe(Exception e) {
        if (e instanceof ApiException) {
            ApiException a = (ApiException) e;
            String body = a.getResponseBody();
            Matcher m = ERROR.matcher(body == null ? "" : body);
            return "HTTP " + a.getCode() + " " + (m.find() ? m.group(1) : "no error code");
        }
        Throwable root = e;
        while (root.getCause() != null) {
            root = root.getCause();
        }
        String text = e.getClass().getSimpleName();
        if (root != e) {
            text += " caused by " + root.getClass().getSimpleName();
        }
        return text;
    }

    private static String env(String name) {
        String value = System.getenv(name);
        if (value == null || value.isEmpty()) {
            finish("FAIL " + name + " is not set", 1);
        }
        return value;
    }

    public static void main(String[] args) {
        String clientId = env("SMOKE_CLIENT_ID");
        String userId = env("SMOKE_USER_A_ID");
        String accountId = env("SMOKE_ACCOUNT_ID");
        try {
            byte[] key = Files.readAllBytes(Paths.get(KEY_FILE));
            ApiClient api = new ApiClient("https://demo.docusign.net/restapi");
            api.setOAuthBasePath(OAUTH_HOST);

            String access = null;
            try {
                OAuth.OAuthToken token = api.requestJWTUserToken(
                        clientId, userId, Arrays.asList("signature", "impersonation"), key, 3600L);
                access = token == null ? null : token.getAccessToken();
            } catch (Exception e) {
                finish("FAIL jwt grant: " + describe(e), 1);
            }
            if (access == null || access.isEmpty()) {
                finish("FAIL jwt grant: no access_token in the answer", 1);
            }
            System.out.println("jwt grant: ok (an access token came back; not printed)");

            OAuth.UserInfo info = null;
            try {
                info = api.getUserInfo(access);
            } catch (Exception e) {
                finish("FAIL userinfo: " + describe(e), 1);
            }
            List<String> accounts = new ArrayList<>();
            if (info.getAccounts() != null) {
                for (var a : info.getAccounts()) {
                    accounts.add(a.getAccountId());
                }
            }
            if (!userId.equals(info.getSub())) {
                finish("FAIL userinfo: sub is not user A", 1);
            }
            if (!accounts.contains(accountId)) {
                finish("FAIL userinfo: the seeded account is not listed", 1);
            }
            System.out.println("userinfo: sub is user A; " + accounts.size()
                    + " account(s), the seeded one among them");
            finish("PASS", 0);
        } catch (Exception e) {
            finish("FAIL unexpected " + describe(e), 1);
        }
    }
}
