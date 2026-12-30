// The scenarios (Plan 1.8 spec, section 4): what each one asks of an example,
// and what must be true afterwards.
//
// An example's own answer is never enough: each check also looks with a plain
// request (`api.mjs`).

import { isDeepStrictEqual } from "node:util";
import { randomBytes, randomUUID } from "node:crypto";
import { setTimeout as sleep } from "node:timers/promises";
import { NOT_OFFERED } from "./results.mjs";
import { keep, keepLink } from "./secrets.mjs";

// What the examples' pages would get from the person.
export const PEOPLE = {
  signer: { email: "signer@example.test", name: "Conformance Signer" },
  copy: { email: "copy@example.test", name: "Conformance Copy" },
};

// Scenario 13 needs a fresh, unsigned envelope.
// A page with one line of text.
function plainPdf(text) {
  const content = `BT /F1 18 Tf 72 720 Td (${text}) Tj ET`;
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
    `<< /Length ${content.length} >>\nstream\n${content}\nendstream`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  let pdf = "%PDF-1.4\n";
  let table = `xref\n0 ${objects.length + 1}\n0000000000 65535 f \n`;
  objects.forEach((object, i) => {
    table += `${String(pdf.length).padStart(10, "0")} 00000 n \n`;
    pdf += `${i + 1} 0 obj\n${object}\nendobj\n`;
  });
  const start = pdf.length;
  return `${pdf}${table}trailer\n<< /Size ${objects.length + 1} /Root 1 0 R >>\nstartxref\n${start}\n%%EOF\n`;
}

const pdf = (documentId, name) => ({
  documentId, name, fileExtension: "pdf", documentBase64: Buffer.from(plainPdf(name)).toString("base64"),
});
const signer = { ...PEOPLE.signer, recipientId: "1", routingOrder: "1" };
const SALARY = { name: "salary", value: "123000", required: "false", show: "true" };

// --- The checks

function same(what, found, wanted) {
  if (!isDeepStrictEqual(found, wanted)) {
    throw new Error(`${what}: ${JSON.stringify(found)}, and not ${JSON.stringify(wanted)}`);
  }
}
const pick = (names) => (value) => Object.fromEntries(names.map((name) => [name, value[name]]));
const ids = (items) => (items ?? []).map(({ envelopeId }) => envelopeId);

// The same check for what the example got and for what a plain request gets. The
// request starts only then: if the first check failed, nobody would wait for it.
const both = async (data, read, check) => {
  check("the example", data);
  check("a plain request", await read());
};
const yesterday = () => new Date(Date.now() - 86_400_000).toISOString();
const lastDay = () => `/envelopes?from_date=${yesterday()}`;

// Each gets `call`, which runs the example with what its page would give it,
// `api`, and the envelope: its ID and what it was made from.
const CHECKS = {
  4: async ({ call, api, envelopeId }) => {
    const { data } = await call({});
    await both(data, () => api.get(lastDay()), (who, { envelopes }) => {
      const found = (envelopes ?? []).filter((envelope) => envelope.envelopeId === envelopeId);
      same(`${who}: the envelope in the list`, found.map(({ status }) => status), ["completed"]);
    });
  },
  5: async ({ call, api, envelopeId }) => {
    const { data } = await call({ envelopeId });
    await both(data, () => api.get(`/envelopes/${envelopeId}`), (who, envelope) =>
      same(who, pick(["envelopeId", "status"])(envelope), { envelopeId, status: "completed" }),
    );
  },
  6: async ({ call, api, envelopeId, made }) => {
    const { data } = await call({ envelopeId });
    await both(data, () => api.get(`/envelopes/${envelopeId}/recipients`), (who, recipients) => {
      for (const kind of ["signers", "carbonCopies"]) {
        const names = ["email", "name", "recipientId", "routingOrder"];
        same(`${who}: ${kind}`, (recipients[kind] ?? []).map(pick(names)), made.recipients[kind].map(pick(names)));
      }
    });
  },
  7: async ({ call, api, envelopeId, made }) => {
    const { data } = await call({ envelopeId });
    await both(data, () => api.get(`/envelopes/${envelopeId}/documents`), (who, documents) => {
      same(`${who}: the envelope`, documents.envelopeId, envelopeId);
      // C#'s example shows the certificate under a name of its own.
      const shown = "Certificate of completion";
      const names = ({ documentId, name }) => ({
        documentId,
        name: who === "the example" && documentId === "certificate" && name === shown ? "certificate.pdf" : name,
      });
      same(`${who}: the documents`, (documents.envelopeDocuments ?? []).map(names), made.documents.map(names));
    });
  },
  12: async ({ call, api, envelopeId }) => {
    const { data } = await call({ envelopeId });
    await both(data, () => api.get(`/envelopes/${envelopeId}/custom_fields`), (who, { textCustomFields }) =>
      same(`${who}: the text fields`, (textCustomFields ?? []).map(pick(Object.keys(SALARY))), [SALARY]),
    );
  },
  13: async ({ call, api, envelopeId }) => {
    const places = async (what, wanted) => {
      const has = async (folder) => {
        const [{ folderItems }] = (await api.get(`/folders/${folder}`)).folders;
        return ids(folderItems).includes(envelopeId);
      };
      const found = {
        "in the bin": await has("recyclebin"),
        "in Sent Items": await has("sentitems"),
        "in the list of envelopes": ids((await api.get(lastDay())).envelopes).includes(envelopeId),
        status: (await api.get(`/envelopes/${envelopeId}`)).status,
      };
      same(what, found, wanted);
    };
    const [sent, deleted, restored] = [[false, "sent"], [true, "voided"], [false, "voided"]].map(([bin, status]) => ({
      "in the bin": bin, "in Sent Items": !bin, "in the list of envelopes": !bin, status,
    }));
    await places("before", sent);
    same("deleted, as the example has it", ids((await call({ envelopeId })).data?.envelopes), [envelopeId]);
    await places("after the example deleted it", deleted);
    const back = await call({ envelopeId, folderName: "Sent Items" });
    same("restored, as the example has it", ids(back.data?.envelopes), [envelopeId]);
    await places("after the example restored it", restored);
  },
};

export const RETURN = "http://localhost:3000/ds-return";
const formValues = data => data.recipientFormData.flatMap(person =>
  person.formData.map(({ name, value }) => ({ name, value })));
const isSalary = value => /^\$? ?123,?000(\.00( USD)?)?$/.test(value ?? "");

