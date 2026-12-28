// The checks of the scenarios, against answers made up here. Each must be able
// to fail.

import assert from "node:assert/strict";
import { test } from "node:test";
import { FaultyExample, answerOf, runScenario } from "./scenarios.mjs";

const ID = "6f9619ff-8b86-4011-b42d-00c04fc964ff";
const OTHER = "11111111-8b86-4011-b42d-00c04fc964ff";

// Stands in for signxline and for an example that works. `api` answers from the
// one envelope that was made, and `call` gives what `api` gives.
function world() {
  let made = structuredClone(expected);
  const state = { folder: "sentitems", status: "completed" };
  const envelope = () => ({ envelopeId: ID, status: state.status });
  const answers = {
    [`/envelopes/${ID}`]: envelope,
    [`/envelopes/${ID}/recipients`]: () => made.recipients,
    [`/envelopes/${ID}/documents`]: () => ({ envelopeId: ID, envelopeDocuments: made.documents }),
    [`/envelopes/${ID}/custom_fields`]: () => made.customFields,
  };
  const folder = (name) => ({ folders: [{ folderItems: state.folder === name ? [envelope()] : [] }] });
  const get = async (path) => {
    if (path.startsWith("/folders/")) {
      return folder(path.slice("/folders/".length));
    }
    if (path.startsWith("/envelopes?from_date=")) {
      return { envelopes: state.folder === "recyclebin" ? [] : [envelope()] };
    }
    return structuredClone(answers[path]());
  };
  const post = async (path, body) => {
    assert.equal(path, "/envelopes");
    made = body;
    state.status = body.status;
    return { envelopeId: ID };
  };
  const reads = { 4: "/envelopes?from_date=x", 5: "", 6: "/recipients", 7: "/documents", 12: "/custom_fields" };
  const call = (scenario) => async ({ envelopeId, folderName }) => {
    if (scenario !== 13) {
      return { data: await get(scenario === 4 ? reads[4] : `/envelopes/${envelopeId}${reads[scenario]}`) };
    }
    Object.assign(state, { folder: folderName ? "sentitems" : "recyclebin", status: "voided" });
    return { data: { envelopes: [{ envelopeId }] } };
  };
  return { api: { get, post }, call, state };
}

const RUN = [4, 5, 6, 7, 12, 13];

const expected = {
  envelopeId: ID,
  documents: [{ documentId: "2", name: "Order" }, { documentId: "1", name: "Plan" }],
  recipients: { signers: [{ email: "one" }], carbonCopies: [{ email: "two" }] },
  customFields: { textCustomFields: [{ name: "salary", value: "123000", required: "false", show: "true" }] },
};
const check = (number, call, api) => runScenario(number, call, api, expected);

for (const scenario of RUN) {
  test(`scenario ${scenario} passes with the right answers`, async () => {
    const { api, call } = world();
    await check(scenario, call(scenario), api);
  });
}

// What is wrong with an answer, by scenario.
const WRONG = {
  4: {
    "another envelope": (data) => (data.envelopes[0].envelopeId = OTHER),
    "the envelope twice": (data) => data.envelopes.push(data.envelopes[0]),
    "another status": (data) => (data.envelopes[0].status = "created"),
    "no list": (data) => delete data.envelopes,
  },
  5: {
    "another envelope": (data) => (data.envelopeId = OTHER),
    "another status": (data) => (data.status = "sent"),
  },
  6: {
    "no carbon copy": (data) => delete data.carbonCopies,
    "another signer": (data) => (data.signers[0].email = "other@example.test"),
    "a signer too many": (data) => data.signers.push(data.signers[0]),
  },
  7: {
    "another envelope": (data) => (data.envelopeId = OTHER),
    "another order": (data) => data.envelopeDocuments.reverse(),
    "another name": (data) => (data.envelopeDocuments[0].name = "x"),
    "a document less": (data) => data.envelopeDocuments.pop(),
  },
  12: {
    "another value": (data) => (data.textCustomFields[0].value = "1"),
    "no field": (data) => (data.textCustomFields = []),
  },
};
for (const [scenario, changes] of Object.entries(WRONG)) {
  for (const [what, change] of Object.entries(changes)) {
    test(`scenario ${scenario} fails with ${what}, from the example or in a plain request`, async () => {
      const number = Number(scenario);
      const example = world();
      const wrongly = async (input) => {
        const answer = structuredClone(await example.call(number)(input));
        change(answer.data);
        return answer;
      };
      await assert.rejects(check(number, wrongly, example.api), /^Error: the example/);

      const plain = world();
      let called = false;
      const call = async (input) => {
        const answer = await plain.call(number)(input);
        called = true;
        return answer;
      };
      const get = async (path) => {
        const answer = structuredClone(await plain.api.get(path));
        if (called) {
          change(answer);
        }
        return answer;
      };
      await assert.rejects(check(number, call, { ...plain.api, get }), /^Error: a plain request/);
    });
  }
}

