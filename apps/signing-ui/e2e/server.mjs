import { execFileSync, spawn } from "node:child_process";
import { createSign, generateKeyPairSync, randomUUID } from "node:crypto";
import { once } from "node:events";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:https";
import { join, resolve } from "node:path";
import { request } from "playwright-core";

// Ports of its own for each worker, below those that systems give out by
// themselves: a port that was only looked up as free can be taken meanwhile.
const port = 18080 + 10 * Number(process.env.TEST_PARALLEL_INDEX ?? 0);
const parentPort = port + 1;
const metricsPort = port + 2;
export const origin = "https://localhost:" + port;
const parent = `https://127.0.0.1:${parentPort}/`;
const key = "7c41e0a2-5d93-4b8f-a6e1-2f9d8c3b4a05";
const account = "/restapi/v2.1/accounts/0b9e2d4c-3f1a-4c8e-9d2b-6a7f1e5c3b01";

/** @param {string} mail @param {string} address */
export function link(mail, address, completed = false) {
  const to = mail.match(/^To: (.+)$/im)?.[1];
  if (to !== address && !to?.includes("<" + address + ">")) return;
  const boundary = mail.match(/boundary="([^"]+)"/i)?.[1];
  if (!boundary) return;
  for (const part of mail.split("--" + boundary)) {
    const [headers, ...lines] = part.split("\r\n\r\n");
    if (!/^Content-Type: text\/plain/im.test(headers)) continue;
    let body = lines.join("\r\n\r\n");
    if (/encoding: base64/i.test(headers)) body = Buffer.from(body, "base64").toString();
    if (/encoding: quoted-printable/i.test(headers)) {
      body = body.replace(/=\r\n/g, "").replace(/=([0-9a-f]{2})/gi, (_, hex) => String.fromCharCode(parseInt(hex, 16)));
    }
    return body.split(/\s+/).find(word => word.startsWith(origin + (completed ? "/signing/d/" : "/s/")) || (!completed && word.startsWith(origin + "/oauth/signup/finish#")));
  }
}

// One US Letter page with known positions and two lines in reading order.
export function document() {
  const stream = "BT /F1 16 Tf 72 740 Td (First clause) Tj 0 -26 Td (Second clause) Tj ET\n";
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
    "<< /Length " + stream.length + " >>\nstream\n" + stream + "endstream",
  ];
  let pdf = "%PDF-1.4\n";
  let table = "xref\n0 6\n0000000000 65535 f \n";
  objects.forEach((body, index) => {
    table += String(pdf.length).padStart(10, "0") + " 00000 n \n";
    pdf += (index + 1) + " 0 obj\n" + body + "\nendobj\n";
  });
  pdf += table + "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n" + pdf.length + "\n%%EOF\n";
  return Buffer.from(pdf).toString("base64");
}

/** @param {string} kid @param {import("node:crypto").KeyObject} privateKey */
function assertion(kid, privateKey) {
  /** @param {object} value */
  const encode = value => Buffer.from(JSON.stringify(value)).toString("base64url");
  const iat = Math.floor(Date.now() / 1000);
  const payload = encode({ alg: "RS256", typ: "JWT", kid }) + "." + encode({
    iss: key, sub: "5d3c1a7e-8b2f-4e6d-a1c9-3f7b2e8d4a02", aud: "localhost",
    iat, exp: iat + 3000, scope: "signature impersonation",
  });
  return payload + "." + createSign("RSA-SHA256").update(payload).sign(privateKey, "base64url");
}

// One worker owns both loopback sites. Each starts with an empty mail directory.
/**
 * @param {number} idle
 * @param {(ready: () => boolean | Promise<boolean>) => Promise<void>} waitFor
 */