async function signed(number, call, api, browser, returnUrl) {
  const embedded = number === 1 || number === 10;
  const since = embedded ? null : await browser("snapshot");
  const codes = {};
  if (number === 11) {
    codes.accessCode = "7" + randomBytes(7).toString("hex");
    codes.wrongCode = "wrong-" + codes.accessCode;
    keep(codes.accessCode, codes.wrongCode);
  }
  const answer = await call(codes.accessCode ? { accessCode: codes.accessCode } : {});
  const { envelopeId } = answer;
  if (!envelopeId) throw new Error("missing envelope ID");
  const path = `/envelopes/${envelopeId}`;
  const url = embedded ? answer.url : await browser("invitation", { since, to: signer.email });
  checkLink(url, embedded);
  const expect = { name: signer.name, returnUrl: embedded ? returnUrl : undefined, salary: number === 10 };
  const { finished, seen } = await browser("sign", { url, ...codes, expect });
  same("finished", finished, true);
  if (!embedded) same("the invitation", (await browser("invitation", { since, to: signer.email })) === url, true);
  const { signers } = await api.get(path + "/recipients");
  same("finished signer", signers.map(pick(["email", "status"])), [{ email: signer.email, status: "completed" }]);
  await completed(api, path);
  const made = { envelopeId };
  if (number === 10) {
    same("salary shown", isSalary(seen.salary) ? SALARY.value : seen.salary, SALARY.value);
    const form = await api.get(path + "/form_data");
    same("signed form", form.envelopeId, envelopeId);
    made.values = formValues(form);
    same("salary stored", made.values.filter(({ name }) => name.toLowerCase() === "salary")
      .map(({ value }) => isSalary(value) ? SALARY.value : value), [SALARY.value]);
  }
  if (number === 2) {
    made.documents = (await api.get(path + "/documents")).envelopeDocuments;
    checkDocuments(made.documents.slice(0, 3));
    same("certificate", made.documents.slice(3).map(pick(["documentId", "name"])),
      [{ documentId: "certificate", name: "certificate.pdf" }]);
    made.recipients = { signers: [signer], carbonCopies: [{ ...PEOPLE.copy, recipientId: "2", routingOrder: "2" }] };
  }
  return made;
}

function checkDocuments(docs) {
  same("document IDs", docs.map(d => d.documentId).sort(), ["1", "2", "3"]);
  for (const [i, pattern] of [/order|acknowledg/i, /battle|trafalgar/i, /lorem/i].entries()) {
    same(`document ${i + 1} name`, pattern.test(docs[i].name), true);
  }
}

const compact = text => text.toLowerCase().replace(/[^a-z0-9]/g, "");
function checkContent(docs, pages) {
  for (const [i, pattern] of [/order|acknowledg/, /trafalgar|nelson/, /loremipsum/].entries()) {
    same(`document ${docs[i].documentId} text`, pattern.test(compact(pages[docs[i].documentId].join(""))), true);
  }
}

async function download(call, api, { envelopeId, documents }, inspect) {
  const path = `/envelopes/${envelopeId}`;
  if ((await api.get(path)).status !== "completed") throw new Error("envelope not completed");
  const docs = documents.slice(0, 3);
  const single = docs[2].documentId;
  const menu = ["combined", "archive"].map(documentId => ({ documentId, name: documentId, type: "content" }));
  const files = {};
  for (const documentId of [single, "combined", "certificate", "archive"]) {
    const { data } = await call({ envelopeId, documentId, documents: [...menu, ...documents] });
    files[documentId] = await api.file(path + "/documents/" + documentId);
    same(`example bytes for ${documentId}`, data.base64 === files[documentId], true);
  }
  same("different files", new Set(Object.values(files)).size, 4);
  for (const { documentId } of docs.slice(0, 2)) files[documentId] = await api.file(path + "/documents/" + documentId);
  const pages = await inspect("inspect", { files });
  checkContent(docs, pages);
  same("combined pages", pages.combined.map(compact), docs.flatMap(d => pages[d.documentId]).map(compact));
  same("certificate envelope", compact(pages.certificate.join("")).includes(compact(envelopeId)), true);
  same("archive names", pages.archive.map(item => item.name),
    documents.map(d => /\.pdf$/i.test(d.name) ? d.name : d.name + ".pdf"));
  documents.forEach(({ documentId }, i) => same("archive file", pages.archive[i].base64 === files[documentId], true));
}

// Our own check: the SDK reads the account's settings, sends them all back,
// changes one and reads them again.
async function settings(call, api) {
  const before = await api.get("/settings");
  const [first, second] = ["yyyy-MM-dd", "dd.MM.yyyy"];
  const signDateFormat = before.signDateFormat === first ? second : first;
  const { data } = await call({ signDateFormat });
  same("a plain request, after it", await api.get("/settings"), { ...before, signDateFormat });
  const shown = pick(["signDateFormat", "inPersonSigningEnabled", "envelopeIntegrationEnabled"]);
  same("the SDK, before", shown(data.before), shown(before));
  same("the SDK, after", shown(data.after), { ...shown(before), signDateFormat });
}

export async function runScenario(number, call, api, made, browser, returnUrl = RETURN, language) {
  if ([37, 38, 39].includes(number)) return phone(number, call, api, browser);
  if ([34, 35, 36].includes(number)) return brands(number, call, api, made, browser);
  if (number === "groups") return signingGroup(call, api, browser);
  if ([29, 30, 31, 32, 33].includes(number)) return templates(number, call, api, made, browser, language, returnUrl);
  if (number === 28) return sharedAccess(call, api, browser, language);
  if (number >= 24 && number <= 27) return profiles(number, call, api, language);
  if (number === 22 || number === 23) return consoleExamples(number, call, api, language);
  if (number === "smoke") return smoke(call, api, browser, returnUrl);
  if (number === "settings") return settings(call, api);
  if (number >= 14 && number <= 21) return workflow(number, call, api, made, browser, returnUrl, language);
  if ([1, 2, 10, 11].includes(number)) return signed(number, call, api, browser, returnUrl);
  if (number === 3) {
    // An unsigned envelope may still be sending mail during the next example.
    const { envelopeId } = await call({ signer: { ...PEOPLE.signer, email: "binary@example.test" } });
    const path = `/envelopes/${envelopeId}/documents`;
    const docs = (await api.get(path)).envelopeDocuments;
    checkDocuments(docs);
    const files = {};
    for (const { documentId } of docs) files[documentId] = await api.file(path + "/" + documentId);
    return checkContent(docs, await browser("inspect", { files }));
  }
  if (number === 8) return download(call, api, made, browser);
  if (number === 9) {
    const { envelopeId, values } = made;
    const { data } = await call({ envelopeId });
    return both(data, () => api.get(`/envelopes/${envelopeId}/form_data`),
      (who, form) => {
        same(who, form.envelopeId, envelopeId);
        same(who, formValues(form), values);
      });
  }
  if (number === 13) {
    made = await api.post("/envelopes", {
      emailSubject: "Delete and restore", status: "sent", documents: [pdf("1", "Lorem Ipsum")],
      recipients: { signers: [{ ...signer, email: "restore@example.test" }] },
    });
  }
  await CHECKS[number]({ call, api, envelopeId: made.envelopeId, made });
}

// What a driver answered: the last line it printed. `status` is how it ended.
export function answerOf(stdout, status, scenario) {
  const line = stdout.trim().split("\n").at(-1);
  if (scenario === "groups") {
    let result;
    try { result = JSON.parse(line); } catch { /* Keep member details out of diagnostics. */ }
    if (status || result?.error || !result?.envelopeId) throw new Error("signing group driver failed");
    return result;
  }
  if (scenario === 22 || scenario === 23) {
    // Even malformed output can contain a working ticket.
    let result;
    try { result = JSON.parse(line); } catch { /* Omit the raw line. */ }
    if (status !== 0 || typeof result?.url !== "string" || !result.url || result.error) {
      throw new Error("console example failed");
    }
    return result;
  }
  let answer;
  try {
    answer = JSON.parse(line);
  } catch {
    throw new Error(`the driver gave no answer: ${JSON.stringify(line)}`);
  }
  if (typeof answer?.error === "string") {
    throw new Error(`the example failed: ${answer.error}`);
  }
  if (!answer || typeof answer !== "object" || !(answer.data || answer.envelopeId || ([20, 31].includes(scenario) && answer.url))) {
    throw new Error(`the driver gave no answer: ${JSON.stringify(line)}`);
  }
  if (status !== 0) {
    throw new Error(`the driver ended with status ${status}, after an answer`);
  }
  return answer;
}

