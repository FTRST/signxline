import { randomBytes, randomUUID } from "node:crypto";
import { chmod, copyFile, mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { run } from "./command.mjs";
import { keep } from "./secrets.mjs";

const issuer = "https://login.example.test/";
const oauth = "https://account-d.docusign.com";
const redirect = "https://return.example.test/identity";

export async function configureIdentity(dir, seed, identity) {
  const provider = join(dir, "provider");
  await mkdir(provider);
  for (const file of ["tls.crt", "tls.key"]) {
    await copyFile(join(dir, "server", file), join(provider, file));
    await chmod(join(provider, file), 0o644);
  }
  await copyFile(join(dir, "trust/ca.crt"), join(dir, "server/ca.crt"));
  const secret = randomBytes(32).toString("hex");
  const master = randomBytes(32).toString("base64");
  keep(secret, master);
  await writeFile(join(dir, "server/oidc"), secret);
  const connection = "Username-Password-Authentication";
  const users = [...seed.users.map(u => u.email), "guest@example.test"].map((email, i) => ({
    email, connection, email_verified: i !== 1, password: "Ax7!" + randomBytes(20).toString("hex"),
  }));
  keep(...users.map(u => u.password));
  const tenant = {
    name: "login", domains: ["login.example.test"], default_directory: connection,
    connections: [{ name: connection, enabled_clients: ["signxline"] }],
    clients: [{
      client_id: "signxline", name: "signxline", app_type: "regular_web",
      client_secret: secret, token_endpoint_auth_method: "client_secret_basic",
      grant_types: ["authorization_code"], callbacks: [oauth + "/oauth/oidc/callback"],
    }],
    users,
  };
  await writeFile(join(provider, "seed.yaml"), JSON.stringify({ tenants: [tenant] }));
  await writeFile(join(provider, "config.yaml"), JSON.stringify({
    server: { base_domain: "example.test", tls_cert_file: "/provider/tls.crt", tls_key_file: "/provider/tls.key" },
    security: { master_key: master }, seed: "/provider/seed.yaml",
  }));
  // The API fixture keeps its JWT key and grants. The SDK must ask for consent.
  identity.key = randomUUID();
  identity.users = users;
  seed.integration_keys.push({
    id: identity.key, account: seed.accounts[0].id, name: "Identity SDK", scopes: ["signature"],
    redirect_uris: [redirect], rsa_keys: [],
  });
  return `
oauth_url: ${oauth}
oidc:
  name: zeroauthy
  issuer: ${issuer}
  client_id: signxline
  client_secret_file: /run/conformance/oidc
  client_auth: basic
  ca_file: /run/conformance/ca.crt
  password_login: true
`;
}

// Child diagnostics may include codes, URLs and request headers. Only forward
// stages defined here or in the two drivers, never their error messages.
const stages = new Set([
  "read invitation mail", "check password option and choose provider", "enter provider credentials",
  "check provider callback", "reopen invitation in signed in session", "allow access and collect authorization code",
  "exchange authorization code", "verify user information", "send envelope",
  "check provider discovery", "check sign in page",
]);

export function progress(report) {
  let pending = "";
  return chunk => {
    const lines = (pending + chunk).split("\n");
    pending = lines.pop();
    for (const line of lines) {
      const stage = line.slice("identity: ".length);
      if (line.startsWith("identity: ") && stages.has(stage)) report(stage);
    }
  };
}

async function execute(project, service, command, request) {
  let stage = service + " command";
  const onStderr = progress(name => {
    stage = name;
    console.log("identity: " + name);
  });
  const { status, stdout } = await run("docker", [
    "exec", "-i", project + "-" + service + "-1", ...command,
  ], { input: JSON.stringify(request), check: false, timeout: 330_000, onStderr });
  if (status !== 0) throw new Error(`identity: ${stage} failed (${service}, exit ${status})`);
  if (!request) return stdout.toString();
  try {
    return JSON.parse(stdout.toString());
  } catch {
    throw new Error(service + " gave no valid identity result");
  }
}

export async function checkIdentity(project, dir, app, { key, users }, connectApi, isolated) {
  const step = name => console.log("identity: " + name);
  const cli = (...args) => execute(project, "server", ["signxline", "--config", "/etc/signxline/config.yaml", ...args]);
  const sdk = input => execute(project, "node", ["node", "/harness/identity.cjs"], { key, redirect, ...input });
  const browser = (user, mode, extra) => execute(project, "signer", ["node", "sign.mjs"], {
    action: "identity", mode, email: user.email, password: user.password, ...extra,
  });
  const ready = () => execute(project, "client", ["node", "--input-type=module", "-e", `
    for (const url of ["${issuer}.well-known/openid-configuration", "${oauth}/console/login"]) {
      console.error(url.endsWith("/login") ? "identity: check sign in page" : "identity: check provider discovery");
      const end = Date.now() + 300000;
      while (!await fetch(url).then(r => r.ok, () => false)) {
        if (Date.now() >= end) process.exit(1);
        await new Promise(resolve => setTimeout(resolve, 250));
      }
    }`]);
  const [sender, unverified, denied, guest] = users;
  step("waiting for discovery and sign-in");
  await ready();
  step("allow passwordless sender and unverified control");
  for (const id of [app.user, app.observer]) await cli("user", "identity", "allow", "--user", id);
  step("create confidential SDK key secret");
  const secret = (await cli("integration-key", "secret", "add", "--key", key)).match(/^secret: (.+)$/m)?.[1];
  if (!secret) throw new Error("missing SDK secret");
  const state = randomUUID();
  keep(secret, state);
  step("build SDK authorization URL");
  const { url } = await sdk({ state });
  if (new URL(url).origin !== oauth) throw new Error("wrong SDK authorization origin");
  step("browser sign-in and SDK consent");
  const answer = await browser(sender, "sdk", { url, redirect });
  if (!answer.code || answer.state !== state) throw new Error("missing SDK code or wrong state");
  keep(answer.code);
  step("use SDK to exchange code, read user information and send");
  const sent = await sdk({ secret, code: answer.code, account: app.account, user: app.user });
  if (!sent.envelopeId) throw new Error("SDK did not send an envelope");

  step("restart signxline with password login disabled");
  const config = join(dir, "server/config.yaml");
  await writeFile(config, (await readFile(config, "utf8")).replace("password_login: true", "password_login: false"));
  await run("docker", ["restart", project + "-server-1"]);
  await ready();
  await isolated();
  step("invite a new person");
  const api = await connectApi();
  const result = await api.post("/users", { newUsers: [{ userName: "New Guest", email: guest.email }] });
  const id = result.newUsers?.[0]?.userId;
  if (!id) throw new Error("invitation missing user ID");
  step("sign in from the invitation, reopen and accept");
  if (!(await browser(guest, "invite")).joined) throw new Error("invitation not accepted");
  step("verify active membership");
  const member = await api.get("/users/" + id);
  if (member.userStatus !== "Active" || member.email !== guest.email) throw new Error("guest membership missing");
  await checkRefusals({ unverified, denied, sender }, browser,
    () => cli("user", "identity", "unlink", "--user", app.user), step);
  await isolated();
}

export async function checkRefusals({ unverified, denied, sender }, browser, unlink, step) {
  for (const [user, reason] of [[unverified, "unverified address"], [denied, "no permit"], [sender, "unlinked"]]) {
    if (user === sender) {
      step("unlink sender");
      await unlink();
    }
    step("expect sign-in refused (403) for " + reason);
    if (!(await browser(user, "deny")).refused) throw new Error("missing refusal for " + reason);
  }
}
