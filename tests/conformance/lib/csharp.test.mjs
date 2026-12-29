import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { builtRunner, inRunner } from "./fixture.mjs";
import { parsePins } from "./pins.mjs";

const { tests } = parsePins(readFileSync(new URL("../pins.toml", import.meta.url), "utf8")).sources.csharp;

test("C# pins one test for each suite", () => {
  assert.deepEqual(tests, {
    1: ["EmbeddedSigningCeremony_CorrectInputParameters_ReturnsEnvelopeIdAndRedirectUrl"],
    2: ["SigningViaEmail_CorrectInputParameters_ReturnEnvelopeId"],
    10: ["SetEnvelopeTabValue_CorrectInputParameters_ReturnsEnvelopeIdAndRedirectURL"],
  });
});

test("C# runs the pinned tests and refuses missing and skipped tests", async (t) => {
  const run = await builtRunner(t, "csharp");
  for (const [scenario, [name]] of Object.entries(tests)) {
    const { status, lines } = run(["suite", scenario]);
    assert.equal(status, 1);
    assert.equal(lines.length, 1);
    const result = JSON.parse(lines[0]);
    assert.equal(result.name, name);
    assert.equal(result.result, "fail");
    assert.ok(result.error);
    assert.doesNotMatch(result.error, /found \d+ tests named|skipped:/);
  }
  assert.equal(run(["suite", "3"]).status, 2);
  for (const [name, status] of [["Missing", 1], ["Skipped", 1], ["Passed", 0], ["DocumentList", 0]]) {
    const answer = run(["dotnet", "/build/out/Driver.dll", "suite", name]);
    assert.equal(answer.status, status);
    const result = JSON.parse(answer.lines.join("\n"));
    assert.equal(result.name, name);
    assert.equal(result.result, status ? "fail" : "pass");
  }
  const answer = run(["driver", "24", "{}"]);
  assert.equal(answer.status, 1);
  assert.match(JSON.parse(answer.lines.join("\n")).error, /scenario 24/);
});

test("the C# image contains exactly the packages in the list with their hashes", async (t) => {
  const { status, lines } = await inRunner(t, "csharp", ["bash", "-c", "cd /deps && sha256sum *.nupkg"]);
  assert.equal(status, 0);
  const listed = readFileSync(new URL("../csharp/packages.lock", import.meta.url), "utf8").trim().split("\n");
  const expected = listed.map((line) => {
    const [hash, name, version, url, ...licence] = line.split(/ +/);
    const file = `${name}.${version}.nupkg`;
    assert.equal(url, `https://api.nuget.org/v3-flatcontainer/${name}/${version}/${file}`);
    assert.ok(licence.length);
    return `${hash}  ${file}`;
  });
  assert.deepEqual(lines.sort(), expected.sort());
});

test("C# in-person signing returns only a URL, so check the newly created guest envelope", async () => {
  const { answerOf, runScenario } = await import("./scenarios.mjs");
  const url = "https://sign.example.test/signing/view/" + "x".repeat(43);
  const returnUrl = "https://app.example.test/ds-return";
  let guest;
  let signed = false;
  const call = async input => {
    guest = input.signer.name;
    return answerOf(JSON.stringify({ url }), 0, 20);
  };
  const api = { get: async path => {
    if (path.startsWith("/envelopes?")) {
      const envelopes = [{ envelopeId: "old" }];
      if (signed) envelopes.push({ envelopeId: "new" });
      return { envelopes };
    }
    if (path === "/envelopes/new/recipients") return { inPersonSigners: [{ signerName: guest }] };
    assert.equal(path, "/envelopes/new");
    return { status: "completed" };
  } };
  const browser = async (action, input) => {
    if (action === "snapshot") return [];
    assert.equal(action, "sign");
    assert.deepEqual(input, { url, expect: { name: guest, hosted: true, returnUrl } });
    signed = true;
    return { finished: true };
  };
  await runScenario(20, call, api, null, browser, returnUrl, "csharp");
  assert.ok(signed);
});