// The links in what a driver said, whatever else is wrong with it.
export function linksOf(stdout) {
  return stdout.split("\n").flatMap((line) => {
    try {
      const url = JSON.parse(line)?.url;
      return typeof url === "string" ? [url] : [];
    } catch {
      return [];
    }
  });
}

function checkLink(url, embedded) {
  const prefix = embedded ? "signing/view" : "s";
  const origin = "https://sign.example.test/";
  if (typeof url !== "string" || !url.startsWith(origin + prefix + "/") ||
      !/^[A-Za-z0-9_-]{43}$/.test(url.slice((origin + prefix + "/").length))) {
    throw new Error("missing or unexpected signing address");
  }
  keepLink(url);
}

async function completed(api, path) {
  const end = Date.now() + 300_000;
  while ((await api.get(path)).status !== "completed") {
    if (Date.now() >= end) throw new Error("envelope not completed after five minutes");
    await sleep(500);
  }
}

async function bulk(api, data, people, invitation) {
  if (!data?.batchId) throw new Error("missing batch ID");
  const path = "/bulk_send_batch/" + data.batchId;
  const end = Date.now() + 180_000;
  let batch;
  for (;;) {
    batch = await api.get(path);
    same("failed copies", Number(batch.failed), 0);
    if (Number(batch.sent) > 2) throw new Error("too many sent copies");
    if (Number(batch.sent) === 2) break;
    if (Date.now() >= end) throw new Error("batch did not send two copies");
    await sleep(500);
  }
  same("queued copies", Number(batch.queued), 0);
  const listId = batch.mailingListId;
  if (!listId || !batch.envelopeIdOrTemplateId) throw new Error("missing list or draft ID");
  const list = "/bulk_send_lists/" + listId;
  const copies = (await api.get(list)).bulkCopies;
  same("copies", copies?.length, 2);
  for (const [i, { signer, cc }] of people.entries()) {
    same("copy addresses", copies[i].recipients?.map(p => p.email).sort(), [signer.email, cc.email].sort());
  }
  const other = await api.observer();
  same("private list", (await other.get("/bulk_send_lists")).bulkListSummaries, []);
  try {
    await other.get(list);
    throw new Error("another user read the list");
  } catch (error) {
    if (!/: 400 .*BULK_SEND_LIST_NOT_FOUND/.test(error.message)) throw error;
  }
  const draft = batch.envelopeIdOrTemplateId;
  same("draft", (await api.get("/envelopes/" + draft)).status, "created");
  const children = ids((await api.get(path + "/envelopes")).envelopes);
  same("children", children.length, 2);
  same("distinct envelopes", new Set([draft, ...children]).size, 3);
  for (const [i, id] of children.entries()) {
    const child = "/envelopes/" + id;
    const { signers, carbonCopies } = await api.get(child + "/recipients");
    const identity = pick(["name", "email"]);
    same("signer", signers?.map(identity), [people[i].signer]);
    same("copy", carbonCopies?.map(identity), [people[i].cc]);
    const fields = await api.get(child + "/custom_fields");
    same("private field", [...(fields.textCustomFields ?? []), ...(fields.listCustomFields ?? [])]
      .some(f => f.name === "mailingListId"), false);
    await invitation(people[i].signer);
  }
}

// The example can't work, and the run showed why.
export class FaultyExample extends Error {}

async function workflow(number, call, api, made, browser, returnUrl, language) {
  // Mail from another envelope may still be arriving.
  const person = name => ({ name: "Test " + name, email: name.toLowerCase() + number + "@example.test" });
  const first = person("First");
  const second = made?.second ?? person("Second");
  const alternate = person("Alternate");
  const copy = person("Copy");
  const copy2 = person("Other");
  const since = made?.since ?? await browser("snapshot");
  const invitation = async who => {
    const url = await browser("invitation", { since, to: who.email });
    checkLink(url, false);
    return url;
  };
  const quiet = async who => same("unexpected mail for " + who.name, await browser("count", { since, to: who.email }), 0);
  const date = new Date(Date.now() + 3 * 86400000).toISOString().slice(0, 10);
  const prior = number === 20 && language === "csharp" ? ids((await api.get(lastDay())).envelopes) : [];
  const sign = async (who, { url: view, ...options } = {}) => {
    const url = view ?? await invitation(who);
    if (view) checkLink(url, true);
    const { finished, seen } = await browser("sign", { url, expect: { name: who.name, ...options } });
    same("finished", finished, true);
    if (!options.hosted) same("same invitation", await invitation(who) === url, true);
    return seen;
  };
  let answer;
  try {
    answer = await call({ signer: first, second, alternate, copy, copy2, date, envelopeId: made?.envelopeId });
  } catch (error) {
    // Node's example gives the workflow as `envelopeDefinition`, but its SDK
    // reads `envelope`. A resend without a body arrives, which can't resume
    // anything. The same request with its body has to work.
    if (number !== 16 || language !== "node" || !/ENVELOPE_INVALID_STATUS/.test(error.message)) throw error;
    const path = "/envelopes/" + made.envelopeId;
    same("workflow after the example", (await api.get(path + "/workflow")).workflowStatus, "paused");
    await quiet(second);
    await api.put(path + "?resend_envelope=true", { workflow: { workflowStatus: "in_progress" } });
    await sign(second);
    await completed(api, path);
    throw new FaultyExample("the example sent no body");
  }
  if (number === 14) return bulk(api, answer.data, [{ signer: first, cc: copy }, { signer: second, cc: copy2 }], invitation);
  const { envelopeId } = answer;
  const path = "/envelopes/" + envelopeId;
  const state = () => api.get(path + "/workflow");
  const future = date => same("future resumeDate", Date.parse(date) > Date.now(), true);
  if (number === 20) {
    await sign(first, { hosted: true, returnUrl, url: answer.url });
    // The C# example returns only the view URL.
    if (!envelopeId && language === "csharp") {
      const matches = (await api.get(lastDay())).envelopes ?? [];
      for (const item of matches) {
        if (prior.includes(item.envelopeId)) continue;
        const people = await api.get("/envelopes/" + item.envelopeId + "/recipients");
        if (people.inPersonSigners?.some(p => p.signerName === first.name)) {
          return completed(api, "/envelopes/" + item.envelopeId);
        }
      }
      throw new Error("missing guest");
    }
    if (!envelopeId) throw new Error("missing hosted envelope ID");
    return completed(api, path);
  }
  if (!envelopeId) throw new Error("missing envelope ID");
  if (number === 16) {
    same("resumed envelope", envelopeId, made.envelopeId);
    await sign(second);
    return completed(api, path);
  }
  if (number === 15) {
    same("workflow before signing", ["paused", "in_progress"].includes((await state()).workflowStatus), true);
    await sign(first);
    same("workflow after signing", (await state()).workflowStatus, "paused");
    await quiet(second);
    return { envelopeId, second, since };
  }
  if (number === 17) {
    const checked = ["node", "java"].includes(language);
    await sign(first, { checked });
    const chosen = checked ? alternate : second;
    await invitation(chosen);
    const { signers } = await api.get(path + "/recipients");
    same("approver", (signers ?? []).filter(p => String(p.recipientId) === "2").map(p => p.email), [chosen.email]);
    return quiet(checked ? second : alternate);
  }
  if (number === 21) {
    const { signers } = await api.get(path + "/recipients");
    for (const [who, expected] of [[first, ["1"]], [second, ["2", "3"]]]) {
      const recipientId = signers?.find(p => p.email === who.email)?.recipientId;
      if (!recipientId) throw new Error("missing visibility recipient " + who.name);
      const { documentVisibility } = await api.get(path + "/recipients/" + recipientId + "/document_visibility");
      same("visible documents", documentVisibility?.filter(d => String(d.visible) === "true")
        .map(d => String(d.documentId)).sort(), expected);
    }
    const seen = await sign(first, { documents: true });
    return same("documents in the browser", seen?.documents, ["1"]);
  }
  same("sent", (await api.get(path)).status, "sent");
  if (number === 18) {
    const scheduled = (await state()).scheduledSending;
    future(scheduled?.resumeDate);
    await quiet(first);
  } else {
    await sign(first);
    const delay = (await state()).workflowSteps?.[0]?.delayedRouting;
    same("delay", delay?.status, "started");
    future(delay.resumeDate);
    await quiet(second);
  }
  await api.put(path, { status: "voided", voidedReason: "Conformance check finished" });
}