test("a wrong answer is told, also if the plain request would fail later", async (t) => {
  const lost = [];
  const note = (error) => lost.push(error);
  process.on("unhandledRejection", note);
  t.after(() => process.off("unhandledRejection", note));
  for (const [scenario, changes] of Object.entries(WRONG)) {
    const number = Number(scenario);
    const { api, call } = world();
    const wrongly = async (input) => {
      const answer = structuredClone(await call(number)(input));
      Object.values(changes)[0](answer.data);
      return answer;
    };
    const get = () => new Promise((_, reject) => setTimeout(() => reject(new Error("too late")), 20));
    await assert.rejects(check(number, wrongly, { ...api, get }), /^Error: the example/);
  }
  await new Promise((resolve) => setTimeout(resolve, 60));
  assert.deepEqual(lost, []);
});

test("scenario 13 fails if an envelope isn't where it must be, or isn't voided", async () => {
  const attempt = (change) => {
    const { api, call, state } = world();
    const wrongly = async (input) => {
      const answer = await call(13)(input);
      return change(state, input, answer) ?? answer;
    };
    return check(13, wrongly, api);
  };
  await assert.rejects(attempt((state) => void (state.folder = "sentitems")), /after the example deleted it/);
  await assert.rejects(attempt((state) => void (state.status = "sent")), /after the example deleted it/);
  await assert.rejects(attempt((state) => void (state.folder = "recyclebin")), /after the example restored it/);
  await assert.rejects(
    attempt((state, { folderName }) => void (folderName && (state.status = "sent"))),
    /after the example restored it/,
  );
  await assert.rejects(attempt(() => ({ data: {} })), /deleted, as the example has it/);
  await assert.rejects(attempt((_, { folderName }) => (folderName ? { data: {} } : undefined)), /restored, as the example/);
});

test("the last line of a driver is its answer", () => {
  assert.deepEqual(answerOf('API calls remaining: 3\n{"data":{"a":1}}\n', 0).data, { a: 1 });
  assert.equal(answerOf('{"envelopeId":"1","url":"https://x.test/s/1"}', 0).envelopeId, "1");
  for (const text of ["", "done", '{"data":{"a":1}}\nmore', "null", "3", "[]", "{}"]) {
    assert.throws(() => answerOf(text, 0), /gave no answer/, text);
  }
  assert.throws(() => answerOf('{"error":"no way","data":{}}', 1), /the example failed: no way/);
  assert.throws(() => answerOf('{"data":{"a":1}}', 1), /ended with status 1/);
});

test("a download cannot start before completion", async () => {
  await assert.rejects(runScenario(8, assert.fail, { get: async () => ({ status: "sent" }) }, { envelopeId: ID }), /not completed/);
});

const documents = ["Order acknowledgement", "Battle Plan", "Lorem Ipsum", "certificate.pdf"].map((name, i) =>
  ({ name, documentId: ["2", "1", "3", "certificate"][i] }));
