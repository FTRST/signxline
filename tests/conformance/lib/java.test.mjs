// What of Java's own part can be tested without signxline.

import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { builtRunner } from "./fixture.mjs";
import { parsePins } from "./pins.mjs";
import { SCENARIOS } from "./results.mjs";

const unknown = String(SCENARIOS.length + 1);

const { tests } = parsePins(readFileSync(fileURLToPath(new URL("../pins.toml", import.meta.url)), "utf8")).sources.java;

// Puts classes and files into a folder of /build, in front of what is there.
function put(run, to, files) {
  const script = `set -e
    from="$(mktemp -d)" to="$1"; shift
    while [ $# -gt 0 ]; do mkdir -p "$from/$(dirname "$1")"; printf %s "$2" > "$from/$1"; shift 2; done
    packages="$(cat /deps/classpath):/deps/junit-platform-console-standalone.jar"
    find "$from" -name '*.java' -exec javac -cp "$to:/build/main:$packages" -d "$to" {} +
    cd "$from" && find . -type f ! -name '*.java' -exec cp --parents {} "$to" \\;`;
  assert.equal(run(["bash", "-c", script, "put", to, ...Object.entries(files).flat()]).status, 0);
}

test("Java's suites", async (t) => {
  const run = await builtRunner(t, "java");

  await t.test("fail without signxline, each with exactly the pinned tests", () => {
    assert.deepEqual(Object.keys(tests), ["1", "2", "10"]);
    for (const [scenario, names] of Object.entries(tests)) {
      const { status, lines } = run(["suite", scenario]);
      assert.equal(status, 1);
      const said = lines.map((line) => JSON.parse(line));
      assert.deepEqual(said.map(({ name }) => name).sort(), names);
      assert.deepEqual(new Set(said.map(({ result }) => result)), new Set(["fail"]));
    }
    assert.deepEqual(run(["suite", "3"]), { status: 2, lines: [""] });
  });

  // From here on the tests don't sign in, and only say how they ended.
  put(run, "/build/tests", {
    "JWTLoginMethodTest.java": `package tests.common;
      public final class JWTLoginMethodTest {
        public static void RequestJWTUserToken_CorrectInputValues_ReturnOAuthToken(com.docusign.core.model.ApiType type) {}
      }`,
    "Ends.java": `package ends;
      import java.lang.reflect.Method;
      import org.junit.jupiter.api.extension.*;
      public final class Ends implements InvocationInterceptor, ExecutionCondition {
        private static final String HOW = System.getenv("ENDS");
        public void interceptTestMethod(Invocation<Void> test, ReflectiveInvocationContext<Method> method, ExtensionContext context) {
          String name = method.getExecutable().getName();
          System.out.println("printed by a test");
          if (HOW.equals("aborted") || HOW.equals("half") && !name.startsWith("CreateEnvelope")) {
            throw new org.opentest4j.TestAbortedException("not today");
          }
          if (HOW.equals("failed")) throw new AssertionError("no");
          test.skip();
        }
        public ConditionEvaluationResult evaluateExecutionCondition(ExtensionContext context) {
          boolean off = context.getTestMethod().isPresent() ? HOW.equals("disabled") : HOW.equals("class") && context.getTestClass().isPresent();
          return off ? ConditionEvaluationResult.disabled("not today") : ConditionEvaluationResult.enabled("");
        }
      }`,
    "META-INF/services/org.junit.jupiter.api.extension.Extension": "ends.Ends\n",
  });
  const ends = (how, scenario) => {
    const found = "JAVA_TOOL_OPTIONS=-Djunit.jupiter.extensions.autodetection.enabled=true";
    const { status, lines } = run(["suite", scenario], ["-e", `ENDS=${how}`, "-e", found]);
    return { status, said: lines.filter(Boolean).map((line) => JSON.parse(line)) };
  };

  await t.test("pass if exactly the pinned tests passed", () => {
    for (const [scenario, names] of Object.entries(tests)) {
      const { status, said } = ends("passed", scenario);
      assert.deepEqual(said.sort((a, b) => (a.name < b.name ? -1 : 1)), names.map((name) => ({ name, result: "pass" })));
      assert.equal(status, 0);
    }
  });

  await t.test("tell a test that didn't pass as a failure, however it ended", () => {
    for (const [how, message] of [
      ["disabled", /^skipped: not today$/],
      ["aborted", /TestAbortedException: not today$/],
      ["failed", /AssertionError: no$/],
    ]) {
      const { status, said } = ends(how, "1");
      assert.equal(status, 1, how);
      assert.deepEqual(said.map(({ name, result }) => [name, result]).sort(), tests[1].map((name) => [name, "fail"]));
      said.forEach(({ error }) => assert.match(error.message, message));
    }
    const half = ends("half", "1");
    assert.equal(half.status, 1);
    assert.deepEqual(half.said.map(({ result }) => result).sort(), ["fail", "pass"]);
    // The whole class is left out before its tests start.
    const none = ends("class", "2");
    assert.equal(none.status, 1);
    assert.deepEqual(none.said.map(({ result }) => result), ["fail"]);
  });

  await t.test("fail if a pinned test isn't there", () => {
    put(run, "/build/tests", {
      "EmbeddedSigningTest.java": `package tests.eSignature;
        public final class EmbeddedSigningTest {
          @org.junit.jupiter.api.Test
          public void ${tests[1][0]}() {}
        }`,
    });
    const { status, said } = ends("passed", "1");
    assert.equal(status, 1);
    assert.ok(said.length < 2);
  });
});

