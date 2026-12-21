// signxline SDK smoke kit, Java client: the JWT grant, userinfo and the
// envelope calls of Plan 1.3 through DocuSign's Java SDK
// (docusign-esign-java, MIT), run as a test client against signxline. Prints
// one final line, `SMOKE java PASS` or `SMOKE java FAIL <reason>`. It never
// prints a token or a key.

import com.docusign.esign.api.EnvelopesApi;
import com.docusign.esign.api.FoldersApi;
import com.docusign.esign.client.ApiClient;
import com.docusign.esign.client.ApiException;
import com.docusign.esign.client.auth.OAuth;
import com.docusign.esign.model.CustomFields;
import com.docusign.esign.model.Document;
import com.docusign.esign.model.Envelope;
import com.docusign.esign.model.EnvelopeDefinition;
import com.docusign.esign.model.EnvelopeSummary;
import com.docusign.esign.model.EnvelopesInformation;
import com.docusign.esign.model.FoldersRequest;
import com.docusign.esign.model.FoldersResponse;
import com.docusign.esign.model.Recipients;
import com.docusign.esign.model.Signer;
import com.docusign.esign.model.TextCustomField;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Paths;
import java.time.Instant;
import java.time.temporal.ChronoUnit;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Base64;
import java.util.List;
import java.util.regex.Matcher;
import java.util.regex.Pattern;

public final class Smoke {
    private static final String LANG = "java";
    private static final String OAUTH_HOST = "account-d.docusign.com";
    private static final String KEY_FILE = "/state/jwt/jwt.key";
    private static final Pattern ERROR = Pattern.compile("\"error(?:Code)?\"\\s*:\\s*\"([A-Za-z_]+)\"");

    private Smoke() {}

    private static void finish(String result, int code) {
        System.out.println("SMOKE " + LANG + " " + result);
        System.out.flush();
        System.exit(code);
    }

    /** The HTTP status and the OAuth or REST error code of a failed call, or the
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

    /** A failed check of an envelope call; its text is fixed. */
    private static final class CheckFailed extends Exception {
        CheckFailed(String reason) {
            super(reason);
        }
    }

    private static void check(boolean ok, String reason) throws CheckFailed {
        if (!ok) {
            throw new CheckFailed(reason);
        }
    }

    /** A one-page PDF with an empty page, with a correct cross-reference table. */
    private static byte[] smokePdf() {
        String[] objects = {
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << >> >>",
        };
        int size = objects.length + 1;
        StringBuilder pdf = new StringBuilder("%PDF-1.4\n");
        StringBuilder xref = new StringBuilder("xref\n0 " + size + "\n0000000000 65535 f \n");
        for (int i = 0; i < objects.length; i++) {
            xref.append(String.format("%010d 00000 n \n", pdf.length()));
            pdf.append(i + 1).append(" 0 obj\n").append(objects[i]).append("\nendobj\n");
        }
        int start = pdf.length();
        pdf.append(xref).append("trailer\n<< /Size ").append(size)
                .append(" /Root 1 0 R >>\nstartxref\n").append(start).append("\n%%EOF\n");
        return pdf.toString().getBytes(StandardCharsets.US_ASCII);
    }

    private static boolean listed(EnvelopesInformation list, String id) {
        if (list.getEnvelopes() != null) {
            for (Envelope e : list.getEnvelopes()) {
                if (id.equals(e.getEnvelopeId())) {
                    return true;
                }
            }
        }
        return false;
    }

    private static boolean moved(FoldersResponse answer, String id) {
        if (answer.getEnvelopes() != null) {
            for (EnvelopeSummary e : answer.getEnvelopes()) {
                if (id.equals(e.getEnvelopeId())) {
                    return true;
                }
            }
        }
        return false;
    }