const form = { envelopeId: ID, recipientFormData: [{ formData: [{ name: "Salary", value: "$123,000" }] }] };
const file = async path => Buffer.from(path.split("/").at(-1)).toString("base64");

for (const number of [1, 2, 10, 11]) {
  test(`scenario ${number} signs its own envelope and checks the signer`, async () => {
    const embedded = [1, 10].includes(number);
    const url = "https://sign.example.test/" + (embedded ? "signing/view/" : "s/") + "a".repeat(43);
    const person = { email: "signer@example.test", status: "completed" };
    const api = { get: async path => {
      assert.ok(path.startsWith("/envelopes/" + ID));
      if (path.endsWith("/recipients")) return { signers: [person] };
      if (path.endsWith("/documents")) return { envelopeDocuments: documents };
      if (path.endsWith("/form_data")) return form;
      return { status: "completed" };
    } };
    let input;
    const call = async args => {
      input = args;
      return { envelopeId: ID, url: embedded ? url : undefined };
    };
    const actions = [];
    const browser = async (action, args) => {
      actions.push(action);
      if (action === "snapshot") return ["old.eml"];
      if (action === "invitation") {
        assert.deepEqual(args, { since: ["old.eml"], to: person.email });
        return url;
      }
      assert.equal(args.url, url);
      assert.equal(Boolean(args.expect.returnUrl), embedded);
      if (number === 11) {
        assert.ok(input.accessCode);
        assert.equal(args.accessCode, input.accessCode);
        assert.notEqual(args.wrongCode, input.accessCode);
      }
      return { finished: true, seen: { salary: "123000" } };
    };
    const run = () => runScenario(number, call, api, undefined, browser);
    const made = await run();
    assert.equal(made.envelopeId, ID);
    assert.deepEqual(actions, embedded ? ["sign"] : ["snapshot", "invitation", "sign", "invitation"]);
    if (number === 10) {
      await runScenario(9, async args => {
        assert.deepEqual(args, { envelopeId: ID });
        return { data: form };
      }, api, made, assert.fail);
      const other = { envelopeId: ID, recipientFormData: [{ formData: [] }] };
      await assert.rejects(runScenario(9, async () => ({ data: other }), api, made), /the example/);
    }
    person.status = "delivered";
    await assert.rejects(run(), /finished signer/);
  });
}

test("binary documents and completed downloads have the expected pages and archive entries", async () => {
  const api = { file, get: async () => ({ status: "completed", envelopeDocuments: documents.slice(0, 3) }) };
  const pages = { 2: ["Order"], 1: ["Trafalgar"], 3: ["Lorem ipsum"], certificate: [ID],
    combined: ["Order", "Trafalgar", "Lorem ipsum"] };
  pages.archive = await Promise.all(documents.map(async d => ({
    name: d.name.replace(/(\.pdf)?$/, ".pdf"), base64: await file(d.documentId),
  })));
  const inspect = async () => pages;
  const binary = () => runScenario(3, async () => ({ envelopeId: ID }), api, undefined, inspect);
  const download = () => runScenario(8, async ({ documentId }) => ({ data: { base64: await file(documentId) } }),
    api, { envelopeId: ID, documents }, inspect);
  await binary();
  await download();
  pages.archive.push(pages.archive[0]);
  await assert.rejects(download(), /archive names/);
  pages.combined.pop();
  await assert.rejects(download(), /combined pages/);
  pages[1] = pages[3];
  await assert.rejects(binary(), /document 1 text/);
});

test("unpause uses the paused envelope and refuses a different ID", async () => {
  const browser = async action => ({ snapshot: [], invitation: "https://sign.example.test/s/" + "a".repeat(43), sign: { finished: true } })[action];
  const api = { get: async () => ({ status: "completed" }) };
  const call = async input => ({ envelopeId: input.envelopeId ?? ID });
  const made = { envelopeId: ID, second: { email: "b@example.test", name: "B" }, since: [] };
  await assert.rejects(runScenario(16, async () => ({ envelopeId: OTHER }), api, made, browser), /resumed envelope/);
  await runScenario(16, call, api, made, browser);
});

