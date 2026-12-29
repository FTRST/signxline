import assert from "node:assert/strict";
import test from "node:test";
import { FaultyExample, runScenario } from "./scenarios.mjs";

const run = (n, call, api, lang = "node", browser) =>
  runScenario(n, call, api, undefined, browser, undefined, lang);

test("24 checks the settings even when the SDK and GET agree", async () => {
  const data = { permissionProfileId: "7", settings: {} };
  await assert.rejects(run(24, async input => {
    data.permissionProfileName = input.profileName;
    return { data };
  }, { get: async () => data }), /allowBulkSending/);
});

test("26 checks every unchanged value and 27 checks the list", async () => {
  let profile;
  const api = {
    async post(_, body) { return profile = { ...body, permissionProfileId: "7" }; },
    async put(_, body) { Object.assign(profile.settings, body.settings); },
    async get(path) { return path.endsWith("/7") ? structuredClone(profile) : { permissionProfiles: [profile] }; },
  };
  const unchanged = async input => {
    assert.equal(input.profileName, undefined);
    return { data: profile };
  };
  for (const language of ["node", "csharp"]) {
    await assert.rejects(run(26, unchanged, api, language), FaultyExample);
    assert.equal(profile.settings.allowBulkSending, "true");
  }
  await assert.rejects(run(26, input => {
    profile.settings.allowEnvelopeSending = "false";
    return unchanged(input);
  }, api), /settings/);
  await assert.rejects(run(26, async () => {
    profile.settings.allowBulkSending = "true";
    throw new Error("cannot unpack non-iterable PermissionProfile object");
  }, api, "python"), FaultyExample);
  await assert.rejects(run(27, async () => ({ data: {} }), api), /still listed/);
});

test("25 needs the member's new right", async () => {
  let granted = false;
  const groups = [{ groupId: "1", permissionProfileId: "7" }];
  const api = {
    post: async path => path === "/groups" ? { groups } : { permissionProfileId: "7" },
    put: async () => ({ users: [{ userId: "v" }] }),
    get: async () => ({ groups }),
    viewer: async () => ({ user: "v", post: async () => {
      if (!granted) throw Object.assign(new Error("no send"), { status: 403, body: '{"errorCode":"USER_LACKS_PERMISSIONS"}' });
      return { envelopeId: "sent" };
    } }),
  };
  const call = async () => ({ data: { groups } });
  await assert.rejects(run(25, call, api), /no send/);
  await run(25, async input => { granted = true; return call(input); }, api);
});

test("43 uses the invitation ID twice after activation and only the agent token for the list", async () => {
  const addresses = new Set();
  async function exercise(fault) {
    let email, code, active = false, calls = 0;
    const delivered = [];
    const agent = {
      token: "agent-token", user: "member",
      post: async () => ({ envelopeId: "own" }),
      get: async (_, headers) => {
        if (!headers) return { envelopes: [{ envelopeId: "own" }] };
        assert.equal(headers["X-DocuSign-Act-On-Behalf"], "principal");
        return { envelopes: [{ envelopeId: "shared" }] };
      },
    };
    const api = {
      user: "principal",
      async get(path) {
        if (path.startsWith("/users?email=")) return { users: [] };
        if (path === "/users/invitation") return {
          email, userId: active ? "member" : "invitation", userStatus: active ? "Active" : "ActivationSent",
        };
        assert.equal(path, "/users/member/authorizations/agent");
        return { authorizations: delivered };
      },
      signIn: async (_, address, password) => {
        assert.equal(calls, 3);
        assert.equal(address, email);
        assert.ok(password);
        return agent;
      },
      post: async () => ({ envelopeId: "shared" }),
    };
    const call = async (input, token) => {
      if (input.step === "invite") {
        email = input.email;
        code = input.accessCode;
        assert.ok(code && !addresses.has(email));
        addresses.add(email);
        return { data: { userId: "invitation", userStatus: "ActivationSent" } };
      }
      assert.equal(input.userId, "principal");
      if (input.step === "list") {
        assert.equal(token, agent.token);
        return { data: { envelopes: [{ envelopeId: fault === "leak" ? "own" : "shared" }] } };
      }
      calls++;
      assert.equal(input.agentUserId, "invitation");
      if (!active) return { data: { status: 400, errorCode: fault === "early" ? "OTHER" : "USER_NOT_FOUND" } };
      if (!delivered.length || fault === "duplicate") delivered.push({
        authorizationId: "grant", agentUser: { userId: "member" },
        principalUser: { userId: "principal" }, permission: "Manage",
      });
      return { data: {} };
    };
    await run(28, call, api, "node", async (action, input) => {
      if (action === "snapshot") return ["old"];
      assert.equal(action, "activate");
      assert.equal(calls, 1);
      assert.equal(input.email, email);
      assert.equal(input.accessCode, code);
      assert.deepEqual(input.since, ["old"]);
      active = true;
      return { joined: true };
    });
  }
  await exercise();
  await assert.rejects(exercise("early"), /before activation/);
  await assert.rejects(exercise("duplicate"), /grant count/);
  await assert.rejects(exercise("leak"), /principal's envelopes/);
  assert.equal(addresses.size, 4);
});

test("24 checks kept settings, the experience value and ignored fields in both answers", async () => {
  for (const language of ["node", "python", "csharp"]) {
    const enabled = String(language !== "csharp");
    const settings = {
      useNewDocuSignExperienceInterface: { node: "false", python: "optional", csharp: "true" }[language],
      enableSequentialSigningInterface: "true", allowTaggingInSendAndCorrect: "true",
      allowBulkSending: enabled, allowEnvelopeSending: enabled, allowApiAccess: enabled,
      allowApiAccessToAccount: enabled, allowSignerAttachments: enabled, allowWetSigningOverride: enabled,
      allowApiSendingOnBehalfOfOthers: enabled, allowApiSequentialSigning: enabled,
      allowedToBeEnvelopeTransferRecipient: enabled, allowSendersToSetRecipientEmailLanguage: enabled,
      enableApiRequestLogging: enabled, enableRecipientViewingNotifications: enabled, useNewSendingInterface: enabled,
      allowedAddressBookAccess: "personalAndShared", allowedTemplateAccess: "share", powerFormRole: "admin",
      vaultingMode: "none", allowVaulting: "false", allowDocuSignDesktopClient: "false",
      enableTransactionPointIntegration: "false", receiveCompletedSelfSignedDocumentsAsEmailLinks: "false",
    };
    let saved;
    const exercise = (sdk, rest) => run(24, async ({ profileName }) => {
      saved = { permissionProfileName: profileName, permissionProfileId: "5", settings: { ...settings, ...rest } };
      return { data: { ...saved, settings: { ...settings, ...sdk } } };
    }, { get: async () => saved }, language);
    await exercise();
    await assert.rejects(exercise({ signingUiVersion: "2" }), /signingUiVersion/);
    await assert.rejects(exercise({}, { vaultingMode: undefined }), /vaultingMode/);
  }
});

test("24 passes a refusal on and C# 43 needs the observed lookup fault", async () => {
  const failure = async () => { throw new Error("NOT_IMPLEMENTED_IN_THIS_RELEASE: webForms"); };
  await assert.rejects(run(24, failure, { get: async () => ({ permissionProfiles: [] }) }, "java"),
    error => !(error instanceof FaultyExample) && /webForms/.test(error.message));
  const lookup = call => run(28, call, { get: async () => ({ users: [] }) }, "csharp", async () => []);
  await assert.rejects(lookup(async () => ({ data: { missingReset: true } })), FaultyExample);
  await assert.rejects(lookup(failure), error => !(error instanceof FaultyExample));
});
