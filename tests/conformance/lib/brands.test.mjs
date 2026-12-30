import assert from "node:assert/strict";
import { test } from "node:test";
import { answerOf, runScenario } from "./scenarios.mjs";

const link = letter => "https://sign.example.test/s/" + letter.repeat(43);

test("34 reads back the brand and language", async () => {
  let brand;
  const run = change => runScenario(34, async input => {
    brand = { ...input, brandId: "b" };
    return { data: { brands: [brand] } };
  }, { get: async path => {
    assert.equal(path, "/brands/b");
    return { ...brand, ...change };
  } });
  assert.equal((await run()).brandId, "b");
  for (const key of ["brandId", "brandName", "defaultBrandLanguage"]) await assert.rejects(run({ [key]: "wrong" }));
});

for (const number of [35, 36]) test(number + " checks the sent brand", async () => {
  const made = number === 35 ? { brandId: "b", brandName: "Company" } : { templateId: "t", tabs: {} };
  let company, to, checked, roles;
  const run = (change, badMail = false) => runScenario(number, async input => {
    assert.equal(input.brandId, "b");
    assert.equal(input.templateId, made.templateId);
    to = input.signer.email;
    roles = {
      signers: [{ ...input.signer, recipientId: "1", routingOrder: "1", roleName: "signer", tabs: {} }],
      carbonCopies: [{ ...input.copy, recipientId: "2", routingOrder: "2", roleName: "cc" }],
    };
    return { envelopeId: "e" };
  }, {
    post: async path => {
      assert.equal(path, "/brands");
      return { brands: [{ brandId: "b" }] };
    },
    put: async (path, body) => {
      assert.equal(path, "/brands/b");
      assert.equal(body.isOverridingCompanyName, "true");
      company = body.brandCompany;
    },
    get: async path => {
      if (path === "/envelopes/e/recipients?include_tabs=true") return roles;
      assert.equal(path, "/envelopes/e");
      return { status: "sent", brandId: "b", ...change };
    },
  }, made, async (action, input) => {
    if (action === "snapshot") return [];
    assert.equal(input.to, to);
    assert.equal(input.company, "Company");
    checked = true;
    return badMail ? null : link("a");
  });
  await run();
  if (number === 35) {
    assert.deepEqual([company, checked], ["Company", true]);
    await assert.rejects(run({}, true), /signing address/);
  }
  await assert.rejects(run({ brandId: "other" }), /brand/);
  await assert.rejects(run({ status: "created" }), /status/);
});

test("only the first member signs", async () => {
  const run = async fault => {
    let users, signed, refused;
    await runScenario("groups", async input => {
      users = input.users;
      return { envelopeId: "e", data: { signingGroupId: "7" } };
    }, { get: async path => {
      if (path === "/envelopes/e") return { status: "completed" };
      assert.equal(path, "/envelopes/e/recipients");
      const person = users[Number(fault === "person")];
      return { signers: [{ name: person.userName, email: person.email, status: fault === "unsigned" ? "sent" : "completed",
        signingGroupId: fault === "group" ? "8" : "7" }] };
    } }, null, async (action, input) => {
      if (action === "snapshot") return [];
      if (action === "invitation") return link(input.to === users[0].email || fault === "same" ? "a" : "b");
      if (action === "sign") {
        assert.equal(input.url, link("a"));
        signed = true;
        return { finished: true };
      }
      assert.equal(action, "closed");
      assert.ok(signed);
      assert.equal(input.url, link("b"));
      refused = true;
      return { refused: fault !== "accepted" };
    });
    assert.ok(refused);
  };
  await run();
  for (const fault of ["same", "accepted", "person", "group", "unsigned"]) await assert.rejects(run(fault));
});

test("a driver failure keeps member details out of errors", () => {
  for (const line of ["private", '{"error":"private"}']) {
    assert.throws(() => answerOf(line, 1, "groups"), { message: "signing group driver failed" });
  }
});