export async function start(idle, waitFor, login = "password") {
  const cwd = mkdtempSync(resolve(".signing-"));
  const binary = resolve(process.env.SIGNXLINE_BIN ?? "../../target/debug/signxline");
  // Never let a developer's database or SMTP settings override the test config.
  const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("SIGNXLINE_")));
  /** @param {...string} args */
  const run = (...args) => execFileSync(binary, args, { cwd, env, encoding: "utf8" });
  /** @param {...string} args */
  const cli = (...args) => run("--config", "dev.yaml", ...args);
  const api = await request.newContext({ baseURL: origin, ignoreHTTPSErrors: true, timeout: 180_000 });
  /** @type {import("node:child_process").ChildProcess | undefined} */
  let child;
  /** @type {import("node:https").Server | undefined} */
  let site;
  async function close() {
    if (child && child.exitCode === null && child.signalCode === null) {
      const stopped = once(child, "exit");
      child.kill();
      await stopped;
    }
    site?.close();
    site?.closeAllConnections();
    await api.dispose();
    rmSync(cwd, { recursive: true, force: true });
  }
  try {
    mkdirSync(join(cwd, "data/mail"), { recursive: true, mode: 0o700 });
    writeFileSync(join(cwd, "data/master.key"), run("keys", "generate-master"), { mode: 0o600 });
    run("dev", "certs", "--out", "certs");
    writeFileSync(join(cwd, "dev.yaml"), `
${login === "signup" ? `
oauth_url: ${origin}
signup:
  enabled: true
  quotas: {}
  terms_url: ${origin}/terms
` : login === "password" ? "" : `
oauth_url: ${origin}
oidc:
  issuer: https://provider.example
  client_id: example
  client_secret: example
  name: "Example & Co"
  password_login: ${login === "both"}
`}
seal: ${JSON.stringify({ tsa_url: process.env.VALIDATOR_TSA, tsa_ca_file: process.env.VALIDATOR_CA })}
server:
  listen: 127.0.0.1:${port}
  metrics_listen: 127.0.0.1:${metricsPort}
  mode: dev
  tls:
    cert_file: certs/tls.crt
    key_file: certs/tls.key
store:
  url: sqlite://data/signxline.db?mode=rwc
blobs:
  kind: disk
  path: ./data/blobs
crypto:
  master_key_file: ./data/master.key
log:
  format: pretty
  level: warn
hosts:
  oauth: [localhost]
  rest: [localhost]
# The most that is allowed: a busy computer mustn't make a send fail (#83).
api:
  send_budget_secs: 120
signing:
  url: ${origin}
  session_idle_minutes: ${idle}
console:
  frame_ancestors: ["${new URL(parent).origin}"]
limits:
  access_code_per_minute: 100
sms:
  driver: log
  dir: ./data/sms
  calls: true
email:
  driver: log
  dir: ./data/mail
  from: Test <sign@example.test>
`);
    cli("migrate");
    cli("seed", resolve("../../examples/seed-oauth.yaml"));
    const { privateKey, publicKey } = generateKeyPairSync("rsa", { modulusLength: 2048 });
    writeFileSync(join(cwd, "jwt.pub"), publicKey.export({ type: "spki", format: "pem" }));
    const kid = cli("integration-key", "rsa", "add", "--key", key, "--pem", "jwt.pub").trim();
    site = createServer({
      cert: readFileSync(join(cwd, "certs/tls.crt")), key: readFileSync(join(cwd, "certs/tls.key")),
    }, (req, res) => {
      res.setHeader("Content-Type", "text/html");
      res.end(req.url?.startsWith("/done?") ? "Returned" : "<!doctype html><body></body>");
    });
    site.listen(parentPort, "127.0.0.1");
    await once(site, "listening");
    child = spawn(binary, ["--config", "dev.yaml", "serve"], { cwd, env, stdio: "inherit" });
    await waitFor(async () => {
      if (child?.exitCode !== null) throw new Error("signxline exited during startup");
      return api.get("/readyz").then(r => r.ok(), () => false);
    });
    const token = await api.post("/oauth/token", {
      form: { grant_type: "urn:ietf:params:oauth:grant-type:jwt-bearer", assertion: assertion(kid, privateKey) },
      failOnStatusCode: true,
    });
    const headers = { authorization: "Bearer " + (await token.json()).access_token };
    /** @param {string} method @param {string} path @param {object} [data] */
    async function call(method, path, data) {
      const response = await api.fetch(account + path, { method, headers, data, failOnStatusCode: true });
      return JSON.parse((await response.text()) || "{}");
    }
    await call("PUT", "/consumer_disclosure/en", { esignAgreement: "I agree to sign these documents electronically." });

    /**
     * `html`: document 1 is made from this HTML (Plan 2.4) and carries the
     * fields itself; the signers get no positioned fields on it.
     * @param {{brandId?: string, twoDocuments?: boolean, count?: number, firstOrder?: number, embedded?: boolean, text?: boolean, phone?: boolean, accessCode?: string, hosted?: boolean, html?: string}} [options]
     */
    async function send({ brandId = undefined, twoDocuments = false, count = 1, firstOrder = 1, embedded = false, text = false, phone = false, accessCode = undefined, hosted = false, html = undefined } = {}) {
      const id = randomUUID();
      const signers = Array.from({ length: count }, (_, index) => {
        const number = String(index + 1);
        const at = { documentId: "1", pageNumber: "1", xPosition: "72" };
        return {
          recipientId: number, routingOrder: String(firstOrder + index), name: "Test Signer", email: id + number + "@example.test",
          identityVerification: phone ? {
            workflowId: "fd2a2133-6361-4af4-91bf-034000000001",
            inputOptions: [{ name: "phone_number_list", valueType: "PhoneNumberList",
              phoneNumberList: [{ countryCode: "1", number: "4155550100" }, { countryCode: "1", number: "4155550101" }] }],
          } : undefined,
          accessCode, clientUserId: embedded ? "42" : undefined,
          tabs: html !== undefined ? undefined : {
            signHereTabs: [{ ...at, yPosition: String(210 + index * 140), tabLabel: "Mark" + number }],
            textTabs: text ? [{ ...at, yPosition: "120", tabLabel: "Terms", width: "160", height: "24",
              required: "true", locked: "false" }] : [],
          },
        };
      });
      const host = { hostName: "Example Admin", hostEmail: "admin@example.test" };
      const recipients = hosted
        ? { inPersonSigners: signers.map(({ name, email, clientUserId, ...rest }) => ({ ...rest, ...host, signerName: name, signerEmail: email })) }
        : { signers };
      const made = await call("POST", "/envelopes", {
        status: "sent", emailSubject: "Test agreement", brandId, recipients,
        documents: (twoDocuments ? ["Agreement", "Appendix"] : ["Agreement"]).map((name, i) =>
          html !== undefined && i === 0 ? { documentId: "1", name, htmlDefinition: { source: html } }
            : { documentId: String(i + 1), name, fileExtension: "pdf", documentBase64: document() }),
      });
      const path = "/envelopes/" + made.envelopeId;
      return {
        download: (/** @type {string} */ kind) => download(made.envelopeId, kind),
        /** @param {string} output @param {Buffer} combined */
        async saveCases(output, combined) {
          const ca = cli("keys", "export-ca");
          // Both validators read the list as DER.
          const list = cli("keys", "export-crl").split("-----")[2];
          for (const kind of ["1", "2", "combined", "certificate", "with-certificate"]) {
            const dir = join(output, kind);
            mkdirSync(join(dir, "trust"), { recursive: true });
            mkdirSync(join(dir, "crl"));
            writeFileSync(join(dir, "trust/seal.pem"), ca);
            writeFileSync(join(dir, "crl/seal.crl"), Buffer.from(list, "base64"));
            const query = kind === "with-certificate" ? "combined?certificate=true" : kind;
            writeFileSync(join(dir, "file.pdf"), kind === "combined" ? combined : await download(made.envelopeId, query));
          }
        },
        status: async () => (await call("GET", path)).status,
        formData: async () => (await call("GET", path + "/form_data")).formData,
        addFirst: () => call("POST", path + "/recipients", { signers: [{
          recipientId: "2", routingOrder: "1", name: "Earlier Signer", email: id + "2@example.test",
        }] }),
        void: () => call("PUT", path, { status: "voided", voidedReason: "Replaced" }),
        /** @param {boolean} framed */
        async view(framed) {
          return (await call("POST", path + "/views/recipient", {
            authenticationMethod: "none",
            ...(hosted ? { userName: host.hostName, email: host.hostEmail }
              : { clientUserId: "42", userName: signers[0].name, email: signers[0].email }),
            returnUrl: parent + "done?state=keep&event=old", frameAncestors: framed ? [new URL(parent).origin] : undefined,
          })).url;
        },
        // Only the full journey asks for a call. The axe checks ask for texts.
        async callCode() {
          const dir = join(cwd, "data/sms");
          let code = "";
          await waitFor(() => {
            for (const file of readdirSync(dir).filter(name => name.endsWith(".json"))) {
              const message = JSON.parse(readFileSync(join(dir, file), "utf8"));
              if (message.kind === "call") {
                code = message.code;
                rmSync(join(dir, file));
                return true;
              }
            }
            return false;
          });
          return code;
        },
        mail: (number = 1, completed = false) => mail(signers[number - 1].email, completed),
      };
    }
    /** @param {string} address */
    async function mail(address, completed = false) {
      const directory = join(cwd, "data/mail");
      let url = "";
      await waitFor(() => {
        for (const file of readdirSync(directory).filter(file => file.endsWith(".eml"))) {
          url = link(readFileSync(join(directory, file), "utf8"), address, completed) ?? "";
          if (url) return true;
        }
        return false;
      });
      return url;
    }

    /** @param {string} id @param {string} kind */
    async function download(id, kind) {
      const response = await api.get(account + "/envelopes/" + id + "/documents/" + kind, { headers, failOnStatusCode: true });
      return response.body();
    }

    /** A draft that can be sent as it is. */
    async function draft() {
      const made = await call("POST", "/envelopes", {
        status: "created", emailSubject: "Test agreement",
        documents: [{ documentId: "1", name: "Agreement", fileExtension: "pdf", documentBase64: document() }],
        recipients: { signers: [{ recipientId: "1", routingOrder: "1", name: "Test Signer", email: "signer@example.test",
          tabs: { signHereTabs: [{ documentId: "1", pageNumber: "1", xPosition: "72", yPosition: "210" }] } }] },
      });
      return /** @type {string} */ (made.envelopeId);
    }
    /** The link that opens the console. @param {"sender" | "edit" | "correct" | "console"} kind @param {string} [id] @param {boolean} [returns] */
    async function visit(kind, id, returns = true) {
      const returnUrl = returns ? parent + "done?state=keep" : undefined;
      const made = kind === "console" ? await call("POST", "/views/console", { envelopeId: id, returnUrl })
        : await call("POST", "/envelopes/" + id + "/views/" + kind, { returnUrl, viewAccess: "envelope" });
      // Links name the OAuth host, for which port 443 is assumed.
      return origin + new URL(made.url).pathname;
    }
    return { call, send, draft, visit, origin, parent, close, mail, download, cwd, cli };
  } catch (error) {
    await close();
    throw error;
  }
}