// Runs inside the plain request client. Only the target and checks leave it.
export async function checkConsoleView(url, expectedStart, expectedScope, target = {}) {
  const origin = "https://account-d.docusign.com";
  const fail = reason => { throw new Error(reason); };
  if (!/^https:\/\/account-d\.docusign\.com\/console\/open\/[\w-]+(?:\?send=[01])?$/.test(url)) fail("invalid ticket");
  const open = await fetch(url, { redirect: "manual" });
  const path = open.headers.get("location");
  const cookie = open.headers.get("set-cookie")?.split(";")[0];
  if (open.status !== 303 || !cookie || !/^\/console\/visit\/[\w-]+\/$/.test(path)) fail("could not open visit");
  const headers = { cookie };
  const request = (name, method = "GET", body, extra) => fetch(origin + path + "api/" + name, {
    method, redirect: "error", body: JSON.stringify(body),
    headers: { ...headers, ...extra, ...(body && {
      origin, "Content-Type": "application/json", "X-Request-ID": crypto.randomUUID(),
    }) },
  });
  async function read(...args) {
    const response = await request(...args);
    if (!response.ok) fail("visit request failed");
    return response.json();
  }
  const session = await read("session");
  const { start, kind, targetId } = session.visit;
  const scope = kind === "console" ? "account" : kind === "sender" ? "envelope" : undefined;
  if (start !== expectedStart || scope !== expectedScope) fail("wrong visit");
  if (start === "list" ? targetId != null : !/^[\w-]+$/.test(targetId ?? "")) fail("wrong target");
  target.id = targetId;
  if (scope === "account") {
    if (!session.rights?.includes("list")) fail("missing list access");
    return { start, scope, anchorCount: 0, restricted: false };
  }
  if (session.step !== start) fail("wrong step");
  Object.assign(headers, { "X-Console-Account": session.account, "X-Console-Scope": session.scope,
    "X-Console-CSRF": session.csrf });
  const name = "envelopes/" + targetId;
  let draft = await read(name);
  while (draft.documents.some(d => d.state === "waiting")) {
    await new Promise(resolve => setTimeout(resolve, 500));
    draft = await read(name);
  }
  if (draft.documents.length !== 3 || !draft.documents.every(d => d.state === "ready" && d.pages > 0)) {
    fail("conversion failed");
  }
  const anchorCount = draft.fields.filter(f => f.source === "anchor" && f.page > 0 &&
    draft.documents.some(d => d.id === f.documentId && f.page <= d.pages)).length;
  if (!anchorCount) fail("no resolved anchor");
  // A valid write distinguishes a denied edit from a bad CSRF header.
  const direction = start === "Prepare" ? "forward" : "activity";
  const next = await read("step", "POST", { direction });
  if (next.step !== "Tagger") fail("could not reach Tagger");
  headers["X-Console-CSRF"] = next.csrf;
  headers["X-Console-Scope"] = next.scope;
  const denied = await request(name, "PATCH", { edits: [{ op: "setSubject", value: "Restricted change" }] },
    { "If-Match": '"' + draft.revision + '"' });
  if (denied.status !== 403 || (await denied.json()).errorCode !== "USER_LACKS_PERMISSIONS") fail("expected refusal");
  if ((await read(name)).revision !== draft.revision) fail("draft changed");
  return { start, scope, anchorCount, restricted: true };
}

async function consoleExamples(number, call, api, language) {
  const launch = async (startingView, start, status, envelopeId) => {
    const answer = await call({ startingView, envelopeId, returnUrl: "https://return.example.test/ds-return" });
    const scope = number === 22 ? "envelope" : "account";
    let url = answer.url;
    if (number === 22) {
      // Try both inert hints and an untouched link. C# changes 1 to 0 for recipient entry.
      const recipient = language === "csharp" && startingView === "recipient";
      if (!url.includes("?")) {
        if (recipient || language === "python") url += "?send=0";
        else if (language === "node") url += "?send=1";
      }
      if (recipient && !url.endsWith("?send=0")) throw new Error("unexpected recipient hint");
    }
    const id = await api.consoleView(checkConsoleView, url, start, scope);
    if ((number === 23 && id !== envelopeId) || (answer.envelopeId && id !== answer.envelopeId)) {
      throw new Error("wrong console target");
    }
    if (status) same("envelope status", (await api.get("/envelopes/" + id)).status, status);
  };
  if (number === 22) {
    await launch("recipient", "Prepare", "created");
    await launch("tagging", "Tagger", "created");
    return;
  }
  await launch("console", "list");
  for (const status of ["created", "sent"]) {
    const { envelopeId } = await api.post("/envelopes", {
      emailSubject: "Console example", status, documents: [pdf("1", "Console")],
      recipients: { signers: [{ ...signer, email: "console@example.test" }] },
    });
    await launch("envelope", status === "created" ? "draft" : "documents", status, envelopeId);
  }
}

