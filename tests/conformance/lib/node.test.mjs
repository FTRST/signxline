// What of Node's own part can be tested without signxline.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { inRunner } from "./fixture.mjs";
import { parsePins } from "./pins.mjs";
import { SCENARIOS } from "./results.mjs";

const unknown = String(SCENARIOS.length + 1);

const harness = fileURLToPath(new URL("..", import.meta.url));

test("each suite of Node runs exactly the pinned test, and doesn't pass without signxline", async (t) => {
  const { tests } = parsePins(readFileSync(join(harness, "pins.toml"), "utf8")).sources.node;
  assert.deepEqual(Object.keys(tests), ["1", "2", "10"]);
  for (const [scenario, [name, ...more]] of Object.entries(tests)) {
    assert.deepEqual(more, []);
    // Mocha then only names the tests that it would run.
    const named = await inRunner(t, "node", ["suite", scenario], ["-e", "MOCHA_OPTIONS=--dry-run"]);
    assert.deepEqual(named, { status: 0, lines: [JSON.stringify({ name, result: "pass" })] });
    const { status, lines } = await inRunner(t, "node", ["suite", scenario]);
    assert.notEqual(status, 0);
    assert.deepEqual(lines.map((line) => JSON.parse(line).result), ["fail"]);
  }
  assert.deepEqual(await inRunner(t, "node", ["suite", "3"]), { status: 2, lines: [""] });
});

test("Node's driver tells an error as its answer", async (t) => {
  const { status, lines } = await inRunner(t, "node", ["driver", unknown, "{}"]);
  assert.deepEqual([status, JSON.parse(lines.at(-1))], [1, { error: "no driver for scenario " + unknown }]);
});

test("Node supplies the page inputs to the later examples", async () => {
  const { runInNewContext } = await import("node:vm");
  const { createRequire } = await import("node:module");
  const builtin = createRequire(import.meta.url);
  const code = readFileSync(join(harness, "node/driver.js"), "utf8");
  const person = name => ({ name, email: name + "@example.test" });
  const page = {
    phoneNumber: "4155550100", ccPhoneNumber: "4155550101",
    brandName: "Company", defaultBrandLanguage: "en", brandId: "b", templateId: "stored", startingView: "tagging",
    profileName: "Team", profileId: "7", groupId: "9", step: "invite", accessCode: "example", userName: "Agent",
    returnUrl: "https://app.example.test/ds-return", envelopeId: "paused", date: "2030-04-05",
    signer: person("one"), second: person("two"), alternate: person("three"),
    copy: person("copy"), copy2: person("other"), host: person("sender"),
  };
  const methods = [
    "bulkSendEnvelopes", "pauseSignatureWorkflow", "unpauseSignatureWorkflow", "useConditionalRecipients",
    "scheduleEnvelope", "SendEnvelopeWithDelayedRouting", "sendEnvelopeForInPersonSigning", "sendEnvelope",
    "sendEnvelopeUsingEmbeddedSending", "createEmbeddedConsoleView",
    "createPermission", "setPermission", "updatePermissionProfile", "deletePermission", "createAgent",
    "createTemplate", "sendEnvelopeFromTemplate", "addDocToTemplate", "setTemplateTabValues", "sendEnvelope",
    "createBrand", "applyBrandToEnvelope", "applyBrandToTemplate",
    "phoneAuthentication", "smsDelivery", "sendByMultipleChannels",
  ];
  const inputs = [];
  for (const [i, method] of methods.entries()) {
    const require = file => !file.startsWith("/source/") ? builtin(file) : {
      [method]: args => {
        inputs.push(args);
        return { envelopeId: "made", redirectUrl: "view", batchId: "batch" };
      },
    };
    const answer = await new Promise(resolve => runInNewContext(code, {
      process: { argv: ["node", "driver", String(i + 14), JSON.stringify(page)] },
      URL, require, console: { log: text => resolve(JSON.parse(text)) },
    }));
    assert.equal(answer.error, undefined);
    if (i === 6) assert.equal(answer.url, "view");
  }
  assert.equal(inputs[0].list2.cc.email, page.copy2.email);
  assert.equal(inputs[1].envelopeArgs.signer2Name, page.second.name);
  assert.equal(inputs[2].envelopeId, "paused");
  assert.equal(inputs[3].envelopeArgs.signer2bEmail, page.alternate.email);
  assert.equal(inputs[4].envelopeArgs.resumeDate, page.date);
  assert.equal(inputs[5].envelopeArgs.delay, "12");
  assert.equal(inputs[6].envelopeArgs.hostName, page.host.name);
  assert.match(inputs[7].envelopeArgs.doc2File, /\.docx$/);
  assert.equal(inputs[8].envelopeArgs.startingView, "tagging");
  assert.equal(inputs[9].dsReturnUrl, page.returnUrl);
  assert.equal(inputs[10].profileName, "Team");
  assert.equal(inputs[11].userGroupId, "9");
  assert.equal(inputs[11].permissionProfileId, "7");
  assert.equal(inputs[12].selectedId, "7");
  assert.equal(inputs[13].profileId, "7");
  assert.equal(inputs[14].activation, "example");
  assert.match(inputs[15].docFile, /World_Wide_Corp_fields.pdf$/);
  assert.equal(inputs[15].templateName, "Example Signer and CC template v2");
  for (const { envelopeArgs } of inputs.slice(16, 19)) assert.equal(envelopeArgs.templateId, "stored");
  assert.equal(inputs[17].envelopeArgs.quantity, "20");
  assert.equal(inputs[18].envelopeArgs.signerClientId, 1000);
  assert.equal(inputs[20].brandName, page.brandName);
  assert.equal(inputs[20].defaultBrandLanguage, "en");
  assert.equal(inputs[21].envelopeArgs.brandId, "b");
  assert.equal(inputs[21].envelopeArgs.status, "sent");
  assert.equal(inputs[22].brandId, "b");
  assert.equal(inputs[22].templateId, "stored");
  assert.deepEqual(Array.from(inputs[22].templateRoles, r => r.roleName), ["signer", "cc"]);
  for (const { envelopeArgs } of inputs.slice(23)) {
    assert.equal(envelopeArgs.countryCode, "1");
    assert.equal(envelopeArgs.phoneNumber, page.phoneNumber);
  }
  assert.equal(inputs[24].envelopeArgs.signerEmail, undefined);
  assert.equal(inputs[24].envelopeArgs.ccEmail, undefined);
  assert.equal(inputs[25].envelopeArgs.signerEmail, page.signer.email);
  assert.equal(inputs[25].envelopeArgs.ccEmail, page.copy.email);
  for (const { envelopeArgs } of inputs.slice(24)) {
    assert.equal(envelopeArgs.deliveryMethod, "SMS");
    assert.equal(envelopeArgs.ccPhoneNumber, page.ccPhoneNumber);
    assert.equal(envelopeArgs.ccCountryCode, "1");
  }
  assert.match(inputs[19].envelopeArgs.docFile, /order_form.html$/);
});

