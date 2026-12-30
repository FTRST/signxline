// Asks signxline's API in plain HTTP, without an SDK: to make what a scenario
// needs, and to look at what an example did a second time.
//
// signxline has no port on this machine. So the requests start in a container
// of the run that is there for nothing else.

import { createHash, randomBytes, sign } from "node:crypto";
import { run } from "./command.mjs";
import { HOSTS } from "./network.mjs";
import { keep } from "./secrets.mjs";

const [OAUTH, REST] = HOSTS;
export const BASE_PATH = `https://${REST}/restapi`;

// Takes one request on its input, so that no token stands in a command.
const SEND = `
let text = "";
for await (const part of process.stdin) text += part;
const { url, binary, ...options } = JSON.parse(text);
const answer = await fetch(url, { redirect: "error", ...options });
console.log(JSON.stringify({ status: answer.status, body: binary && answer.ok ? Buffer.from(await answer.arrayBuffer()).toString("base64") : await answer.text() }));`;

async function send(container, request) {
  const args = ["exec", "-i", container, "node", "--input-type=module", "-e", SEND];
  const { stdout } = await run("docker", args, { input: JSON.stringify(request), timeout: 300_000 });
  const { status, body } = JSON.parse(stdout.toString());
  if (status < 200 || status > 299) {
    throw Object.assign(new Error(`${request.method} ${request.url}: ${status} ${body}`), { status, body });
  }
  return request.binary ? body : JSON.parse(body);
}

// Signs in with the JWT grant, as the run's own user. `app` is app.json and
// `key` the private key beside it.
export async function connect(container, app, key) {
  const part = (value) => Buffer.from(JSON.stringify(value)).toString("base64url");
  const now = Math.floor(Date.now() / 1000);
  const claims = { iss: app.integrationKey, sub: app.user, aud: OAUTH, iat: now, exp: now + 3600 };
  const text = `${part({ alg: "RS256", typ: "JWT" })}.${part({ ...claims, scope: "signature impersonation" })}`;
  const assertion = `${text}.${sign("sha256", Buffer.from(text), key).toString("base64url")}`;
  keep(assertion);
  const { access_token: token } = await send(container, {
    method: "POST",
    url: `https://${OAUTH}/oauth/token`,
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({ grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion }).toString(),
  });
  keep(token);

  return client(container, app, key, token);
}

function client(container, app, key, token) {
  const call = (method, path, body, binary = false, headers = {}) =>
    send(container, {
      method, binary,
      url: `${BASE_PATH}/v2.1/accounts/${app.account}${path}`,
      headers: { ...headers, authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: body && JSON.stringify(body),
    });
  return {
    token, user: app.user,
    userInfo: () => send(container, {
      method: "GET", url: `https://${OAUTH}/oauth/userinfo`, headers: { authorization: `Bearer ${token}` },
    }),
    viewer: () => connect(container, { ...app, user: app.viewer }, key),
    async signIn(browser, email, password) {
      const verifier = randomBytes(32).toString("base64url");
      const state = randomBytes(24).toString("hex");
      const redirect = "https://return.example.test/agent";
      const params = new URLSearchParams({
        response_type: "code", client_id: app.integrationKey, redirect_uri: redirect, state,
        scope: "signature", code_challenge_method: "S256",
        code_challenge: createHash("sha256").update(verifier).digest("base64url"),
      });
      const url = `https://${OAUTH}/oauth/auth?${params}`;
      const answer = await browser("login", { url, redirect, email, password });
      if (!answer.code || answer.state !== state) throw new Error("wrong agent sign-in response");
      keep(verifier, answer.code);
      const { access_token } = await send(container, {
        method: "POST", url: `https://${OAUTH}/oauth/token`,
        headers: { "content-type": "application/x-www-form-urlencoded" },
        body: new URLSearchParams({
          grant_type: "authorization_code", client_id: app.integrationKey,
          redirect_uri: redirect, code: answer.code, code_verifier: verifier,
        }).toString(),
      });
      keep(access_token);
      const { sub } = await send(container, {
        method: "GET", url: `https://${OAUTH}/oauth/userinfo`, headers: { authorization: `Bearer ${access_token}` },
      });
      return client(container, { ...app, user: sub }, key, access_token);
    },
    async consoleView(check, url, start, scope) {
      // Keep both addresses out of process arguments, diagnostics and logs.
      const script = `
        let input = "";
        for await (const part of process.stdin) input += part;
        const target = {};
        try {
          await (${check})(...JSON.parse(input), target);
          console.log(JSON.stringify(target));
        } catch { process.exitCode = 1; }`;
      try {
        const args = ["exec", "-i", container, "node", "--input-type=module", "-e", script];
        const result = await run("docker", args, { input: JSON.stringify([url, start, scope]), timeout: 300_000 });
        return JSON.parse(result.stdout.toString()).id;
      } catch {
        throw new Error("console check failed at " + start);
      }
    },
    observer: () => connect(container, { ...app, user: app.observer }, key),
    put: (path, body) => call("PUT", path, body),
    file: (path) => call("GET", path, undefined, true),
    get: (path, headers) => call("GET", path, undefined, false, headers),
    post: (path, body) => call("POST", path, body),
  };
}