    /** The calls of the Plan 1.3 spec, section 10: a draft with a PDF, sent,
     *  read, listed, its recipients, documents and custom fields, then to the
     *  recycle bin and back. */
    private static void envelopeCalls(ApiClient api, String accountId) {
        String step = "create draft";
        try {
            EnvelopesApi envelopes = new EnvelopesApi(api);
            FoldersApi folders = new FoldersApi(api);
            EnvelopesApi.ListStatusChangesOptions byDate = envelopes.new ListStatusChangesOptions();
            byDate.setFromDate(
                    Instant.now().minusSeconds(3600).truncatedTo(ChronoUnit.SECONDS).toString());
            EnvelopesApi.ListStatusChangesOptions inBin = envelopes.new ListStatusChangesOptions();
            inBin.setFolderIds("recyclebin");

            Document document = new Document();
            document.setDocumentId("1");
            document.setName("smoke.pdf");
            document.setFileExtension("pdf");
            document.setDocumentBase64(Base64.getEncoder().encodeToString(smokePdf()));
            Signer signer = new Signer();
            signer.setRecipientId("1");
            signer.setRoutingOrder("1");
            signer.setName("Smoke Signer");
            signer.setEmail("signer@example.test");
            Recipients recipients = new Recipients();
            recipients.setSigners(Arrays.asList(signer));
            TextCustomField field = new TextCustomField();
            field.setName("smokeRun");
            field.setValue(LANG);
            field.setShow("true");
            CustomFields customFields = new CustomFields();
            customFields.setTextCustomFields(Arrays.asList(field));
            EnvelopeDefinition definition = new EnvelopeDefinition();
            definition.setEmailSubject("SDK smoke");
            definition.setStatus("created");
            definition.setDocuments(Arrays.asList(document));
            definition.setRecipients(recipients);
            definition.setCustomFields(customFields);
            EnvelopeSummary draft = envelopes.createEnvelope(accountId, definition);
            String id = draft.getEnvelopeId();
            check(id != null && !id.isEmpty(), "no envelopeId");
            check("created".equals(draft.getStatus()), "status is not created");
            System.out.println("create draft: ok");

            step = "send";
            Envelope send = new Envelope();
            send.setStatus("sent");
            check(id.equals(envelopes.update(accountId, id, send).getEnvelopeId()),
                    "the answer names another envelope");
            System.out.println("send: ok");

            step = "get";
            Envelope read = envelopes.getEnvelope(accountId, id);
            check(id.equals(read.getEnvelopeId()), "the answer names another envelope");
            check("sent".equals(read.getStatus()), "status is not sent");
            System.out.println("get: ok, status sent");

            step = "list status changes";
            check(listed(envelopes.listStatusChanges(accountId, byDate), id),
                    "the envelope is not listed");
            System.out.println("list status changes from a date: ok");

            step = "list recipients";
            var signers = envelopes.listRecipients(accountId, id).getSigners();
            check(signers != null && signers.size() == 1
                    && "1".equals(signers.get(0).getRecipientId()), "not the one signer");
            check("signer@example.test".equals(signers.get(0).getEmail()), "not the email sent");
            check("sent".equals(signers.get(0).getStatus()), "the signer is not sent");
            System.out.println("list recipients: ok");

            step = "list documents";
            var documents = envelopes.listDocuments(accountId, id).getEnvelopeDocuments();
            check(documents != null && documents.size() == 1
                    && "1".equals(documents.get(0).getDocumentId()), "not the one document");
            check("smoke.pdf".equals(documents.get(0).getName()), "not the name sent");
            System.out.println("list documents: ok");

            step = "list custom fields";
            var fields = envelopes.listCustomFields(accountId, id).getTextCustomFields();
            check(fields != null && fields.size() == 1
                    && "smokeRun".equals(fields.get(0).getName())
                    && LANG.equals(fields.get(0).getValue()), "not the one field");
            System.out.println("list custom fields: ok");

            step = "move to the recycle bin";
            FoldersRequest request = new FoldersRequest();
            request.setEnvelopeIds(Arrays.asList(id));
            check(moved(folders.moveEnvelopes(accountId, "recyclebin", request), id),
                    "the answer does not name the envelope");
            check(!listed(envelopes.listStatusChanges(accountId, byDate), id),
                    "the envelope is still listed");
            check(listed(envelopes.listStatusChanges(accountId, inBin), id),
                    "the recycle bin does not list the envelope");
            System.out.println("move to the recycle bin: ok");

            step = "move back";
            check(moved(folders.moveEnvelopes(accountId, "sentitems", request), id),
                    "the answer does not name the envelope");
            check(listed(envelopes.listStatusChanges(accountId, byDate), id),
                    "the envelope is not listed again");
            // The bin voids an envelope in process, and a restore leaves it voided (D-0004).
            check("voided".equals(envelopes.getEnvelope(accountId, id).getStatus()),
                    "status is not voided");
            System.out.println("move back: ok, voided by the recycle bin (D-0004)");
        } catch (CheckFailed e) {
            finish("FAIL " + step + ": " + e.getMessage(), 1);
        } catch (Exception e) {
            finish("FAIL " + step + ": " + describe(e), 1);
        }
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

            api.addDefaultHeader("Authorization", "Bearer " + access);
            envelopeCalls(api, accountId);
            finish("PASS", 0);
        } catch (Exception e) {
            finish("FAIL unexpected " + describe(e), 1);
        }
    }
}