test("scheduled sending needs a future date and no mail before void", async () => {
  let resumeDate = "2000-01-01";
  let count = 0;
  let voided = false;
  const api = {
    get: async () => ({ status: "sent", scheduledSending: { resumeDate } }),
    put: async (_, body) => { voided = body.status === "voided"; },
  };
  const check = () => runScenario(18, async () => ({ envelopeId: ID }), api, null,
    async action => action === "snapshot" ? [] : count);
  await assert.rejects(check(), /resumeDate/);
  resumeDate = "2999-01-01";
  count = 1;
  await assert.rejects(check(), /mail/);
  count = 0;
  await check();
  assert.ok(voided);
});

test("both conditional choices require the selected address and silence for the other", async () => {
  for (const language of ["node", "python", "java", "csharp"]) {
    const checked = language === "node" || language === "java";
    let page;
    let leaked = false;
    const call = async input => {
      page = input;
      return { envelopeId: ID };
    };
    const chosen = () => checked ? page.alternate : page.second;
    const api = { get: async () => ({ signers: [{ recipientId: 2, email: chosen().email }] }) };
    const browser = async (action, input) => {
      if (action === "snapshot") return [];
      if (action === "sign") {
        assert.equal(input.expect.checked, checked);
        return { finished: true };
      }
      if (action === "count") {
        assert.equal(input.to, (checked ? page.second : page.alternate).email);
        return Number(leaked);
      }
      assert.ok([page.signer.email, chosen().email].includes(input.to));
      return "https://sign.example.test/s/" + "a".repeat(43);
    };
    const run = () => runScenario(17, call, api, undefined, browser, undefined, language);
    await run();
    leaked = true;
    await assert.rejects(run(), /unexpected mail/);
  }
});

test("bulk checks ownership, counts, mappings, draft and private fields", async () => {
  let input;
  const call = async page => {
    input = page;
    return { data: { batchId: "b" } };
  };
  const batch = { failed: "0", queued: 0, sent: "2", mailingListId: "l", envelopeIdOrTemplateId: ID };
  const fields = { textCustomFields: [] };
  const answers = {
    "/bulk_send_batch/b": batch,
    "/bulk_send_batch/b/envelopes": { envelopes: [{ envelopeId: "a" }, { envelopeId: "b" }] },

    ["/envelopes/" + ID]: { status: "created" },
    "/envelopes/a/custom_fields": fields, "/envelopes/b/custom_fields": fields,
  };
  const api = {
    observer: async () => ({ get: async path => {
      if (path === "/bulk_send_lists") return { bulkListSummaries: [] };
      throw new Error("GET: 400 BULK_SEND_LIST_NOT_FOUND");
    } }),
    get: async path => ({
      ...answers,
      "/bulk_send_lists/l": { bulkCopies: [
        { recipients: [input.signer, input.copy] }, { recipients: [input.second, input.copy2] },
      ] },
      "/envelopes/a/recipients": { signers: [input.signer], carbonCopies: [input.copy] },
      "/envelopes/b/recipients": { signers: [input.second], carbonCopies: [input.copy2] },
    })[path],
  };
  const run = () => runScenario(14, call, api, null, async action =>
    action === "snapshot" ? [] : "https://sign.example.test/s/" + "b".repeat(43));
  await run();
  fields.textCustomFields.push({ name: "mailingListId" });
  await assert.rejects(run(), /private field/);
  batch.failed = 1;
  await assert.rejects(run(), /failed copies/);
});

