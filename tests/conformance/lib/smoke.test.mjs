import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { dialogue } from "./command.mjs";
import { CLIENTS, parsePins } from "./pins.mjs";
import { check } from "./results.mjs";
import { PEOPLE, runScenario } from "./scenarios.mjs";
import { weeklyCells } from "./weekly.mjs";
import { ownOf } from "./sealed.mjs";

const read = path => readFileSync(new URL(path, import.meta.url), "utf8");
const pins = parsePins(read("../pins.toml"));

test("clients have only smoke, with the version in the report, matrix and lock", () => {
  for (const language of CLIENTS) {
    assert.deepEqual(ownOf(undefined, false, language), ["smoke"]);
    assert.deepEqual(ownOf("settings", false, language), []);
    const runs = [{ result: "pass", log: "logs/smoke.txt" }];
    const own = [{ language, check: "smoke", result: "pass", runs }];
    const report = { pins, mode: "dev", kind: "partial", cells: [], own };
    const options = { languages: [language], pins };
    assert.deepEqual(check(report, options), { problems: [], compared: 0 });
    assert.ok(check({ ...report, own: [] }, options).problems.length);
    assert.deepEqual(weeklyCells(report), [{ language, scenario: "smoke", result: "pass" }]);
    runs[0].result = "fail";
    assert.equal(weeklyCells(report)[0].result, "fail");
    runs[0].result = "pass";
    const sdk = pins.clients[language].sdk;
    const matrix = read("../../../docs/compat/matrix.md").replace(sdk, "old");
    assert.ok(check(report, { ...options, matrix }).problems.length);
    const [name, version] = sdk.split(" ");
    if (language === "ruby") {
      assert.ok(read("../ruby/Gemfile.lock").includes(name + " (" + version + ") sha256="));
    } else {
      const packages = JSON.parse(read("../php/composer.lock")).packages;
      assert.equal(packages.find(p => p.name === name).version, "v" + version);
    }
  }
});

test("the client waits for a check and must exit successfully", async () => {
  const script = `echo '{"step":"draft"}'; read reply; [ "$reply" = ok ] && echo '{"done":true}'; exit 1`;
  const lines = dialogue("sh", ["-c", script]);
  assert.equal((await lines.next()).value.step, "draft");
  assert.equal((await lines.next()).value.done, true);
  await assert.rejects(lines.next(), /stopped/);
});

async function run({ absent, silent, wrongPdf } = {}) {
  const pdf = Buffer.from("%PDF-test").toString("base64");
  const first = { envelopeId: "draft" };
  let step, missing;
  async function* client(input) {
    missing = input.missing;
    for (const answer of [
      { step: "account", account: "account" }, { step: "draft", ...first }, { step: "sent" },
      { step: "read" }, { step: "pdf", pdf }, { step: "template", envelopeId: "role", templateId: "t" },
      { step: "html", envelopeId: "html", url: "https://sign.example.test/signing/view/" + "a".repeat(43) },
      { step: "missing" }, { step: "deleted" }, { step: "restored" },
    ]) {
      step = answer.step;
      yield answer;
    }
    if (!silent) yield { done: true };
  }
  const tabs = { signHereTabs: [{ anchorString: "Sign here", pageNumber: "1" }], textTabs: [{ tabLabel: "city" }] };
  const api = {
    user: "user", userInfo: () => ({ sub: "user", accounts: [{ account_id: "account" }] }),
    file: () => wrongPdf ? pdf + "A" : pdf,
    get(path) {
      if (path === "/envelopes/" + missing) {
        throw Object.assign(new Error(), { status: 400, body: '{"errorCode":"ENVELOPE_DOES_NOT_EXIST"}' });
      }
      if (path.startsWith("/folders/")) {
        const present = (step === "deleted") === path.endsWith("recyclebin");
        return { folders: [{ folderItems: present ? [first] : [] }] };
      }
      if (path.startsWith("/templates/")) return { templateId: "t", recipients: { signers: [{ roleName: "Buyer", tabs }] } };
      if (path.startsWith("/envelopes?")) return { envelopes: [first] };
      const [, , envelopeId, part] = path.split("/");
      if (absent === envelopeId) throw new Error("no such envelope");
      if (part === "documents") return { envelopeDocuments: [{ documentId: "1" }] };
      if (part === "custom_fields") return { textCustomFields: [{ name: "order", value: "123" }] };
      if (part === "recipients?include_tabs=true") return { signers: [{ ...PEOPLE.signer, roleName: "Buyer", tabs }], carbonCopies: [PEOPLE.copy] };
      if (part === "form_data") {
        const value = envelopeId === "html" ? "Lisbon" : "London";
        return { recipientFormData: [{ formData: [{ name: "city", value }] }] };
      }
      const status = { draft: "created", signed: "completed", deleted: "voided", restored: "voided" }[step] ?? "sent";
      return { envelopeId, status };
    },
  };
  await runScenario("smoke", client, api, null, () => {
    step = "signed";
    return { finished: true };
  });
}

test("smoke needs each envelope, the same PDF and a final done", async () => {
  await run();
  for (const absent of ["draft", "role", "html"]) await assert.rejects(run({ absent }), /no such envelope/);
  await assert.rejects(run({ silent: true }), /done/);
  await assert.rejects(run({ wrongPdf: true }), /PDF/);
});
