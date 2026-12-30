"use strict";

const step = name => console.error("identity: " + name);

async function main() {
  let input = "";
  for await (const part of process.stdin) input += part;
  const { key, redirect, state, code, secret, account, user } = JSON.parse(input);
  const sdk = require("docusign-esign");
  const client = new sdk.ApiClient();
  client.setOAuthBasePath("account-d.docusign.com");
  if (!code) return { url: client.getAuthorizationUri(key, ["signature"], redirect, "code", state) };

  step("exchange authorization code");
  const { accessToken } = await client.generateAccessToken(key, secret, code);
  step("verify user information");
  const info = await client.getUserInfo(accessToken);
  const found = info.accounts.find(a => a.accountId === account);
  if (info.sub !== user || found?.baseUri !== "https://demo.docusign.net") throw new Error();
  client.setBasePath(found.baseUri + "/restapi");
  client.addDefaultHeader("Authorization", "Bearer " + accessToken);
  step("send envelope");
  const envelopeDefinition = {
    emailSubject: "Identity check", status: "sent",
    documents: [{ documentId: "1", name: "Check.pdf", fileExtension: "pdf",
      documentBase64: require("node:fs").readFileSync("/source/demo_documents/World_Wide_Corp_lorem.pdf", "base64") }],
    recipients: { signers: [{ recipientId: "1", name: "Test Signer", email: "signer@example.test",
      tabs: { signHereTabs: [{ documentId: "1", pageNumber: "1", xPosition: "90", yPosition: "120" }] } }] },
  };
  const result = await new sdk.EnvelopesApi(client).createEnvelope(account, { envelopeDefinition });
  if (result.status !== "sent") throw new Error();
  return { envelopeId: result.envelopeId };
}

main().then(answer => console.log(JSON.stringify(answer))).catch(() => { process.exitCode = 1; });
