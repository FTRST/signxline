import assert from "node:assert/strict";
import { test } from "node:test";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { folder } from "./fixture.mjs";
import { run } from "./command.mjs";
import { checkRefusals, configureIdentity, progress } from "./identity.mjs";
import { hide } from "./secrets.mjs";

test("identity seeds matching confidential credentials, independent users and no SDK consent", async t => {
  const dir = folder(t);
  for (const name of ["server", "trust"]) await mkdir(dir + "/" + name);
  for (const path of ["server/tls.key", "server/tls.crt", "trust/ca.crt"]) await writeFile(dir + "/" + path, path);
  const seed = { accounts: [{ id: "account" }], users: ["sender", "observer", "viewer"].map(email => ({ email })),
    integration_keys: [], consents: [] };
  const identity = {};
  const config = await configureIdentity(dir, seed, identity);
  const read = path => readFile(dir + "/" + path, "utf8");
  const [tenant] = JSON.parse(await read("provider/seed.yaml")).tenants;
  const [client] = tenant.clients;
  assert.deepEqual(client.callbacks, ["https://account-d.docusign.com/oauth/oidc/callback"]);
  assert.equal(client.client_secret, await read("server/oidc"));
  assert.match(config, /password_login: true/);
  assert.match(config, /issuer: https:\/\/login.example.test\//);
  assert.equal(await read("server/ca.crt"), "trust/ca.crt");
  assert.deepEqual(tenant.users.map(u => u.email_verified), [true, false, true, true]);
  assert.equal(new Set(tenant.users.map(u => u.password)).size, 4);
  for (const secret of [client.client_secret, ...tenant.users.map(u => u.password)]) {
    assert.ok(!hide(secret).includes(secret));
    assert.ok(!config.includes(secret));
  }
  assert.equal(seed.integration_keys[0].id, identity.key);
  assert.deepEqual(seed.consents, []);
});

test("each refusal must be explicit, with unlink immediately before the sender retries", async () => {
  const users = { unverified: "unverified", denied: "denied", sender: "sender" };
  const events = [];
  const check = accepted => checkRefusals(users, async (user, mode) => {
    assert.equal(mode, "deny");
    events.push(user);
    return { refused: user !== accepted };
  }, () => events.push("unlink"), () => {});
  await check();
  assert.deepEqual(events, ["unverified", "denied", "unlink", "sender"]);
  for (const user of Object.values(users)) await assert.rejects(check(user), /missing refusal/);
});

test("split status lines survive, arbitrary child diagnostics stay private", () => {
  const lines = [];
  const consume = progress(line => lines.push(line));
  consume(Buffer.from("identity: send env"));
  consume(Buffer.from("elope\nidentity: secret\nidentity: check provider callback?code=x\n"));
  consume(Buffer.from("error with credentials\nidentity: verify user information\n"));
  assert.deepEqual(lines, ["send envelope", "verify user information"]);
});

test("commands stream only known identity steps even on failure", async () => {
  const steps = [];
  const result = await run("sh", ["-c", "echo 'identity: send envelope' >&2; echo private >&2; exit 1"], {
    check: false, onStderr: progress(name => steps.push(name)),
  });
  assert.equal(result.status, 1);
  assert.deepEqual(steps, ["send envelope"]);
});
