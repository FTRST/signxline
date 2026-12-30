import assert from "node:assert/strict";
import test from "node:test";
import * as scenarios from "./scenarios.mjs";

const origin = "https://account-d.docusign.com";
const ticket = origin + "/console/open/example";
const targetId = "draft";
function server(t, start, kind = "sender", overrides = {}) {
  let step = start;
  const visit = { kind, start, targetId: start === "list" ? undefined : targetId };
  const session = () => ({ visit, step, rights: overrides.rights, csrf: "token", scope: "binding", account: "account" });
  const snapshot = {
    revision: "7", documents: [1, 2, 3].map(id => ({ id: String(id), state: "ready", pages: 1 })),
    fields: [{ source: "anchor", page: 1, documentId: "1" }], ...overrides,
  };
  t.mock.method(globalThis, "fetch", async (url, options) => {
    const path = new URL(url).pathname;
    if (path.startsWith("/console/open/")) return new Response(null, { status: 303,
      headers: { location: "/console/visit/example/", "set-cookie": "visit=secret; Secure" } });
    const headers = new Headers(options.headers);
    assert.equal(headers.get("cookie"), "visit=secret");
    if (path.endsWith("/session")) return Response.json(session());
    assert.equal(headers.get("X-Console-Scope"), "binding");
    if (options.body) assert.equal(headers.get("X-Console-CSRF"), "token");
    if (path.endsWith("/step")) {
      assert.equal(JSON.parse(options.body).direction, step === "Prepare" ? "forward" : "activity");
      step = "Tagger";
      return Response.json(session());
    }
    assert.ok(path.endsWith("/envelopes/draft"));
    if (options.method === "PATCH") {
      assert.equal(step, "Tagger");
      assert.equal(headers.get("If-Match"), '"7"');
      return Response.json({ errorCode: "USER_LACKS_PERMISSIONS" }, { status: 403 });
    }
    return Response.json(snapshot);
  });
}

for (const start of ["Prepare", "Tagger"]) for (const send of [0, 1]) {
  test(`example_entry uses stored ${start} with send=${send}`, async t => {
    server(t, start);
    assert.deepEqual(await scenarios.checkConsoleView(ticket + "?send=" + send, start, "envelope"),
      { start, scope: "envelope", anchorCount: 1, restricted: true });
  });
}

test("example_entry refuses unresolved anchors", async t => {
  server(t, "Tagger", "sender", { fields: [] });
  await assert.rejects(scenarios.checkConsoleView(ticket, "Tagger", "envelope"), /anchor/);
});

test("a console answer can be just a URL and errors never quote it", () => {
  for (const n of [22, 23]) {
    assert.equal(scenarios.answerOf(JSON.stringify({ url: ticket }), 0, n).url, ticket);
    assert.throws(() => scenarios.answerOf(ticket, 1, n), error => !error.message.includes(ticket));
  }
});

test("ticket and visit paths are redacted even without driver output", async () => {
  const { redact } = await import("./results.mjs");
  const secret = "a".repeat(43);
  for (const path of ["open", "visit"]) {
    const value = redact(origin + "/console/" + path + "/" + secret + "/");
    assert.ok(!value.includes(secret));
  }
});

test("eg011 checks both drafts through REST even when C# gives only the URL", async () => {
  const views = [];
  const call = async ({ startingView }) => {
    views.push(startingView);
    return { url: ticket };
  };
  const reads = [];
  const api = {
    consoleView: async (_, url, start, scope) => {
      assert.equal(scope, "envelope");
      assert.ok(url === (start === "Prepare" ? ticket + "?send=0" : ticket));
      return start;
    },
    get: async path => { reads.push(path); return { status: "created" }; },
  };
  await scenarios.runScenario(22, call, api, null, null, undefined, "csharp");
  assert.deepEqual(views, ["recipient", "tagging"]);
  assert.deepEqual(reads, ["/envelopes/Prepare", "/envelopes/Tagger"]);
});

test("eg012 checks list, draft and sent starts and rejects the wrong REST state", async () => {
  const starts = [];
  const call = async ({ envelopeId }) => ({ envelopeId, url: ticket });
  const api = {
    post: async (_, { status }) => ({ envelopeId: status }),
    consoleView: async (_, url, start, scope) => {
      starts.push(start);
      assert.equal(scope, "account");
      return { draft: "created", documents: "sent" }[start];
    },
    get: async path => ({ status: path.split("/").at(-1) }),
  };
  await scenarios.runScenario(23, call, api);
  assert.deepEqual(starts, ["list", "draft", "documents"]);
  api.get = async () => ({ status: "sent" });
  await assert.rejects(scenarios.runScenario(23, call, api), /envelope status/);
});

test("an account visit must offer list access even when it opens a draft", async t => {
  server(t, "draft", "console");
  await assert.rejects(scenarios.checkConsoleView(ticket, "draft", "account"), /list access/);
});

test("a visit cannot pass with an anchor off the converted page", async t => {
  server(t, "Tagger", "sender", { fields: [{ source: "anchor", page: 2, documentId: "1" }] });
  await assert.rejects(scenarios.checkConsoleView(ticket, "Tagger", "envelope"), /anchor/);
});

for (const start of ["list", "draft", "documents"]) {
  test(`account opens at ${start} with list access`, async t => {
    server(t, start, "console", { rights: ["list"] });
    assert.deepEqual(await scenarios.checkConsoleView(ticket, start, "account"),
      { start, scope: "account", anchorCount: 0, restricted: false });
  });
}