test("Node sends to the group returned by the SDK", async () => {
  const { runInNewContext } = await import("node:vm");
  const { createRequire } = await import("node:module");
  const builtin = createRequire(import.meta.url);
  const code = readFileSync(join(harness, "node/driver.js"), "utf8");
  const users = ["A", "B"].map(userName => ({ userName, email: userName + "@example.test" }));
  const page = { account: "a", returnUrl: "https://app.example.test/", signer: {}, copy: {}, users, document: {} };
  let created, sent;
  const sdk = {
    ApiClient: class { setBasePath() {} addDefaultHeader() {} },
    SigningGroupsApi: class {
      createList(account, { signingGroupInformation }) {
        created = [account, signingGroupInformation.groups[0].users];
        return { groups: [{ signingGroupId: "7" }] };
      }
    },
    EnvelopesApi: class {
      createEnvelope(account, { envelopeDefinition }) {
        sent = [account, envelopeDefinition];
        return { envelopeId: "e" };
      }
    },
  };
  const answer = await new Promise(resolve => runInNewContext(code, {
    process: { argv: ["node", "driver", "groups", JSON.stringify(page)] },
    URL, require: file => file === "docusign-esign" ? sdk : builtin(file),
    console: { log: text => resolve(JSON.parse(text)) },
  }));
  assert.deepEqual(answer, { envelopeId: "e", data: { signingGroupId: "7" } });
  assert.deepEqual(structuredClone(created), ["a", users]);
  const [account, envelope] = sent;
  const [signer] = envelope.recipients.signers;
  assert.deepEqual([account, envelope.status, signer.signingGroupId, signer.email], ["a", "sent", "7", undefined]);
  assert.equal(signer.tabs.signHereTabs.length, 1);
});