// The values expected on GET, including the settings kept without effect.
function profileSettings(language) {
  const settings = {
    allowBulkSending: "true", allowEnvelopeSending: "true", allowApiAccess: "true",
    allowApiAccessToAccount: "true", allowApiSendingOnBehalfOfOthers: "true",
    allowedAddressBookAccess: "personalAndShared", allowedTemplateAccess: "share",
    powerFormRole: "admin", vaultingMode: "none",
    useNewDocuSignExperienceInterface: { node: "false", csharp: "true" }[language] ?? "optional",
    allowSignerAttachments: "true", allowTaggingInSendAndCorrect: "true", allowWetSigningOverride: "true",
    enableRecipientViewingNotifications: "true", enableSequentialSigningInterface: "true",
    receiveCompletedSelfSignedDocumentsAsEmailLinks: "false", useNewSendingInterface: "true",
    allowApiSequentialSigning: "true", enableApiRequestLogging: "true", allowDocuSignDesktopClient: "false",
    allowSendersToSetRecipientEmailLanguage: "true", allowVaulting: "false",
    allowedToBeEnvelopeTransferRecipient: "true", enableTransactionPointIntegration: "false",
  };
  if (language === "csharp") {
    for (const key of Object.keys(settings)) {
      if (settings[key] === "true" && !["useNewDocuSignExperienceInterface", "allowTaggingInSendAndCorrect",
        "enableSequentialSigningInterface"].includes(key)) settings[key] = "false";
    }
  }
  // Java asks for an admin profile without acting for others. Admins have that right.
  if (language === "java") Object.assign(settings, {
    allowAccountManagement: "true", allowSupplementalDocuments: "true", disableDocumentUpload: "false",
    allowApiSequentialSigning: "false",
    canCreateWorkspaces: "true", allowESealRecipients: "false", allowedClickwrapsAccess: "create",
    supplementalDocumentsMustView: "true", supplementalDocumentsMustAccept: "true",
    supplementalDocumentsMustRead: "true", disableOtherActions: "false", allowAutoTagging: "true",
    allowPowerFormsAdminToAccessAllPowerFormEnvelopes: "false",
  });
  return settings;
}

async function profiles(number, call, api, language) {
  const path = "/permission_profiles";
  const profileName = "Team " + randomBytes(6).toString("hex");
  if (number === 24) {
    const { data } = await call({ profileName });
    if (!data.permissionProfileId) throw new Error("no new profile ID");
    const saved = await api.get(path + "/" + data.permissionProfileId);
    for (const profile of [data, saved]) {
      same("profile ID", profile.permissionProfileId, data.permissionProfileId);
      same("profile name", profile.permissionProfileName, profileName);
      for (const [field, value] of Object.entries(profileSettings(language))) {
        same(field, profile.settings?.[field], value);
      }
      for (const field of ["signingUiVersion", "signingUIVersion"]) same(field, profile.settings?.[field], undefined);
    }
    return;
  }
  // Python writes its whole defaults dictionary. Start one field away.
  const settings = number === 26 && language === "python" ? profileSettings(language) : {};
  settings.allowBulkSending = "false";
  const { permissionProfileId: profileId } = await api.post(path, { permissionProfileName: profileName, settings });
  if (!profileId) throw new Error("could not make the fixture profile");
  if (number === 25) {
    const viewer = await api.viewer();
    const { groups } = await api.post("/groups", { groups: [{ groupName: profileName }] });
    const groupId = groups[0]?.groupId;
    if (!groupId) throw new Error("could not make the group");
    const members = await api.put(`/groups/${groupId}/users`, { users: [{ userId: viewer.user }] });
    same("group member", members.users[0]?.userId, viewer.user);
    const draft = () => viewer.post("/envelopes", { status: "created" });
    try {
      await draft();
      throw new Error("viewer could already make a draft");
    } catch (error) {
      if (error.status !== 403 || JSON.parse(error.body).errorCode !== "USER_LACKS_PERMISSIONS") throw error;
    }
    const { data } = await call({ profileId, groupId });
    for (const result of [data, await api.get("/groups")]) {
      same("group profile", result.groups?.find(g => g.groupId === groupId)?.permissionProfileId, profileId);
    }
    if (!(await draft()).envelopeId) throw new Error("group member cannot make a draft");
    return;
  }
  if (number === 27) {
    await call({ profileId });
    if ((await api.get(path)).permissionProfiles.some(p => p.permissionProfileId === profileId)) {
      throw new Error("deleted profile still listed");
    }
    return;
  }
  const before = await api.get(path + "/" + profileId);
  same("initial bulk setting", before.settings.allowBulkSending, "false");
  const oneChange = { ...before.settings, allowBulkSending: "true" };
  const read = () => api.get(path + "/" + profileId);
  // As in scenario 16, prove the intended request works before reporting an example fault.
  async function faulty(reason, previous = before.settings) {
    await api.put(path + "/" + profileId, { settings: { allowBulkSending: "true" } });
    const result = await read();
    same("single setting", result.settings, { ...previous, allowBulkSending: "true" });
    same("profile name", result.permissionProfileName, profileName);
    throw new FaultyExample(reason);
  }
  let answer;
  try {
    answer = await call({ profileId });
  } catch (error) {
    if (language === "python" && /cannot unpack non-iterable PermissionProfile object/.test(error.message)) {
      const saved = await read();
      same("updated settings", saved.settings, oneChange);
      same("profile name", saved.permissionProfileName, profileName);
      throw new FaultyExample("Python unpacks a profile as a response triple");
    }
    throw error;
  }
  const saved = await read();
  same("returned settings", answer.data.settings, saved.settings);
  for (const profile of [answer.data, saved]) {
    same("profile ID", profile.permissionProfileId, profileId);
    same("profile name", profile.permissionProfileName, profileName);
  }
  if (language === "java") {
    const random = ["allowEnvelopeSending", "allowSignerAttachments", "allowTaggingInSendAndCorrect",
      "allowWetSigningOverride", "enableApiRequestLogging", "enableRecipientViewingNotifications",
      "allowSupplementalDocuments", "disableDocumentUpload", "canCreateWorkspaces", "allowESealRecipients"];
    const expected = { ...before.settings };
    for (const field of random) {
      if (!["true", "false"].includes(saved.settings[field])) throw new Error("missing random flag " + field);
      expected[field] = saved.settings[field];
    }
    same("other settings", saved.settings, expected);
    return faulty("Java randomizes ten settings", saved.settings);
  }
  if (language === "python") return same("single setting", saved.settings, oneChange);
  same("unchanged settings", saved.settings, before.settings);
  return faulty(language + " wrote no setting change");
}