// Makes its certificate, which the driver's Java then trusts.
const CERTIFICATE = `set -e
  keytool -genkeypair -alias test -dname CN=test -ext san=ip:127.0.0.1 -keyalg EC -storepass changeit -keystore /tmp/server.p12
  keytool -exportcert -alias test -storepass changeit -keystore /tmp/server.p12 |
    keytool -importcert -noprompt -alias test -storepass changeit -keystore /build/trust.p12`;
// Answers the requests of the SDK, which speaks only HTTPS, with what it was
// told: the request, a status and a text, in which `<to>` is the address to
// return to.
const SERVER = `
import com.sun.net.httpserver.*;
import java.io.FileInputStream;
import java.net.InetSocketAddress;
import java.security.KeyStore;
import javax.net.ssl.*;
class Server {
  public static void main(String[] args) throws Exception {
    KeyStore keys = KeyStore.getInstance("PKCS12");
    keys.load(new FileInputStream("/tmp/server.p12"), "changeit".toCharArray());
    KeyManagerFactory managers = KeyManagerFactory.getInstance(KeyManagerFactory.getDefaultAlgorithm());
    managers.init(keys, "changeit".toCharArray());
    SSLContext context = SSLContext.getInstance("TLS");
    context.init(managers.getKeyManagers(), null, null);
    HttpsServer server = HttpsServer.create(new InetSocketAddress("127.0.0.1", 0), 0);
    server.setHttpsConfigurator(new HttpsConfigurator(context));
    server.createContext("/", (exchange) -> {
      String asked = exchange.getRequestMethod() + " " + exchange.getRequestURI().getPath();
      String sent = new String(exchange.getRequestBody().readAllBytes());
      int status = 500;
      String text = "{\\"unexpected\\":\\"" + asked + "\\"}";
      for (int i = 1; i < args.length; i += 3) {
        if (asked.equals(args[i])) {
          status = Integer.parseInt(args[i + 1]);
          text = args[i + 2];
          if (text.contains("<to>")) {
            text = text.replace("<to>", sent.replaceFirst("(?s).*\\"returnUrl\\" *: *\\"([^\\"]*)\\".*", "$1"));
          }
        }
      }
      exchange.getResponseHeaders().set("Content-Type", args[0]);
      byte[] body = text.getBytes();
      exchange.sendResponseHeaders(status, body.length == 0 ? -1 : body.length);
      exchange.getResponseBody().write(body);
      exchange.close();
    });
    server.start();
    System.out.println(server.getAddress().getPort());
  }
}`;