test("visibility requires matching API and browser documents", async () => {
  let second = [2, 3];
  let shown = ["1"];
  const api = { get: async path => {
    if (path.endsWith("/recipients")) return { signers: ["first", "second"].map((name, i) =>
      ({ email: name + "21@example.test", recipientId: i + 1 })) };
    const visible = path.endsWith("/1/document_visibility") ? [1] : second;
    return { documentVisibility: [1, 2, 3].map(documentId => ({ documentId, visible: String(visible.includes(documentId)) })) };
  } };
  const run = () => runScenario(21, async () => ({ envelopeId: ID }), api, null, async action =>
    action === "sign" ? { finished: true, seen: { documents: shown } } : "https://sign.example.test/s/" + "x".repeat(43));
  await run();
  shown = ["1", "2"];
  await assert.rejects(run(), /browser/);
  second = [1, 2, 3];
  await assert.rejects(run(), /visible documents/);
});

test("pause and delay hold the second invitation after the first signature", async () => {
  for (const number of [15, 19]) {
    let signed = false;
    let voided = false;
    let count = 0;
    const api = {
      get: async () => ({
        status: "sent", workflowStatus: signed ? "paused" : "in_progress",
        workflowSteps: [{ delayedRouting: { status: signed ? "started" : "pending", resumeDate: "2999-01-01" } }],
      }),
      put: async (_, body) => { voided = body.status === "voided"; },
    };
    const browser = async (action, input) => {
      if (action === "snapshot") return [];
      if (action === "invitation") return "https://sign.example.test/s/" + "a".repeat(43);
      if (action === "sign") {
        signed = true;
        return { finished: true };
      }
      assert.equal(input.to, "second" + number + "@example.test");
      return count;
    };
    const run = () => runScenario(number, async () => ({ envelopeId: ID }), api, null, browser);
    const made = await run();
    assert.ok(signed);
    assert.equal(voided, number === 19);
    if (number === 15) assert.equal(made.envelopeId, ID);
    count = 1;
    await assert.rejects(run(), /unexpected mail/);
  }
});

test("a Node example without a body is told apart from a server that can't resume", async () => {
  let status = "paused";
  let resumes = true;
  const api = {
    get: async path => path.endsWith("/workflow") ? { workflowStatus: status } : { status: "completed" },
    put: async (path, body) => {
      assert.match(path, /\?resend_envelope=true$/);
      assert.deepEqual(body, { workflow: { workflowStatus: "in_progress" } });
      if (!resumes) throw new Error("not resumed");
    },
  };
  const browser = async action => ({ count: 0, invitation: "https://sign.example.test/s/" + "a".repeat(43), sign: { finished: true } })[action];
  const made = { envelopeId: ID, second: { email: "b@example.test", name: "B" }, since: [] };
  const run = (language, message = "400 ENVELOPE_INVALID_STATUS") =>
    runScenario(16, async () => { throw new Error(message); }, api, made, browser, undefined, language);
  await assert.rejects(run("node"), FaultyExample);
  await assert.rejects(run("python"), /INVALID_STATUS/);
  await assert.rejects(run("node", "500"), /^Error: 500$/);
  resumes = false;
  await assert.rejects(run("node"), /not resumed/);
  status = "in_progress";
  await assert.rejects(run("node"), /workflow after the example/);
});

test("our own check needs the SDK's change, and nothing else changed", async () => {
  const start = { signDateFormat: "MM/dd/yyyy", inPersonSigningEnabled: "true", envelopeIntegrationEnabled: "true" };
  const run = (change, answer = (after) => ({ before: start, after })) => {
    let now = start;
    const call = async ({ signDateFormat }) => {
      now = change(signDateFormat);
      return { data: answer(now) };
    };
    return runScenario("settings", call, { get: async () => now });
  };
  const good = (signDateFormat) => ({ ...start, signDateFormat });
  await run(good);
  await assert.rejects(run(() => start), /a plain request, after it/);
  await assert.rejects(run((format) => ({ ...good(format), inPersonSigningEnabled: "false" })), /a plain request, after it/);
  await assert.rejects(run(good, () => ({ before: start, after: start })), /the SDK, after/);
  await assert.rejects(run(good, (after) => ({ before: {}, after })), /the SDK, before/);
});