async function sharedAccess(call, api, browser, language) {
  const email = `agent-${language}-${randomBytes(8).toString("hex")}@example.test`;
  const accessCode = randomBytes(8).toString("hex");
  const password = "Aa7!" + randomBytes(12).toString("hex");
  keep(accessCode, password);
  const users = "/users?email=" + encodeURIComponent(email);
  same("initial agent lookup", (await api.get(users)).users, []);
  const since = await browser("snapshot", {});
  const invited = (await call({ step: "invite", email, userName: "Test Agent", accessCode })).data;
  if (invited.missingReset && language === "csharp") throw new FaultyExample("C# parsed a missing rate limit reset");
  const agentUserId = invited.userId;
  if (!agentUserId) throw new Error("missing invitation ID: " + invited.errorDetails?.errorCode);
  const pending = await api.get("/users/" + agentUserId);
  same("invitation address", pending.email === email, true);
  same("invitation", pending.userStatus, "ActivationSent");
  const userId = api.user;
  const authorize = () => call({ step: "authorize", userId, agentUserId });
  same("invited user ID", pending.userId, agentUserId);
  same("created user status", invited.userStatus, pending.userStatus);
  const first = (await authorize()).data;
  same("before activation", first.errorCode, "USER_NOT_FOUND");
  same("authorization status", first.status, 400);
  same("accepted invitation", (await browser("activate", { since, email, accessCode, password })).joined, true);
  const agent = await api.get("/users/" + agentUserId);
  same("activation", agent.userStatus, "Active");
  same("active agent", agent.email === email, true);
  const grants = async () => (await api.get(`/users/${agent.userId}/authorizations/agent`)).authorizations;
  same("no earlier grant", await grants(), []);
  let id;
  for (let i = 0; i < 2; i++) {
    const { data } = await authorize();
    if (data.errorCode) throw new Error("authorization: " + data.errorCode);
    const rows = await grants();
    same("grant count", rows.length, 1);
    const row = rows[0];
    same("principal", row.principalUser.userId, userId);
    same("agent", row.agentUser.userId, agent.userId);
    same("permission", row.permission, "Manage");
    if (!row.authorizationId) throw new Error("missing authorization ID");
    if (i) same("same authorization", row.authorizationId, id);
    if (data.authorizationId) same("returned authorization", data.authorizationId, row.authorizationId);
    id = row.authorizationId;
  }
  const signedIn = await api.signIn(browser, email, password);
  same("signed in agent", signedIn.user, agent.userId);
  const draft = client => client.post("/envelopes", { status: "created" });
  const own = (await draft(signedIn)).envelopeId;
  const principal = (await draft(api)).envelopeId;
  const path = "/envelopes?from_date=" + new Date(Date.now() - 10 * 86400000).toISOString();
  const list = async headers => ids((await signedIn.get(path, headers)).envelopes).sort();
  same("agent's own drafts", await list(), [own]);
  const expected = await list({ "X-DocuSign-Act-On-Behalf": userId });
  if (!principal || !own || !expected.includes(principal) || expected.includes(own)) {
    throw new Error("wrong envelope owner with the shared access header");
  }
  const { data } = await call({ step: "list", userId }, signedIn.token);
  same("principal's envelopes", ids(data.envelopes).sort(), expected);
}

export class NotOffered extends Error {}

const templateDocument = { documentId: "1", name: "Lorem Ipsum" };
const documentNames = docs => docs.map(pick(["documentId", "name"]));

function templateRoles({ signers, carbonCopies }, people) {
  for (const [roleName, rows, recipientId] of [["signer", signers, "1"], ["cc", carbonCopies, "2"]]) {
    const expected = { roleName, recipientId, routingOrder: recipientId, ...people?.[roleName] };
    same(roleName, rows?.map(pick(Object.keys(expected))), [expected]);
  }
  return signers[0].tabs;
}

// Ignore IDs assigned afresh to each copy. A radio takes its document from the group.
function placements(tabs) {
  return Object.entries(tabs).flatMap(([kind, entries]) => entries.flatMap(tab => {
    const place = (label, at) => [kind, label, tab.documentId, at.pageNumber, at.xPosition, at.yPosition];
    return kind === "radioGroupTabs" ? tab.radios.map(r => place([tab.groupName, r.value], r))
      : [place(tab.tabLabel, tab)];
  })).sort();
}

function expectedPlaces(language) {
  const at = (kind, label, x, y) => [kind + "Tabs", label, "1", "1", String(x), String(y)];
  return [
    at("signHere", "signHere", 191, 148),
    at("checkbox", "ckAuthorization", 75, 417), at("checkbox", "ckAuthentication", 75, 447),
    at("checkbox", "ckAgreement", 75, 478), at("checkbox", "ckAcknowledgement", 75, 508),
    at("text", "text", 153, 230), at("list", "list", 142, 291),
    at("numerical", "numericalCurrency", ["java", "csharp"].includes(language) ? 153 : 163, 260),
    at("radioGroup", ["radio1", "white"], 142, 384), at("radioGroup", ["radio1", "red"], 74, 384),
    at("radioGroup", ["radio1", "blue"], 220, 384),
  ].sort();
}

async function brands(number, call, api, made, browser) {
  const name = "Conformance " + randomBytes(6).toString("hex");
  if (number === 34) {
    const input = { brandName: name, defaultBrandLanguage: "en" };
    const { data } = await call(input);
    const brandId = data?.brands?.[0]?.brandId;
    if (!brandId) throw new Error("missing brand ID");
    const stored = await api.get("/brands/" + brandId);
    same("brand", pick(["brandId", ...Object.keys(input)])(stored), { brandId, ...input });
    return { brandId, brandName: name };
  }

  const signer = { ...PEOPLE.signer, email: `brand${number}@example.test` };
  const copy = { ...PEOPLE.copy, email: "brandcopy@example.test" };
  let brandId, since;
  if (number === 35) {
    brandId = made.brandId;
    // The mail names the account unless the brand supplies a company.
    await api.put("/brands/" + brandId, { brandCompany: made.brandName, isOverridingCompanyName: "true" });
    since = await browser("snapshot");
  } else {
    // Use 29's template and a fresh brand so 36 can run without 34.
    const result = await api.post("/brands", { brandName: name, defaultBrandLanguage: "en" });
    brandId = result.brands?.[0]?.brandId;
    if (!brandId) throw new Error("missing brand ID");
  }
  const { envelopeId } = await call({ signer, copy, brandId, templateId: made.templateId });
  if (!envelopeId) throw new Error("missing envelope ID");
  const path = "/envelopes/" + envelopeId;
  const stored = await api.get(path);
  same("brand", stored.brandId, brandId);
  same("status", stored.status, "sent");
  if (number === 35) {
    checkLink(await browser("invitation", { since, to: signer.email, company: made.brandName }), false);
  } else {
    const people = await api.get(path + "/recipients?include_tabs=true");
    same("template tabs", placements(templateRoles(people, { signer, cc: copy })), placements(made.tabs));
  }
}

async function signingGroup(call, api, browser) {
  const users = [1, 2].map(i => ({ userName: "Member " + i, email: `member${i}@example.test` }));
  const since = await browser("snapshot");
  const { envelopeId, data } = await call({ users, document: pdf("1", "Sign here") });
  if (!envelopeId || !data?.signingGroupId) throw new Error("missing envelope or group ID");
  const links = [];
  for (const { email } of users) {
    const url = await browser("invitation", { since, to: email });
    checkLink(url, false);
    links.push(url);
  }
  same("distinct invitations", links[0] !== links[1], true);
  const answer = await browser("sign", { url: links[0], expect: { name: users[0].userName } });
  same("finished", answer.finished, true);
  same("second member refused", (await browser("closed", { url: links[1] })).refused, true);
  const path = "/envelopes/" + envelopeId;
  await completed(api, path);
  const { signers } = await api.get(path + "/recipients");
  same("one signer", signers?.length, 1);
  const [person] = signers;
  same("group", person.signingGroupId, data.signingGroupId);
  same("status", person.status, "completed");
  same("acting member", person.name === users[0].userName && person.email === users[0].email, true);
}

async function createTemplate(call, api, language) {
  const name = "Example Signer and CC template" + (language === "java" ? "" : " v2");
  const matches = async () => (await api.get("/templates?search_text=" + encodeURIComponent(name)))
    .envelopeTemplates.filter(t => t.name === name).map(t => t.templateId);
  same("prior templates", await matches(), []);
  const { data } = await call({});
  const templateId = data?.templateId;
  if (!templateId) throw new Error("missing template ID");
  const expected = { templateId, templateName: name, createdNewTemplate: true };
  same("created", data, expected);
  const stored = await api.get(`/templates/${templateId}?include=documents,tabs`);
  same("template", pick(["templateId", "name"])(stored), { templateId, name });
  same("template document", documentNames(stored.documents), [templateDocument]);
  const tabs = templateRoles(stored.recipients);
  same("template tabs", placements(tabs), expectedPlaces(language));
  same("found again", (await call({})).data, { ...expected, createdNewTemplate: false });
  same("matching templates", await matches(), [templateId]);
  return { templateId, name, tabs };
}