test("Java's driver", async (t) => {
  const run = await builtRunner(t, "java");
  assert.equal(run(["bash", "-c", CERTIFICATE]).status, 0);
  const input = {
    account: "a", token: "t", envelopeId: "e",
    signer: { email: "signer@example.test", name: "A Signer" }, copy: { email: "copy@example.test", name: "A Copy" },
    returnUrl: "https://app.example.test:4000/back/to?here=1",
  };
  // What the driver answers if signxline would give these answers.
  const answer = (scenario, more, answers, type = "application/json") => {
    const script = `scenario="$1" input="$2" server="$(mktemp -d)"; shift 2
      printf %s "$1" > "$server/Server.java"; shift
      mkfifo "$server/port"
      java "$server/Server.java" "$@" > "$server/port" & trap 'kill $!' EXIT
      read -r port < "$server/port"
      driver "$scenario" "\${input/PORT/$port}"`;
    const given = JSON.stringify({ ...input, basePath: "https://127.0.0.1:PORT/restapi", ...more });
    const all = Object.entries(answers).flatMap(([asked, [status, body]]) => {
      const [method, path] = asked.split(" ");
      const text = typeof body === "string" ? body : JSON.stringify(body);
      return [`${method} /restapi/v2.1/accounts/a${path}`, String(status), text];
    });
    const { status, lines } = run(["bash", "-c", script, "ask", scenario, given, SERVER, type, ...all]);
    return { status, ...JSON.parse(lines.at(-1)) };
  };

  await t.test("gives what the example returned, in the names of the API, and adds nothing", () => {
    const documents = (body) => answer("7", {}, { "GET /envelopes/e/documents": [200, body] });
    const listed = { envelopeId: "e", envelopeDocuments: [{ documentId: "1" }] };
    assert.deepEqual(documents(listed), { status: 0, envelopeId: "e", data: listed });
    assert.deepEqual(documents({}).data, {});
    assert.ok(!Object.hasOwn(documents(""), "data"));
  });

  await t.test("passes on the address to return to, and the link that the example got", () => {
    for (const scenario of ["1", "10", "20", "32"]) {
      const said = answer(scenario, { envelopeId: undefined, templateId: "stored", host: input.copy }, {
        "POST /envelopes": [201, { envelopeId: "new" }],
        "POST /envelopes/new/views/recipient": [201, { url: "https://x.example.test/?to=<to>" }],
      });
      // The example puts something of its own at the end.
      assert.deepEqual(said, {
        status: 0, envelopeId: "new", url: `https://x.example.test/?to=${input.returnUrl}?state=123`,
      });
    }
  });

  await t.test("finds the template and returns the refusal of formulas", () => {
    const more = { envelopeId: undefined };
    const name = "Example Signer and CC template";
    const listed = { resultSetSize: "1", envelopeTemplates: [{ templateId: "stored", name }] };
    assert.deepEqual(answer("29", more, { "GET /templates": [200, listed] }), {
      status: 0, data: { templateId: "stored", templateName: name, createdNewTemplate: false },
    });
    const data = { errorCode: "NOT_IMPLEMENTED_IN_THIS_RELEASE", message: "This release does not implement: formulaTabs" };
    assert.deepEqual(answer("33", more, { "POST /envelopes": [400, data] }), { status: 0, data });
  });

  await t.test("takes the envelope's ID from the text that the example gives", () => {
    const more = { envelopeId: undefined };
    const sent = answer("3", more, { "POST /envelopes": [201, { envelopeId: "new" }] });
    assert.deepEqual(sent, { status: 0, envelopeId: "new" });
    const refused = answer("3", more, { "POST /envelopes": [400, { errorCode: "INVALID" }] });
    assert.equal(refused.status, 1);
    assert.match(refused.error, /INVALID/);
  });

  await t.test("gives the document as the example's page does", () => {
    const more = { documentId: "3", documents: [{ documentId: "3", name: "A Report", type: "content" }] };
    const said = answer("8", more, { "GET /envelopes/e/documents/3": [200, "%PDF-1.4"] }, "application/pdf");
    assert.deepEqual(said.data, {
      mimetype: "application/pdf", docName: "A Report.pdf", base64: Buffer.from("%PDF-1.4").toString("base64"),
    });
  });

  await t.test("restores to the folder that the example finds by its name", () => {
    const answers = {
      "GET /folders": [200, { folders: [{ name: "Inbox", folderId: "in" }, { name: "Sent Items", folderId: "sent" }] }],
      "PUT /folders/recyclebin": [200, { envelopes: [{ envelopeId: "deleted" }] }],
      "PUT /folders/sent": [200, { envelopes: [{ envelopeId: "restored" }] }],
    };
    assert.deepEqual(answer("13", {}, answers).data, { envelopes: [{ envelopeId: "deleted" }] });
    assert.deepEqual(answer("13", { folderName: "Sent Items" }, answers).data, { envelopes: [{ envelopeId: "restored" }] });
    assert.deepEqual(answer("13", { folderName: "Other" }, answers), { status: 1, error: "the example finds no folder Other" });
  });

  await t.test("tells an error as its answer", () => {
    const { status, lines } = run(["driver", unknown, "{}"]);
    assert.deepEqual([status, JSON.parse(lines.at(-1))], [1, { error: "no driver for scenario " + unknown }]);
    const refused = answer("5", {}, { "GET /envelopes/e": [404, { errorCode: "ENVELOPE_DOES_NOT_EXIST" }] });
    assert.equal(refused.status, 1);
    assert.match(refused.error, /404.*ENVELOPE_DOES_NOT_EXIST/);
    assert.deepEqual(Object.keys(refused), ["status", "error"]);
    // One that can't be loaded isn't an exception, but an error of Java.
    const example = "com/docusign/controller/eSignature/services/GetTabValuesService";
    assert.equal(run(["rm", `/build/main/${example}.class`]).status, 0);
    assert.deepEqual(answer("9", {}, {}), { status: 1, error: `java.lang.NoClassDefFoundError: ${example}` });
  });
});
