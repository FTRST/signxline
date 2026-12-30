import assert from "node:assert/strict";
import { test } from "node:test";
import { runScenario } from "./scenarios.mjs";
import { hide } from "./secrets.mjs";

const link = (letter, path = "s") => "https://sign.example.test/" + path + "/" + letter.repeat(43);

async function run(number, fault) {
  let input, signed = false;
  const call = async page => {
    input = page;
    assert.match(page.phoneNumber, /^41555501\d\d$/);
    assert.match(page.ccPhoneNumber, /^41555501\d\d$/);
    assert.notEqual(page.phoneNumber, page.ccPhoneNumber);
    return { envelopeId: "e" };
  };
  const api = {
    async get(path) {
      assert.ok(signed);
      if (path === "/envelopes/e") return { status: "completed" };
      if (path === "/envelopes/e/audit_events") {
        const auditEvents = ["incorrect", "accepted"].map(result => ({
          eventFields: [{ name: "Message", value: "Phone code " + result + (fault === "mask" ? "" : " (number: ••••00)") }],
        }));
        return { auditEvents };
      }
      assert.equal(path, "/envelopes/e/recipients");
      const person = p => number === 38 ? { name: p.name } : p;
      const identityVerificationResult = { status: fault === "proof" ? "Fail" : "Pass" };
      return {
        signers: [{ ...person(input.signer), recipientAuthenticationStatus: { identityVerificationResult } }],
        carbonCopies: [person(input.copy)],
      };
    },
    async file(path) {
      assert.equal(path, "/envelopes/e/documents/certificate");
      return "file";
    },
  };
  const browser = async (action, args) => {
    if (action === "snapshot" || action === "textSnapshot") return [];
    const signer = "+1" + input.phoneNumber;
    const cc = "+1" + input.ccPhoneNumber;
    switch (action) {
      case "invitation":
        assert.notEqual(number, 38);
        assert.equal(args.to, input.signer.email);
        return link("a");
      case "sign":
        assert.equal(args.url, link(number === 37 ? "a" : "b"));
        if (number === 37) assert.equal(args.phone.to, signer);
        signed = true;
        return { finished: true, seen: { phone: { code: "012345", wrong: "000000" } } };
      case "inspect":
        assert.equal(args.files.certificate, "file");
        return { certificate: [fault === "certificate" ? "Email link" : "Code by text to ••••00 verified at noon"] };
      case "text":
        assert.ok([signer, cc].includes(args.to));
        if (!signed) {
          assert.equal(args.to, signer);
          assert.equal(args.kind, "invitation");
          return link(fault === "shared" ? "a" : "b");
        }
        assert.equal(args.kind, "completed");
        return link(args.to === signer ? "c" : "d", "signing/d");
      case "download":
        assert.equal(number, 39);
        return link(args.to === input.signer.email ? "e" : "f", "signing/d");
      case "count":
        return (number === 38 ? 0 : args.to === input.signer.email ? 2 : 1) + Number(fault === "mail");
      case "textCount":
        return (args.to === signer ? 2 : 1) + Number(fault === "duplicate");
      default: assert.fail(action);
    }
  };
  await runScenario(number, call, api, undefined, browser);
  assert.ok(signed);
  for (const value of [input.phoneNumber, "+1" + input.phoneNumber, link(number === 38 ? "b" : "a").slice(-43)]) {
    assert.ok(!hide(value).includes(value));
  }
}

test("37 checks the phone result, masked trail and certificate", async () => {
  await run(37);
  assert.ok(!hide("012345").includes("012345"));
  await assert.rejects(run(37, "proof"), /phone check/);
  await assert.rejects(run(37, "mask"), /Phone code/);
  await assert.rejects(run(37, "certificate"), /certificate proof/);
});

for (const number of [38, 39]) test(number + " checks each delivery once", async () => {
  await run(number);
  await assert.rejects(run(number, "mail"), /mail count/);
  await assert.rejects(run(number, "duplicate"), /text count/);
  if (number === 39) await assert.rejects(run(number, "shared"), /distinct invitations/);
});