function storedValues(tabs) {
  const selected = rows => rows.filter(row => row.selected === "true").map(row => row.value);
  const list = tabs.listTabs[0];
  same("selected option", selected(list.listItems), [list.value]);
  const group = tabs.radioGroupTabs[0];
  const radios = selected(group.radios);
  same("one radio", radios.length, 1);
  return Object.fromEntries([
    [list.tabLabel, list.value], [group.groupName, radios[0]],
    ...tabs.checkboxTabs.filter(t => t.selected === "true").map(t => [t.tabLabel, t.selected]),
    ...tabs.textTabs.map(t => [t.tabLabel, t.value]),
  ]);
}

async function templates(number, call, api, made, browser, language, returnUrl) {
  if (number === 29) return createTemplate(call, api, language);
  const envelopes = async () => ids((await api.get(lastDay())).envelopes).sort();
  if (number === 33) {
    const gap = NOT_OFFERED[`${number}, ${language}`];
    const before = await envelopes();
    const { data, envelopeId, url } = await call({});
    same("refusal returned no envelope or view", [envelopeId, url], [undefined, undefined]);
    same("refusal", data?.errorCode, "NOT_IMPLEMENTED_IN_THIS_RELEASE");
    same("field refused", data.message, "This release does not implement: " + gap.field);
    same("no envelope created", await envelopes(), before);
    throw new NotOffered(gap.reason);
  }

  const embedded = number !== 30;
  const since = embedded ? null : await browser("snapshot");
  const prior = number === 31 ? await envelopes() : [];
  const signer = { ...PEOPLE.signer, email: `template${number}@example.test` };
  const cc = { ...PEOPLE.copy, email: `copy${number}@example.test` };
  const answer = await call({ signer, copy: cc, templateId: made.templateId });
  let { envelopeId } = answer;
  if (number === 31) {
    // Java and C# return just a view.
    const added = (await envelopes()).filter(id => !prior.includes(id));
    same("new envelope", added, [envelopeId ?? added[0]]);
    envelopeId = added[0];
  }
  if (!envelopeId) throw new Error("missing envelope ID");
  const path = "/envelopes/" + envelopeId;
  const recipients = await api.get(path + "/recipients?include_tabs=true");
  const tabs = number === 31 ? recipients.signers[0].tabs : templateRoles(recipients, { signer, cc });
  const expected = placements(made.tabs);
  if (number === 31) {
    same("composite signer", recipients.signers.map(pick(["name", "email"])), [signer]);
    const docs = (await api.get(path + "/documents")).envelopeDocuments;
    same("documents", documentNames(docs.filter(d => d.documentId !== "certificate")),
      [templateDocument, { documentId: "2", name: "Appendix 1--Sales order" }]);
    same("appendix signature", tabs.signHereTabs.filter(t => t.documentId === "2").length, 1);
    same("copied tabs", placements(tabs).filter(t => t[2] === "1"), expected);
  } else {
    if (number === 32 && language !== "node") expected.push(["textTabs", "added text field", "1", "1", "280", "172"]);
    same("copied tabs", placements(tabs), expected.sort());
  }
  let values;
  if (number === 32) {
    values = { list: language === "csharp" ? "Green" : "green", ckAuthorization: "true", ckAgreement: "true",
      radio1: "white", text: language === "node" ? "Jabberwocky!" : "Jabberywocky!" };
    if (language !== "node") values["added text field"] = signer.name;
    same("stored values", storedValues(tabs), values);
    const fields = await api.get(path + "/custom_fields");
    same("custom field", fields.textCustomFields.map(pick(["name", "value"])),
      [{ name: "app metadata item", value: "1234567" }]);
  }
  const url = embedded ? answer.url : await browser("invitation", { since, to: signer.email });
  checkLink(url, embedded);
  const expect = { name: signer.name, template: true, values, returnUrl: embedded ? returnUrl : undefined };
  const { finished, seen } = await browser("sign", { url, expect });
  same("finished", finished, true);
  await completed(api, path);
  if (values) {
    same("shown to signer", seen.values, { ...values, list: "Green" });
    const form = formValues(await api.get(path + "/form_data"));
    // No example gives the number, so the signer types it.
    for (const [name, value] of Object.entries({ ...values, numericalCurrency: "$10.00" })) {
      same("signed " + name, form.filter(f => f.name === name).map(f => f.value), [value]);
    }
  }
  if (!embedded) {
    const end = Date.now() + 300_000;
    while (!await browser("count", { since, to: cc.email })) {
      if (Date.now() >= end) throw new Error("no mail for the copy");
      await sleep(250);
    }
  }
}

// Both clients load the same fields into their SDK's models.
function smokeInput(returnUrl) {
  const documents = [pdf("1", "Sign here")];
  const tabs = {
    signHereTabs: [{ anchorString: "Sign here", documentId: "1", anchorYOffset: "25" }],
    textTabs: [{ documentId: "1", pageNumber: "1", xPosition: "90", yPosition: "200",
      tabLabel: "city", value: "London" }],
  };
  const draft = {
    emailSubject: "Smoke", documents, status: "created",
    recipients: {
      signers: [{ ...signer, tabs }],
      carbonCopies: [{ ...PEOPLE.copy, recipientId: "2", routingOrder: "2" }],
    },
    customFields: { textCustomFields: [{ name: "order", value: "123" }] },
  };
  const template = {
    name: "Smoke", emailSubject: "By role", documents,
    recipients: { signers: [{ recipientId: "1", roleName: "Buyer", tabs }] },
  };
  const source = '<p>City <input data-ds-type="text" name="city"></p><p><ds-signature></ds-signature></p>';
  const clientUserId = "123";
  const html = {
    emailSubject: "Embedded", status: "sent",
    documents: [{ documentId: "1", name: "Terms", htmlDefinition: { source } }],
    recipients: { signers: [{ ...signer, clientUserId }] },
  };
  const view = { userName: signer.name, email: signer.email, clientUserId, returnUrl, authenticationMethod: "none" };
  return {
    draft, template, html, view, missing: randomUUID(), from: yesterday(),
    role: { ...PEOPLE.signer, roleName: "Buyer" },
  };
}

function smokeTabs(person) {
  same("signature", person.tabs.signHereTabs.length, 1);
  same("text", person.tabs.textTabs.map(t => t.tabLabel), ["city"]);
}

async function smoke(call, api, browser, returnUrl) {
  const input = smokeInput(returnUrl);
  const answers = await call(input);
  let step;
  async function next(wanted) {
    step = wanted;
    const { value } = await answers.next();
    if (value?.step !== wanted) throw new Error("missing " + wanted);
    return value;
  }
  async function envelope(id, status) {
    if (!id) throw new Error("missing envelope ID");
    const path = "/envelopes/" + id;
    const stored = await api.get(path);
    same("envelope ID", stored.envelopeId, id);
    same("status", stored.status, status);
    return path;
  }
  try {
    const { account } = await next("account");
    const info = await api.userInfo();
    same("user", info.sub, api.user);
    same("account", info.accounts.map(a => a.account_id), [account]);
    const { envelopeId: id } = await next("draft");
    const path = await envelope(id, "created");
    await next("sent");
    await envelope(id, "sent");
    await next("read");
    const people = await api.get(path + "/recipients?include_tabs=true");
    same("signer", people.signers.map(s => s.email), [signer.email]);
    same("copy", people.carbonCopies.map(c => c.email), [PEOPLE.copy.email]);
    smokeTabs(people.signers[0]);
    const [signature] = people.signers[0].tabs.signHereTabs;
    same("placed anchor", [signature.anchorString, signature.pageNumber], ["Sign here", "1"]);
    const docs = await api.get(path + "/documents");
    same("document", docs.envelopeDocuments.map(d => d.documentId), ["1"]);
    const fields = await api.get(path + "/custom_fields");
    same("order", fields.textCustomFields.map(pick(["name", "value"])), [{ name: "order", value: "123" }]);
    const form = await api.get(path + "/form_data");
    same("city", formValues(form).filter(f => f.name === "city").map(f => f.value), ["London"]);
    same("listed", ids((await api.get(lastDay())).envelopes).includes(id), true);
    const { pdf } = await next("pdf");
    const plain = await api.file(path + "/documents/combined");
    if (pdf !== plain || Buffer.from(plain, "base64").toString("latin1", 0, 5) !== "%PDF-") {
      throw new Error("combined PDF differs or is missing");
    }
    const { templateId, envelopeId: fromRole } = await next("template");
    if (!templateId || fromRole === id) throw new Error("missing template or new envelope");
    const template = await api.get(`/templates/${templateId}?include=documents,tabs`);
    same("template", template.templateId, templateId);
    const [role] = template.recipients.signers;
    same("role", role.roleName, "Buyer");
    smokeTabs(role);
    const rolePath = await envelope(fromRole, "sent");
    const [buyer] = (await api.get(rolePath + "/recipients?include_tabs=true")).signers;
    same("buyer", [buyer.roleName, buyer.email], ["Buyer", signer.email]);
    smokeTabs(buyer);
    const { envelopeId: embedded, url } = await next("html");
    if (!url || [id, fromRole].includes(embedded)) throw new Error("missing embedded envelope or view");
    checkLink(url, true);
    const htmlPath = await envelope(embedded, "sent");
    const [recipient] = (await api.get(htmlPath + "/recipients?include_tabs=true")).signers;
    smokeTabs(recipient);
    const expect = { name: signer.name, returnUrl, reflow: "Lisbon" };
    const signed = await browser("sign", { url, expect });
    same("signed", signed.finished, true);
    await completed(api, htmlPath);
    const values = formValues(await api.get(htmlPath + "/form_data"));
    same("signed city", values.filter(f => f.name === "city").map(f => f.value), ["Lisbon"]);
    await next("missing");
    let failure;
    try {
      await api.get("/envelopes/" + input.missing);
    } catch (error) {
      failure = error;
    }
    same("unknown envelope", failure?.status, 400);
    same("error code", JSON.parse(failure.body).errorCode, "ENVELOPE_DOES_NOT_EXIST");
    for (const bin of [true, false]) {
      await next(bin ? "deleted" : "restored");
      await envelope(id, "voided");
      for (const folder of ["recyclebin", "sentitems"]) {
        const [{ folderItems }] = (await api.get("/folders/" + folder)).folders;
        same(folder, ids(folderItems).includes(id), folder === "recyclebin" ? bin : !bin);
      }
    }
    step = "done";
    const last = await answers.next();
    if (last.done || last.value?.done !== true || Object.keys(last.value).length !== 1) throw new Error("missing done");
    same("last line", (await answers.next()).done, true);
  } catch (error) {
    throw new Error("smoke " + step + ": " + error.message);
  } finally {
    await answers.return();
  }
}

async function phone(number, call, api, browser) {
  const signer = { ...PEOPLE.signer, email: `phone${number}@example.test` };
  const copy = { ...PEOPLE.copy, email: `copy${number}@example.test` };
  const phoneNumber = "415555010" + (number - 37);
  const ccPhoneNumber = "415555011" + (number - 37);
  const to = "+1" + phoneNumber;
  const cc = "+1" + ccPhoneNumber;
  keep(phoneNumber, ccPhoneNumber, to, cc);
  const since = await browser("snapshot");
  const texts = await browser("textSnapshot");
  const { envelopeId } = await call({ signer, copy, phoneNumber, ccPhoneNumber });
  if (!envelopeId) throw new Error("missing envelope ID");
  const path = "/envelopes/" + envelopeId;
  const expect = { name: signer.name };
  let mail;
  if (number !== 38) {
    mail = await browser("invitation", { since, to: signer.email });
    checkLink(mail, false);
  }
  if (number === 37) {
    const answer = await browser("sign", { url: mail, expect, phone: { since: texts, to } });
    const { code, wrong } = answer.seen.phone;
    keep(code, wrong);
    same("wrong code tried", wrong !== code, true);
    same("finished", answer.finished, true);
    await completed(api, path);
    const { signers } = await api.get(path + "/recipients");
    const result = signers[0].recipientAuthenticationStatus?.identityVerificationResult;
    same("phone check", result?.status, "Pass");
    const { auditEvents } = await api.get(path + "/audit_events");
    const messages = auditEvents.flatMap(e => e.eventFields.filter(f => f.name === "Message").map(f => f.value));
    for (const event of ["Phone code incorrect", "Phone code accepted"]) {
      same(event, messages.some(m => m.startsWith(event) && m.includes("••••00")), true);
    }
    same("private number", JSON.stringify(auditEvents).includes(phoneNumber), false);
    const file = await api.file(path + "/documents/certificate");
    const pages = await browser("inspect", { files: { certificate: file } });
    const proof = pages.certificate.join("").replace(/\s/g, "");
    same("certificate proof", proof.includes("Codebytextto••••00verifiedat"), true);
    return;
  }

  const url = await browser("text", { since: texts, to, kind: "invitation" });
  checkLink(url, false);
  same("distinct invitations", url !== mail, true);
  const beforeSigning = await browser("textSnapshot");
  same("finished", (await browser("sign", { url, expect })).finished, true);
  await completed(api, path);
  const { signers, carbonCopies } = await api.get(path + "/recipients");
  const links = [];
  for (const [person, recipient, target] of [[signer, signers[0], to], [copy, carbonCopies[0], cc]]) {
    same("recipient", recipient.name, person.name);
    same("email address", recipient.email || "", number === 39 ? person.email : "");
    const link = await browser("text", { since: beforeSigning, to: target, kind: "completed" });
    keepLink(link);
    links.push(link);
    if (number === 39) {
      const download = await browser("download", { since, to: person.email });
      keepLink(download);
      links.push(download);
    }
  }
  same("separate copies", new Set(links).size, links.length);
  for (const [person, target, count] of [[signer, to, 2], [copy, cc, 1]]) {
    same("text count", await browser("textCount", { since: texts, to: target }), count);
    same("mail count", await browser("count", { since, to: person.email }), number === 39 ? count : 0);
  }
}
