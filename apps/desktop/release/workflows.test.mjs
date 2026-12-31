// Checks the rights, the secrets and the order of the steps in the workflows of the desktop
// app. The tables here are those of spec §7.2.
//
// Each rule is a test for the real files. The last tests change the files in one place and
// make sure that a rule notices it.

import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { test } from "node:test";

import { releaseFiles } from "./manifest.mjs";
import { downloadUrl, publishedFiles } from "./publish.mjs";

// Reading the files

const KEY_LINE = /^([A-Za-z_][\w-]*):(?: (.+))?$/;

// An action by its commit. Only there, a comment may follow a value.
const PINNED = /^([\w./-]+@[0-9a-f]{40}) # v\d+$/;

// One value in a line, always as a text. What could mean something else in YAML is refused.
function readScalar(text) {
  if (text === "{}") {
    return {};
  }
  const list = /^\[([^[\]{}]+)\]$/.exec(text);
  if (list !== null) {
    return list[1].split(", ").map(readPlain);
  }
  return readPlain(text);
}

function readPlain(text) {
  if (/^[\s[\]{}"'#&*!|>%@`,?:]|^-(\s|$)|:(\s|$)|\s#|\s$/.test(text) || text === "") {
    throw new Error("a value that this test doesn't understand");
  }
  return text;
}

// Reads the part of YAML that the workflows use: objects, lists, plain values and blocks of
// text. There is no package for YAML here, and a search with regular expressions alone would
// overlook what is written in another way. Anything unknown is an error, never skipped.
function parseYaml(text) {
  const lines = text.split("\n");
  let next = 0;

  const fail = (index, reason) => {
    throw new Error(`line ${index + 1}: ${reason}: ${lines[index] ?? "the end"}`);
  };
  const at = (index, read) => {
    try {
      return read();
    } catch (error) {
      return fail(index, error.message);
    }
  };
  const indentOf = (line) => /^ */.exec(line)[0].length;
  // The indentation of the next line that isn't empty or a comment, or -1 at the end.
  const peek = () => {
    while (next < lines.length && /^ *(#.*)?$/.test(lines[next])) {
      next++;
    }
    return next === lines.length ? -1 : indentOf(lines[next]);
  };
  const isItem = (indent) => lines[next].startsWith("- ", indent);

  // All lines that are further in than the key, also those that look like comments.
  const readBlock = (keyIndent, isFolded) => {
    const start = next;
    while (
      next < lines.length &&
      (lines[next].trim() === "" || indentOf(lines[next]) > keyIndent)
    ) {
      next++;
    }
    const found = lines.slice(start, next);
    while (found.at(-1)?.trim() === "") {
      found.pop();
    }
    if (found.length === 0 || found[0].trim() === "") {
      fail(start, "a block without a first line");
    }
    const indent = indentOf(found[0]);
    const content = found.map((line, index) => {
      const isEmpty = line.trim() === "";
      const isOther = isFolded && (isEmpty || indentOf(line) !== indent);
      if (isOther || (!isEmpty && indentOf(line) < indent)) {
        fail(start + index, "a line of a block that this test doesn't understand");
      }
      return line.slice(indent);
    });
    return `${content.join(isFolded ? " " : "\n")}\n`;
  };

  const readObject = (indent) => {
    const entries = new Map();
    while (peek() === indent && !isItem(indent)) {
      const index = next;
      const match = KEY_LINE.exec(lines[index].slice(indent));
      if (match === null) {
        fail(index, "not a key and a value");
      }
      const [, key, rest] = match;
      if (entries.has(key)) {
        fail(index, "the key is there twice");
      }
      next++;
      if (rest === undefined) {
        const inner = peek();
        if (inner <= indent) {
          fail(index, "a key without a value");
        }
        entries.set(key, isItem(inner) ? readList(inner) : readObject(inner));
      } else if (rest === "|" || rest === ">") {
        entries.set(key, readBlock(indent, rest === ">"));
      } else {
        const action = key === "uses" ? PINNED.exec(rest)?.[1] : undefined;
        entries.set(key, action ?? at(index, () => readScalar(rest)));
      }
    }
    return Object.fromEntries(entries);
  };

  const readList = (indent) => {
    const items = [];
    while (peek() === indent && isItem(indent)) {
      const rest = lines[next].slice(indent + 2);
      if (KEY_LINE.test(rest)) {
        // The keys of the item are below the first one.
        lines[next] = " ".repeat(indent + 2) + rest;
        items.push(readObject(indent + 2));
      } else {
        items.push(at(next, () => readScalar(rest)));
        next++;
      }
    }
    return items;
  };

  // YAML also ends a line at a carriage return, and older versions of it at some characters
  // beyond ASCII. Behind one, a comment could hide a key. The sign of a section is in
  // desktop.yml.
  const strange = lines.findIndex((line) => /[^\x20-\x7e\u00a7]/.test(line));
  if (strange !== -1) {
    fail(strange, "a character that this test doesn't understand");
  }
  const result = readObject(0);
  // Everything that isn't where it is expected ends up here.
  if (next < lines.length) {
    fail(next, "a line that doesn't belong to anything");
  }
  return result;
}

const FOLDER = new URL("../../../.github/workflows/", import.meta.url);

// The texts of all workflows by their names, also of those for the server. Git can write the
// files with other line ends on Windows.
const TEXTS = Object.fromEntries(
  readdirSync(FOLDER).map((name) => [
    name,
    readFileSync(new URL(name, FOLDER), "utf8").replaceAll("\r\n", "\n"),
  ]),
);

const RELEASE_FILE = "desktop-release.yml";
const PUBLISH_FILE = "desktop-publish.yml";

function readWorkflows(texts) {
  return {
    texts,
    DESKTOP: parseYaml(texts["desktop.yml"]),
    RELEASE: parseYaml(texts[RELEASE_FILE]),
    PUBLISH: parseYaml(texts[PUBLISH_FILE]),
  };
}

// The rules by their names. Each takes what `readWorkflows` returns, and throws.
const RULES = new Map();
const REAL = readWorkflows(TEXTS);

function rule(name, check) {
  RULES.set(name, check);
  test(name, () => check(REAL));
}

// Takes the texts of all workflows. Returns one text for each rule that isn't kept.
function problemsOf(texts) {
  let workflows;
  try {
    workflows = readWorkflows(texts);
  } catch (error) {
    return [`reader: ${error.message}`];
  }
  const problems = [];
  for (const [name, check] of RULES) {
    try {
      check(workflows);
    } catch (error) {
      problems.push(`${name}: ${error.message}`);
    }
  }
  return problems;
}

// Looking into them

function listJobs({ DESKTOP, RELEASE, PUBLISH }) {
  return Object.entries({ DESKTOP, RELEASE, PUBLISH }).flatMap(([file, { jobs }]) =>
    Object.entries(jobs).map(([name, job]) => ({ where: `${file}, ${name}`, file, name, job })),
  );
}

function mapJobs({ jobs }, change) {
  return Object.fromEntries(Object.entries(jobs).map(([name, job]) => [name, change(job, name)]));
}

// What each job gives to one of GitHub's actions, once for each step with it.
function optionsOf(workflow, action) {
  const isUsed = ({ uses = "" }) => uses.startsWith(`actions/${action}@`);
  return mapJobs(workflow, ({ steps }) => steps.filter(isUsed).map((step) => step.with));
}

// The scripts of a job, with an empty one for each step that has none, so that the places
// are those of the steps.
function scriptsOf(job) {
  return job.steps.map((step) => step.run ?? "");
}

function stepOf(job, name) {
  const found = job.steps.filter((step) => step.name === name);
  assert.equal(found.length, 1, name);
  return found[0];
}

// The place of the only step whose script has this text.
function placeOf(job, text) {
  const places = scriptsOf(job).flatMap((run, index) => (run.includes(text) ? [index] : []));
  assert.equal(places.length, 1, text);
  return places[0];
}

// Every text in a workflow with the way to it.
function listTexts(value, path = []) {
  if (typeof value === "string") {
    return [{ path, text: value }];
  }
  return Object.entries(value).flatMap(([key, item]) => {
    const label = Array.isArray(value) ? (item.name ?? item.uses ?? item.run ?? key) : key;
    return listTexts(item, [...path, label]);
  });
}

// The texts that GitHub evaluates. It does so with an `if` also without the brackets.
function listExpressions(workflow) {
  return listTexts(workflow).filter(
    ({ path, text }) => text.includes("${{") || path.at(-1) === "if",
  );
}

test("reader_understands_what_the_workflows_use", () => {
  const commit = "0123456789abcdef0123456789abcdef01234567";
  const text = [
    "# A comment",
    "on:",
    "  push:",
    "    branches: [main, other]",
    "    paths:",
    "      - a/**",
    "",
    "permissions: {}",
    "jobs:",
    "  # Another comment",
    "  a-b:",
    "    if: x == 'y'",
    "    steps:",
    "      - uses: a/b@v4",
    "        with:",
    "          key: ${{ c.d }}/e",
    `      - uses: a/b@${commit} # v4`,
    "      - run: |",
    "          # In the script",
    "          if x; then",
    "            y: z",
    "",
    "          fi",
    "",
    "      # Between two steps",
    "      - run: >",
    "          one",
    "          two",
    "        shell: bash",
    "",
  ];
  const expected = {
    on: { push: { branches: ["main", "other"], paths: ["a/**"] } },
    permissions: {},
    jobs: {
      "a-b": {
        if: "x == 'y'",
        steps: [
          { uses: "a/b@v4", with: { key: "${{ c.d }}/e" } },
          { uses: `a/b@${commit}` },
          { run: "# In the script\nif x; then\n  y: z\n\nfi\n" },
          { run: "one two\n", shell: "bash" },
        ],
      },
    },
  };
  assert.deepEqual(parseYaml(text.join("\n")), expected);
});

test("reader_refuses_everything_else", () => {
  for (const text of [
    // Other ways to write a key or a value, which a search would overlook.
    '"a": b',
    "'a': b",
    "? a",
    "a : b",
    "a:  b",
    "a:b",
    'a: "b"',
    "a: 'b'",
    "a: {b: c}",
    "a: { b: c }",
    "a: [b, {c: d}]",
    "a: [b, 'c']",
    "a: []",
    "a: [b",
    "a: &x b",
    "a: *x",
    "a: !x b",
    "<<: *x",
    "a: >-\n  b",
    "a: |+\n  b",
    "a: |2\n  b",
    "a: b: c",
    "a: b # c",
    "a: b ",
    "a: - b",
    // A comment is allowed only after an action with a whole commit.
    "uses: a/b@v4 # v4",
    "uses: a/b@0123456 # v4",
    `uses: a/b@${"0".repeat(40)} # v4 x`,
    `name: a/b@${"0".repeat(40)} # v4`,
    // No value, or a line that belongs to nothing.
    "a:",
    "a: ",
    "a:\nb: c",
    "a: b\n  c",
    "a: b\n  c: d",
    "a:\n    b: c\n  d: e",
    "a:\n  b: c\n d: e",
    "a:\n- b",
    "a:\n  - b\n  c: d",
    "a:\n  -b",
    "a:\n  -  b: c",
    "a:\n  - - b",
    "a: |\nb: c",
    "a: |\n\n  b",
    "a: |\n    b\n  c",
    "a: >\n  b\n\n  c",
    "a: >\n  b\n    c",
    "- a",
    " a: b",
    "a: b\na: c",
    "a:\n\tb: c",
    "---\na: b",
    "a: b\n---\na: c",
    "%YAML 1.2",
    "a",
    // What YAML could take for the end of a line.
    ...["\r", "\r\n", "\u0085", "\u2028", "\u2029", "\v", "\f"].map((end) => `# a${end}b: c\nd: e`),
    "\ufeffa: b",
    "a: \u00e9",
  ]) {
    assert.throws(() => parseYaml(text), /^Error: line \d+: /, JSON.stringify(text));
  }
});

rule("only_plain_characters_are_used", ({ texts }) => {
  for (const file of [RELEASE_FILE, PUBLISH_FILE]) {
    assert.match(texts[file], /^[\n\x20-\x7e]+$/, file);
  }
});

rule("only_known_keys_are_used", (workflows) => {
  // Others could bring in rights, code or secrets, for example `container` and `services`, or
  // `uses` and `secrets` of a job.
  const known = {
    workflow: ["name", "on", "permissions", "concurrency", "env", "defaults", "jobs"],
    job: [
      "concurrency",
      "env",
      "environment",
      "if",
      "needs",
      "outputs",
      "permissions",
      "runs-on",
      "steps",
      "strategy",
      "timeout-minutes",
    ],
    step: ["env", "id", "if", "name", "run", "shell", "uses", "with"],
  };
  const check = (kind, object, where) => {
    const unknown = Object.keys(object).filter((key) => !known[kind].includes(key));
    assert.deepEqual(unknown, [], where);
  };
  const { DESKTOP, RELEASE, PUBLISH } = workflows;
  for (const [file, workflow] of Object.entries({ DESKTOP, RELEASE, PUBLISH })) {
    check("workflow", workflow, file);
  }
  for (const { where, job } of listJobs(workflows)) {
    check("job", job, where);
    assert.ok(job.steps.length > 0, where);
    for (const step of job.steps) {
      check("step", step, where);
      assert.ok(Object.hasOwn(step, "run") !== Object.hasOwn(step, "uses"), where);
    }
  }
});

// Rights and secrets

rule("workflows_start_only_when_they_should", ({ DESKTOP, RELEASE, PUBLISH }) => {
  assert.deepEqual(Object.keys(DESKTOP.on), ["pull_request", "push"]);
  // A change of any workflow must start this test, because it reads all of them. One of
  // the root deny.toml must start deny-config.test.mjs.
  for (const { paths } of Object.values(DESKTOP.on)) {
    assert.ok(paths.includes(".github/workflows/**"));
    assert.ok(paths.includes("deny.toml"));
  }
  assert.deepEqual(RELEASE.on, { push: { tags: ["desktop-v*"] } });
  assert.deepEqual(PUBLISH.on, { release: { types: ["published"] } });
  for (const { concurrency } of [RELEASE, PUBLISH]) {
    assert.equal(concurrency["cancel-in-progress"], "false");
  }
});

rule("rights_and_environments_are_those_of_the_spec", ({ DESKTOP, RELEASE, PUBLISH }) => {
  const rightsOf = (workflow) => ({
    all: workflow.permissions,
    jobs: mapJobs(workflow, ({ permissions = null, environment = null }) => [
      permissions,
      environment,
    ]),
  });
  const read = { contents: "read" };
  const write = { contents: "write" };

  assert.deepEqual(rightsOf(DESKTOP), {
    all: read,
    jobs: {
      checks: [null, null],
      deny: [null, null],
      unit: [null, null],
      server: [null, null],
      package: [null, null],
      update: [null, null],
    },
  });
  assert.deepEqual(rightsOf(RELEASE), {
    all: {},
    jobs: {
      check: [read, null],
      "build-linux": [read, null],
      "build-macos": [read, "desktop-macos"],
      "build-windows": [read, "desktop-windows"],
      "sign-updates": [read, "desktop-update-key"],
      draft: [write, null],
    },
  });
  assert.deepEqual(rightsOf(PUBLISH), { all: {}, jobs: { publish: [write, null] } });
});

// Only GitHub's own computers. One of somebody else could keep what it sees.
rule("jobs_run_only_on_these_computers", ({ DESKTOP, RELEASE, PUBLISH }) => {
  const runners = (workflow) => mapJobs(workflow, (job) => job["runs-on"]);
  assert.deepEqual(runners(DESKTOP), {
    checks: "ubuntu-22.04",
    deny: "ubuntu-22.04",
    unit: "${{ matrix.os }}",
    server: "ubuntu-22.04",
    package: "${{ matrix.os }}",
    update: "${{ matrix.os }}",
  });
  for (const name of ["unit", "package", "update"]) {
    const os = ["ubuntu-22.04", "macos-latest", "windows-latest"];
    assert.deepEqual(DESKTOP.jobs[name].strategy, { "fail-fast": "false", matrix: { os } });
  }
  assert.deepEqual(runners(RELEASE), {
    check: "ubuntu-22.04",
    "build-linux": "ubuntu-22.04",
    "build-macos": "macos-latest",
    "build-windows": "windows-latest",
    "sign-updates": "ubuntu-22.04",
    draft: "ubuntu-22.04",
  });
  assert.deepEqual(runners(PUBLISH), { publish: "ubuntu-22.04" });
});

rule("jobs_have_a_time_limit", (workflows) => {
  // Without one, GitHub stops a job that hangs only after six hours.
  for (const { where, file, name, job } of listJobs(workflows)) {
    const minutes =
      file === "DESKTOP" && name === "server" ? "30" :
      file === "RELEASE" && name === "build-macos" ? "120" : "60";
    assert.equal(job["timeout-minutes"], minutes, where);
  }
});

// With `bash`, GitHub ends a step at the first error. With any other text for it, it doesn't.
rule("shells_end_a_step_at_the_first_error", (workflows) => {
  const { DESKTOP, RELEASE, PUBLISH } = workflows;
  for (const { defaults } of [DESKTOP, RELEASE, PUBLISH]) {
    assert.deepEqual(defaults, { run: { shell: "bash" } });
  }
  const found = listJobs(workflows).flatMap(({ where, job }) =>
    job.steps.filter(({ shell }) => shell !== undefined).map((s) => [where, s.name, s.shell]),
  );
  assert.deepEqual(found, [
    ["RELEASE, build-windows", "Check the signature of the installer", "pwsh"],
    ["RELEASE, build-windows", "Check the signature of the installed app", "pwsh"],
  ]);
  for (const { where, job } of listJobs(workflows)) {
    for (const run of scriptsOf(job)) {
      assert.doesNotMatch(run, /\|\||\bset [-+]|;\s*true\b|\|\s*true\b/, where);
    }
  }
});

rule("nothing_is_drafted_without_the_jobs_before", ({ RELEASE }) => {
  const builds = ["build-linux", "build-macos", "build-windows"];
  assert.deepEqual(
    mapJobs(RELEASE, ({ needs = null }) => needs),
    {
      check: null,
      "build-linux": "check",
      "build-macos": "check",
      "build-windows": "check",
      "sign-updates": ["check", ...builds],
      draft: ["check", ...builds, "sign-updates"],
    },
  );
});

const API_KEY = ["APPLE_API_ISSUER", "APPLE_API_KEY", "APPLE_API_KEY_P8"];
const CERTIFICATE = ["APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD", "APPLE_SIGNING_IDENTITY"];

// The only steps that get a secret. The first one of each job gets all of that job.
const SECRETS = {
  "build-macos": {
    "Sign and package the app": [...CERTIFICATE, ...API_KEY],
    "Notarise the disk image": API_KEY,
  },
  "build-windows": {
    "Sign and package the app": ["WINDOWS_SIGNING_CERTIFICATE", "WINDOWS_SIGNING_TOKEN"],
  },
  "sign-updates": {
    "Sign the update files": ["TAURI_SIGNING_PRIVATE_KEY", "TAURI_SIGNING_PRIVATE_KEY_PASSWORD"],
  },
};
const SECRETS_CHECK = "Check that all secrets are there";

rule("secrets_reach_only_their_steps", ({ DESKTOP, RELEASE, PUBLISH }) => {
  const expected = Object.entries(SECRETS).flatMap(([job, steps]) => {
    const entries = (step, names, text) =>
      names.map((name) => [`jobs > ${job} > steps > ${step} > env > ${name}`, text(name)]);
    const all = Object.values(steps)[0];
    return [
      // Only whether there is one. An empty secret gives an empty text.
      ...entries(SECRETS_CHECK, all, (name) => `\${{ secrets.${name} && 'set' }}`),
      ...Object.entries(steps).flatMap(([step, names]) =>
        entries(step, names, (name) => `\${{ secrets.${name} }}`),
      ),
    ];
  });
  const found = listExpressions(RELEASE)
    .filter(({ text }) => /secrets/i.test(text))
    .map(({ path, text }) => [path.join(" > "), text]);
  assert.equal(found.length, expected.length);
  assert.deepEqual(Object.fromEntries(found), Object.fromEntries(expected));

  for (const workflow of [DESKTOP, PUBLISH]) {
    assert.deepEqual(listExpressions(workflow).filter(({ text }) => /secrets/i.test(text)), []);
  }
});

// A job elsewhere with one of these environments could get the same approval.
rule("no_other_workflow_names_the_environments_or_their_secrets", ({ texts }) => {
  const names = [
    "desktop-macos",
    "desktop-windows",
    "desktop-update-key",
    ...Object.values(SECRETS).flatMap((steps) => Object.values(steps).flat()),
  ];
  for (const [file, text] of Object.entries(texts).filter(([file]) => file !== RELEASE_FILE)) {
    // GitHub doesn't look at the case of these names.
    const found = names.filter((name) => text.toLowerCase().includes(name.toLowerCase()));
    assert.deepEqual(found, [], file);
  }
});

// All of them, so that nothing else from GitHub gets into a workflow, for example the job's
// token in another form.
rule("expressions_are_only_the_known_ones", ({ DESKTOP, RELEASE, PUBLISH }) => {
  const others = (workflow) => [
    ...new Set(
      listExpressions(workflow)
        .map(({ text }) => text)
        .filter((text) => !/secrets/i.test(text)),
    ),
  ];
  assert.deepEqual(others(DESKTOP).sort(), [
    "${{ matrix.os }}",
    "desktop-server-${{ hashFiles('rust-toolchain.toml', 'Cargo.lock', 'apps/desktop/src-tauri/Cargo.lock') }}",
    "github.ref == 'refs/heads/main'",
    "runner.os != 'macOS'",
    "runner.os == 'Linux'",
    "runner.os == 'Windows'",
    "runner.os == 'macOS'",
  ]);
  assert.deepEqual(others(RELEASE).sort(), [
    "${{ github.token }}",
    "${{ needs.build-linux.outputs.deb }}",
    "${{ needs.build-macos.outputs.app }}",
    "${{ needs.build-macos.outputs.dmg }}",
    "${{ needs.build-windows.outputs.exe }}",
    "${{ needs.check.outputs.version }}",
    "${{ needs.sign-updates.outputs.app }}",
    "${{ needs.sign-updates.outputs.deb }}",
    "${{ needs.sign-updates.outputs.exe }}",
    "${{ runner.temp }}/files",
    "${{ runner.temp }}/linux",
    "${{ runner.temp }}/macos",
    "${{ runner.temp }}/signatures",
    "${{ runner.temp }}/windows",
    "${{ steps.hashes.outputs.app }}",
    "${{ steps.hashes.outputs.deb }}",
    "${{ steps.hashes.outputs.dmg }}",
    "${{ steps.hashes.outputs.exe }}",
    "${{ steps.tag.outputs.version }}",
    "desktop-release-${{ github.ref }}",
  ]);
  const isDesktop = "startsWith(github.event.release.tag_name, 'desktop-v')";
  assert.deepEqual(others(PUBLISH).sort(), [
    "${{ github.event.release.tag_name }}",
    "${{ github.token }}",
    `desktop-publish-\${{ ${isDesktop} }}`,
    isDesktop,
  ]);
  assert.equal(PUBLISH.jobs.publish.if, isDesktop);
});

rule("token_reaches_only_the_steps_that_write", ({ DESKTOP, RELEASE, PUBLISH }) => {
  const places = (workflow) =>
    listTexts(workflow)
      .filter(({ text }) => /github\.token|GITHUB_TOKEN/i.test(text))
      .map(({ path }) => path.join(" > "));
  assert.deepEqual(places(DESKTOP), []);
  assert.deepEqual(places(RELEASE), ["jobs > draft > steps > Make the draft > env > GH_TOKEN"]);
  assert.deepEqual(places(PUBLISH), [
    "jobs > publish > steps > Check the release and let the apps find it > env > GH_TOKEN",
  ]);
});

const VERSION = "${{ needs.check.outputs.version }}";
const BUILD_HASHES = ["DEB_SHA256", "APP_SHA256", "DMG_SHA256", "EXE_SHA256"];
const SIGNATURE_HASHES = ["APP_SIG_SHA256", "EXE_SIG_SHA256", "DEB_SIG_SHA256"];

// Some variables make the shell or Node run other code first, for example BASH_ENV and
// NODE_OPTIONS.
rule("variables_are_only_the_known_ones", (workflows) => {
  const { DESKTOP, RELEASE, PUBLISH } = workflows;
  assert.deepEqual(DESKTOP.env, { CARGO_TERM_COLOR: "always" });
  assert.deepEqual(RELEASE.env, {
    CARGO_TERM_COLOR: "always",
    CONFIGS:
      "--config src-tauri/tauri.package.conf.json --config src-tauri/tauri.release.conf.json",
  });
  assert.equal(PUBLISH.env, undefined);

  const ofJobs = (workflow) => mapJobs(workflow, ({ env = null }) => env);
  const target = "apps/desktop/src-tauri/target";
  const BUNDLE = `${target}/release/bundle`;
  assert.deepEqual(ofJobs(DESKTOP), { checks: null, deny: null, unit: null, server: null, package: null, update: null });
  assert.deepEqual(ofJobs(RELEASE), {
    check: null,
    "build-linux": { VERSION, BUNDLE },
    "build-macos": { VERSION, BUNDLE: `${target}/universal-apple-darwin/release/bundle` },
    "build-windows": { VERSION, BUNDLE },
    "sign-updates": { VERSION },
    draft: { VERSION },
  });
  assert.deepEqual(ofJobs(PUBLISH), { publish: null });

  const ofSteps = (workflow) =>
    mapJobs(workflow, ({ steps }) =>
      steps.filter(({ env }) => env !== undefined).map((s) => [s.name, Object.keys(s.env)]),
    );
  const withSecrets = (job) => [
    [SECRETS_CHECK, Object.values(SECRETS[job])[0]],
    ...Object.entries(SECRETS[job]),
  ];
  const [check, sign] = withSecrets("sign-updates");
  assert.deepEqual(ofSteps(DESKTOP), { checks: [], deny: [], unit: [], server: [], package: [], update: [] });
  assert.deepEqual(ofSteps(RELEASE), {
    check: [],
    "build-linux": [],
    "build-macos": withSecrets("build-macos"),
    "build-windows": withSecrets("build-windows"),
    "sign-updates": [check, ["Check that the files are those of the builds", BUILD_HASHES], sign],
    draft: [
      [
        "Check that the files are those of the jobs before",
        [...BUILD_HASHES, ...SIGNATURE_HASHES],
      ],
      ["Make the draft", ["GH_TOKEN"]],
    ],
  });
  assert.deepEqual(ofSteps(PUBLISH), {
    publish: [["Check the release and let the apps find it", ["GH_TOKEN", "TAG"]]],
  });

  // A script could set them for the steps after it too.
  for (const { where, job } of listJobs(workflows)) {
    for (const run of scriptsOf(job)) {
      assert.doesNotMatch(run, /GITHUB_ENV|GITHUB_PATH|BASH_ENV|NODE_OPTIONS/, where);
    }
  }
});

rule("no_text_from_outside_is_in_a_script", (workflows) => {
  // GitHub would put it in before the shell reads the script, so it could be a command.
  for (const { where, job } of listJobs(workflows)) {
    for (const run of scriptsOf(job)) {
      assert.ok(!run.includes("${{"), `${where}: ${run}`);
    }
  }
});

// What v4 was on 2026-12-04. A new commit is looked at before it gets in here.
const CHECKOUT = "actions/checkout@11d5960a326750d5838078e36cf38b85af677262";
const DOWNLOAD = "actions/download-artifact@d3f86a106a0bac45b974a628896c90dbdf5c8093";
const UPLOAD = "actions/upload-artifact@ea165f8d65b6e75b540449e92b4886f43607fa02";

rule("only_known_actions_are_used", ({ texts, DESKTOP, RELEASE, PUBLISH }) => {
  const used = (workflow) => [
    ...new Set(
      Object.values(workflow.jobs).flatMap(({ steps }) => steps.flatMap(({ uses = [] }) => uses)),
    ),
  ];
  assert.deepEqual(used(RELEASE).sort(), [CHECKOUT, DOWNLOAD, UPLOAD]);
  // These two have nothing to hand over. The first one has no secrets and may only read.
  assert.deepEqual(used(PUBLISH), [CHECKOUT]);
  assert.deepEqual(used(DESKTOP), [
    "actions/checkout@v4",
    "actions/setup-node@49933ea5288caeca8642d1e84afbd3f7d6820020",
    "actions/cache/restore@caa296126883cff596d87d8935842f9db880ef25",
    "actions/cache/save@caa296126883cff596d87d8935842f9db880ef25",
  ]);

  // With the comment that says which version it is.
  const allowed = [CHECKOUT, DOWNLOAD, UPLOAD].map((action) => `- uses: ${action} # v4`);
  for (const file of [RELEASE_FILE, PUBLISH_FILE]) {
    const lines = texts[file].split("\n").filter((line) => line.includes("uses:"));
    assert.ok(lines.length > 0, file);
    for (const line of lines) {
      assert.ok(allowed.includes(line.trim()), line);
    }
  }
});

rule("checkout_leaves_no_token_behind", ({ DESKTOP, RELEASE, PUBLISH }) => {
  const options = (workflow) => optionsOf(workflow, "checkout");
  const plain = [{ "persist-credentials": "false" }];
  assert.deepEqual(options(DESKTOP), {
    checks: plain,
    deny: plain,
    unit: plain,
    server: plain,
    package: plain,
    update: plain,
  });
  assert.deepEqual(options(RELEASE), {
    check: [{ "fetch-depth": "0", "persist-credentials": "false" }],
    "build-linux": plain,
    "build-macos": plain,
    "build-windows": plain,
    "sign-updates": plain,
    draft: plain,
  });
  // Not the commit of the release's tag.
  assert.deepEqual(options(PUBLISH), {
    publish: [{ ref: "main", "persist-credentials": "false" }],
  });
});

// The jobs word for word
//
// The other rules say what matters, but a script can do harm in more ways than they know. So
// this is the whole text, without the comments, of every job that makes a release or lets the
// apps find it.

const START = `
  - uses: ${CHECKOUT}
    with:
      persist-credentials: false
  - name: Check the version of Node
    run: node apps/desktop/release/check-node.mjs`;

const DOWNLOAD_BUILDS = `
  - uses: ${DOWNLOAD}
    with:
      name: files-linux
      path: \${{ runner.temp }}/linux
  - uses: ${DOWNLOAD}
    with:
      name: files-macos
      path: \${{ runner.temp }}/macos
  - uses: ${DOWNLOAD}
    with:
      name: files-windows
      path: \${{ runner.temp }}/windows`;

const BUILD_HASHES_ENV = `
      DEB_SHA256: \${{ needs.build-linux.outputs.deb }}
      APP_SHA256: \${{ needs.build-macos.outputs.app }}
      DMG_SHA256: \${{ needs.build-macos.outputs.dmg }}
      EXE_SHA256: \${{ needs.build-windows.outputs.exe }}`;

const CHECK_BUILDS = `
      node apps/desktop/release/check-files.mjs "$RUNNER_TEMP/linux" \\
        "signxline_\${VERSION}_amd64.deb" "$DEB_SHA256"
      node apps/desktop/release/check-files.mjs "$RUNNER_TEMP/macos" \\
        "signxline_\${VERSION}_universal.app.tar.gz" "$APP_SHA256" \\
        "signxline_\${VERSION}_universal.dmg" "$DMG_SHA256"
      node apps/desktop/release/check-files.mjs "$RUNNER_TEMP/windows" \\
        "signxline_\${VERSION}_x64-setup.exe" "$EXE_SHA256"`;

const VERIFY = `
  - name: Check the signatures
    run: |
      config=./apps/desktop/src-tauri/tauri.release.conf.json
      pubkey=$(node -p "require('$config').plugins.updater.pubkey")
      node apps/desktop/release/verify.mjs --pubkey "$pubkey" --version "$VERSION" \\
        "$RUNNER_TEMP/files/signxline_\${VERSION}_universal.app.tar.gz" \\
        "$RUNNER_TEMP/files/signxline_\${VERSION}_x64-setup.exe" \\
        "$RUNNER_TEMP/files/signxline_\${VERSION}_amd64.deb"`;

const uploadOf = (name, folder) => `
  - uses: ${UPLOAD}
    with:
      name: ${name}
      path: \${{ runner.temp }}/${folder}
      if-no-files-found: error
      overwrite: true`;

const CHECK_JOB = `
runs-on: ubuntu-22.04
timeout-minutes: 60
permissions:
  contents: read
outputs:
  version: \${{ steps.tag.outputs.version }}
steps:
  - uses: ${CHECKOUT}
    with:
      fetch-depth: 0
      persist-credentials: false
  - name: Check the version of Node
    run: node apps/desktop/release/check-node.mjs
  - name: Check the tag
    id: tag
    run: |
      version=$(node apps/desktop/release/check-tag.mjs "$GITHUB_REF_NAME")
      echo "version=$version" >> "$GITHUB_OUTPUT"
  - name: Check the configuration
    run: |
      if ! node apps/desktop/release/check-config.mjs; then
        echo "::error title=The configuration isn't ready for a release::The reasons are in" \\
          "the log of this step. The update key is made by the maintainer, and its public" \\
          "part belongs into apps/desktop/src-tauri/tauri.release.conf.json."
        exit 1
      fi
  - name: Check that the commit is on main
    run: |
      if ! git merge-base --is-ancestor HEAD refs/remotes/origin/main; then
        echo "::error::The commit of this tag is not on main."
        exit 1
      fi
`;

const SIGN_JOB = `
needs: [check, build-linux, build-macos, build-windows]
runs-on: ubuntu-22.04
timeout-minutes: 60
environment: desktop-update-key
permissions:
  contents: read
outputs:
  app: \${{ steps.hashes.outputs.app }}
  exe: \${{ steps.hashes.outputs.exe }}
  deb: \${{ steps.hashes.outputs.deb }}
env:
  VERSION: \${{ needs.check.outputs.version }}
steps:${START}
  - name: Check that all secrets are there
    env:
      TAURI_SIGNING_PRIVATE_KEY: \${{ secrets.TAURI_SIGNING_PRIVATE_KEY && 'set' }}
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: \${{ secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD && 'set' }}
    run: |
      node apps/desktop/release/check-secrets.mjs \\
        TAURI_SIGNING_PRIVATE_KEY TAURI_SIGNING_PRIVATE_KEY_PASSWORD
  - name: Install Tauri's command line
    run: cd apps/desktop/release/signer && npm ci --ignore-scripts --no-audit --no-fund
${DOWNLOAD_BUILDS}
  - name: Check that the files are those of the builds
    env:${BUILD_HASHES_ENV}
    run: |${CHECK_BUILDS}
      mkdir "$RUNNER_TEMP/files"
      mv "$RUNNER_TEMP"/{linux,macos,windows}/* "$RUNNER_TEMP/files"
  - name: Sign the update files
    env:
      TAURI_SIGNING_PRIVATE_KEY: \${{ secrets.TAURI_SIGNING_PRIVATE_KEY }}
      TAURI_SIGNING_PRIVATE_KEY_PASSWORD: \${{ secrets.TAURI_SIGNING_PRIVATE_KEY_PASSWORD }}
    run: |
      for file in \\
        "signxline_\${VERSION}_universal.app.tar.gz" \\
        "signxline_\${VERSION}_x64-setup.exe" \\
        "signxline_\${VERSION}_amd64.deb"
      do
        node apps/desktop/release/signer/node_modules/@tauri-apps/cli/tauri.js \\
          signer sign --app-version "$VERSION" "$RUNNER_TEMP/files/$file"
      done${VERIFY}
  - name: Collect the signatures
    run: |
      mkdir "$RUNNER_TEMP/signatures"
      mv "$RUNNER_TEMP/files/signxline_\${VERSION}_universal.app.tar.gz.sig" \\
        "$RUNNER_TEMP/files/signxline_\${VERSION}_x64-setup.exe.sig" \\
        "$RUNNER_TEMP/files/signxline_\${VERSION}_amd64.deb.sig" \\
        "$RUNNER_TEMP/signatures"
  - name: Give the hashes to the next job
    id: hashes
    run: |
      cd "$RUNNER_TEMP/signatures"
      app=$(sha256sum < "signxline_\${VERSION}_universal.app.tar.gz.sig" | cut -d " " -f 1)
      exe=$(sha256sum < "signxline_\${VERSION}_x64-setup.exe.sig" | cut -d " " -f 1)
      deb=$(sha256sum < "signxline_\${VERSION}_amd64.deb.sig" | cut -d " " -f 1)
      echo "app=$app" >> "$GITHUB_OUTPUT"
      echo "exe=$exe" >> "$GITHUB_OUTPUT"
      echo "deb=$deb" >> "$GITHUB_OUTPUT"${uploadOf("signatures", "signatures")}
`;

const DRAFT_JOB = `
needs: [check, build-linux, build-macos, build-windows, sign-updates]
runs-on: ubuntu-22.04
timeout-minutes: 60
permissions:
  contents: write
env:
  VERSION: \${{ needs.check.outputs.version }}
steps:${START}${DOWNLOAD_BUILDS}
  - uses: ${DOWNLOAD}
    with:
      name: signatures
      path: \${{ runner.temp }}/signatures
  - name: Check that the files are those of the jobs before
    env:${BUILD_HASHES_ENV}
      APP_SIG_SHA256: \${{ needs.sign-updates.outputs.app }}
      EXE_SIG_SHA256: \${{ needs.sign-updates.outputs.exe }}
      DEB_SIG_SHA256: \${{ needs.sign-updates.outputs.deb }}
    run: |${CHECK_BUILDS}
      node apps/desktop/release/check-files.mjs "$RUNNER_TEMP/signatures" \\
        "signxline_\${VERSION}_universal.app.tar.gz.sig" "$APP_SIG_SHA256" \\
        "signxline_\${VERSION}_x64-setup.exe.sig" "$EXE_SIG_SHA256" \\
        "signxline_\${VERSION}_amd64.deb.sig" "$DEB_SIG_SHA256"
      mkdir "$RUNNER_TEMP/files"
      mv "$RUNNER_TEMP"/{linux,macos,windows,signatures}/* "$RUNNER_TEMP/files"${VERIFY}
  - name: Make latest.json and the checksums
    run: |
      releases=https://github.com/occupysaas/signxline/releases
      echo "What is new: $releases/tag/$GITHUB_REF_NAME" > "$RUNNER_TEMP/app-notes.txt"
      node apps/desktop/release/manifest.mjs --version "$VERSION" \\
        --notes "$RUNNER_TEMP/app-notes.txt" \\
        --base-url "$releases/download/$GITHUB_REF_NAME" --dir "$RUNNER_TEMP/files"
  - name: Write the text of the release
    run: |
      cat > "$RUNNER_TEMP/release-notes.md" << 'END'
      - macOS 12 or later: the \`.dmg\` file
      - Windows 10 and 11 on x86-64: the \`-setup.exe\` file. The app needs Microsoft's
        WebView2. Windows 11 includes it. On a computer without it, the installer downloads
        it from Microsoft.
      - Ubuntu 22.04, Debian 12 or later on x86-64: the \`.deb\` file

      The other files are for the updates of installed apps, and \`SHA256SUMS\` shows whether a
      download is damaged.
      END
  - name: Make the draft
    env:
      GH_TOKEN: \${{ github.token }}
    run: |
      gh api --paginate --jq '.[].tag_name' \\
        "repos/$GITHUB_REPOSITORY/releases?per_page=100" > "$RUNNER_TEMP/tags.txt"
      if grep -Fxq -- "$GITHUB_REF_NAME" "$RUNNER_TEMP/tags.txt"; then
        echo "::error::There is already a release or a draft for $GITHUB_REF_NAME, and" \\
          "nothing was changed. If it is a draft that nobody needs, for example because an" \\
          "upload broke off, delete it by hand and start this job again."
        exit 1
      fi
      cd "$RUNNER_TEMP/files"
      gh release create "$GITHUB_REF_NAME" --repo "$GITHUB_REPOSITORY" \\
        --draft --prerelease --verify-tag \\
        --title "signxline desktop $VERSION" --notes-file "$RUNNER_TEMP/release-notes.md" \\
        "signxline_\${VERSION}_universal.dmg" \\
        "signxline_\${VERSION}_universal.app.tar.gz" \\
        "signxline_\${VERSION}_universal.app.tar.gz.sig" \\
        "signxline_\${VERSION}_x64-setup.exe" \\
        "signxline_\${VERSION}_x64-setup.exe.sig" \\
        "signxline_\${VERSION}_amd64.deb" \\
        "signxline_\${VERSION}_amd64.deb.sig" \\
        latest.json SHA256SUMS
`;

const PUBLISH_JOB = `
if: startsWith(github.event.release.tag_name, 'desktop-v')
runs-on: ubuntu-22.04
timeout-minutes: 60
permissions:
  contents: write
steps:
  - uses: ${CHECKOUT}
    with:
      ref: main
      persist-credentials: false
  - name: Check the version of Node
    run: node apps/desktop/release/check-node.mjs
  - name: Check the release and let the apps find it
    env:
      GH_TOKEN: \${{ github.token }}
      TAG: \${{ github.event.release.tag_name }}
    run: node apps/desktop/release/publish.mjs "$TAG"
`;

const TOOLCHAIN = `
  - run: rustup show
  - name: Check the lock file
    run: cd apps/desktop/src-tauri && cargo fetch --locked`;

const NOTICES = `
  - run: cargo install --locked cargo-about --version 0.9.3 --features cli
  - name: Collect the licence texts
    run: make desktop-notices`;

const LINUX_JOB = `
needs: check
runs-on: ubuntu-22.04
timeout-minutes: 60
permissions:
  contents: read
outputs:
  deb: \${{ steps.hashes.outputs.deb }}
env:
  VERSION: \${{ needs.check.outputs.version }}
  BUNDLE: apps/desktop/src-tauri/target/release/bundle
steps:${START}
  - name: Install the system packages
    run: |
      sudo apt-get update
      sudo apt-get install -y libwebkit2gtk-4.1-dev libgtk-3-dev librsvg2-dev xvfb
${TOOLCHAIN}${NOTICES}
  - name: Build the app
    run: cd apps/desktop && npm run tauri -- build --no-bundle $CONFIGS
  - name: Package the app
    run: cd apps/desktop && npm run tauri -- bundle $CONFIGS
  - name: Take out what doesn't belong into the package
    run: |
      node apps/desktop/release/clean-deb.mjs "$BUNDLE/deb/signxline_\${VERSION}_amd64.deb"
  - name: Install the app
    run: sudo apt-get install -y "./$BUNDLE/deb/signxline_\${VERSION}_amd64.deb"
  - name: Check that it is not a build for the update test
    run: |
      node apps/desktop/release/find-marker.mjs --expect absent /usr/bin/signxline-desktop
  - name: Start the installed app
    run: make desktop-start-test DESKTOP_EXECUTABLE=/usr/bin/signxline-desktop
  - name: Collect the files
    run: |
      mkdir "$RUNNER_TEMP/files"
      mv "$BUNDLE/deb/signxline_\${VERSION}_amd64.deb" "$RUNNER_TEMP/files"
  - name: Give the hashes to the next jobs
    id: hashes
    run: |
      cd "$RUNNER_TEMP/files"
      deb=$(sha256sum < "signxline_\${VERSION}_amd64.deb" | cut -d " " -f 1)
      echo "deb=$deb" >> "$GITHUB_OUTPUT"${uploadOf("files-linux", "files")}
`;

const MACOS_JOB = `
needs: check
runs-on: macos-latest
timeout-minutes: 120
environment: desktop-macos
permissions:
  contents: read
outputs:
  app: \${{ steps.hashes.outputs.app }}
  dmg: \${{ steps.hashes.outputs.dmg }}
env:
  VERSION: \${{ needs.check.outputs.version }}
  BUNDLE: apps/desktop/src-tauri/target/universal-apple-darwin/release/bundle
steps:${START}
  - name: Check that all secrets are there
    env:
      APPLE_CERTIFICATE: \${{ secrets.APPLE_CERTIFICATE && 'set' }}
      APPLE_CERTIFICATE_PASSWORD: \${{ secrets.APPLE_CERTIFICATE_PASSWORD && 'set' }}
      APPLE_SIGNING_IDENTITY: \${{ secrets.APPLE_SIGNING_IDENTITY && 'set' }}
      APPLE_API_ISSUER: \${{ secrets.APPLE_API_ISSUER && 'set' }}
      APPLE_API_KEY: \${{ secrets.APPLE_API_KEY && 'set' }}
      APPLE_API_KEY_P8: \${{ secrets.APPLE_API_KEY_P8 && 'set' }}
    run: |
      node apps/desktop/release/check-secrets.mjs \\
        APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_SIGNING_IDENTITY \\
        APPLE_API_ISSUER APPLE_API_KEY APPLE_API_KEY_P8${TOOLCHAIN}
  - name: Add the other processor of macOS
    run: rustup target add aarch64-apple-darwin x86_64-apple-darwin${NOTICES}
  - name: Build the app
    run: |
      cd apps/desktop
      npm run tauri -- build --no-bundle --target universal-apple-darwin $CONFIGS
  - name: Sign and package the app
    env:
      APPLE_CERTIFICATE: \${{ secrets.APPLE_CERTIFICATE }}
      APPLE_CERTIFICATE_PASSWORD: \${{ secrets.APPLE_CERTIFICATE_PASSWORD }}
      APPLE_SIGNING_IDENTITY: \${{ secrets.APPLE_SIGNING_IDENTITY }}
      APPLE_API_ISSUER: \${{ secrets.APPLE_API_ISSUER }}
      APPLE_API_KEY: \${{ secrets.APPLE_API_KEY }}
      APPLE_API_KEY_P8: \${{ secrets.APPLE_API_KEY_P8 }}
    run: |
      export APPLE_API_KEY_PATH="$RUNNER_TEMP/apple-api-key.p8"
      trap 'rm -f "$APPLE_API_KEY_PATH"' EXIT
      (umask 077 && printf '%s\\n' "$APPLE_API_KEY_P8" > "$APPLE_API_KEY_PATH")
      unset APPLE_API_KEY_P8
      cd apps/desktop
      npm run tauri -- bundle --target universal-apple-darwin $CONFIGS
  - name: Take the app out of the disk image
    run: |
      hdiutil attach -nobrowse -readonly -mountpoint "$RUNNER_TEMP/image" \\
        "$BUNDLE/dmg/signxline_\${VERSION}_universal.dmg"
      ditto "$RUNNER_TEMP/image/signxline.app" "$RUNNER_TEMP/signxline.app"
      hdiutil detach "$RUNNER_TEMP/image"
  - name: Check the signature of the app
    run: |
      for app in "$BUNDLE/macos/signxline.app" "$RUNNER_TEMP/signxline.app"; do
        codesign --verify --deep --strict --verbose=2 "$app"
      done
  - name: Check that macOS accepts the app
    run: |
      for app in "$BUNDLE/macos/signxline.app" "$RUNNER_TEMP/signxline.app"; do
        spctl --assess --type execute --verbose=2 "$app" 2>&1 | tee "$RUNNER_TEMP/spctl.txt"
        grep -Fxq "source=Notarized Developer ID" "$RUNNER_TEMP/spctl.txt"
      done
  - name: Check that the notarisation is in the app
    run: |
      for app in "$BUNDLE/macos/signxline.app" "$RUNNER_TEMP/signxline.app"; do
        xcrun stapler validate "$app"
      done
  - name: Notarise the disk image
    env:
      APPLE_API_ISSUER: \${{ secrets.APPLE_API_ISSUER }}
      APPLE_API_KEY: \${{ secrets.APPLE_API_KEY }}
      APPLE_API_KEY_P8: \${{ secrets.APPLE_API_KEY_P8 }}
    run: |
      key="$RUNNER_TEMP/apple-api-key.p8"
      trap 'rm -f "$key"' EXIT
      (umask 077 && printf '%s\\n' "$APPLE_API_KEY_P8" > "$key")
      unset APPLE_API_KEY_P8
      xcrun notarytool submit "$BUNDLE/dmg/signxline_\${VERSION}_universal.dmg" --wait \\
        --key "$key" --key-id "$APPLE_API_KEY" --issuer "$APPLE_API_ISSUER"
  - name: Put the notarisation into the disk image
    run: xcrun stapler staple "$BUNDLE/dmg/signxline_\${VERSION}_universal.dmg"
  - name: Check that macOS accepts the disk image
    run: |
      spctl --assess --type open --context context:primary-signature --verbose=2 \\
        "$BUNDLE/dmg/signxline_\${VERSION}_universal.dmg" 2>&1 | tee "$RUNNER_TEMP/spctl.txt"
      grep -Fxq "source=Notarized Developer ID" "$RUNNER_TEMP/spctl.txt"
  - name: Check that the notarisation is in the disk image
    run: xcrun stapler validate "$BUNDLE/dmg/signxline_\${VERSION}_universal.dmg"
  - name: Check that it is not a build for the update test
    run: |
      node apps/desktop/release/find-marker.mjs --expect absent \\
        "$BUNDLE/macos/signxline.app/Contents/MacOS/signxline-desktop" \\
        "$RUNNER_TEMP/signxline.app/Contents/MacOS/signxline-desktop"
  - name: Start the app from the disk image
    run: |
      make desktop-start-test \\
        DESKTOP_EXECUTABLE="$RUNNER_TEMP/signxline.app/Contents/MacOS/signxline-desktop"
  - name: Make the update file and collect the files
    run: |
      mkdir "$RUNNER_TEMP/files"
      apps/desktop/release/pack-macos.sh "$BUNDLE/macos/signxline.app" \\
        "$RUNNER_TEMP/files/signxline_\${VERSION}_universal.app.tar.gz"
      mv "$BUNDLE/dmg/signxline_\${VERSION}_universal.dmg" "$RUNNER_TEMP/files"
  - name: Give the hashes to the next jobs
    id: hashes
    run: |
      cd "$RUNNER_TEMP/files"
      app=$(shasum -a 256 < "signxline_\${VERSION}_universal.app.tar.gz" | cut -d " " -f 1)
      dmg=$(shasum -a 256 < "signxline_\${VERSION}_universal.dmg" | cut -d " " -f 1)
      echo "app=$app" >> "$GITHUB_OUTPUT"
      echo "dmg=$dmg" >> "$GITHUB_OUTPUT"${uploadOf("files-macos", "files")}
`;

const WINDOWS_JOB = `
needs: check
runs-on: windows-latest
timeout-minutes: 60
environment: desktop-windows
permissions:
  contents: read
outputs:
  exe: \${{ steps.hashes.outputs.exe }}
env:
  VERSION: \${{ needs.check.outputs.version }}
  BUNDLE: apps/desktop/src-tauri/target/release/bundle
steps:${START}
  - name: Check that all secrets are there
    env:
      WINDOWS_SIGNING_CERTIFICATE: \${{ secrets.WINDOWS_SIGNING_CERTIFICATE && 'set' }}
      WINDOWS_SIGNING_TOKEN: \${{ secrets.WINDOWS_SIGNING_TOKEN && 'set' }}
    run: |
      node apps/desktop/release/check-secrets.mjs \\
        WINDOWS_SIGNING_CERTIFICATE WINDOWS_SIGNING_TOKEN${TOOLCHAIN}${NOTICES}
  - name: Build the app
    run: cd apps/desktop && npm run tauri -- build --no-bundle $CONFIGS
  - name: Sign and package the app
    env:
      WINDOWS_SIGNING_CERTIFICATE: \${{ secrets.WINDOWS_SIGNING_CERTIFICATE }}
      WINDOWS_SIGNING_TOKEN: \${{ secrets.WINDOWS_SIGNING_TOKEN }}
    run: cd apps/desktop && npm run tauri -- bundle $CONFIGS
  - name: Check the signature of the installer
    shell: pwsh
    run: |
      $file = "$env:BUNDLE/nsis/signxline_\${env:VERSION}_x64-setup.exe"
      $signature = Get-AuthenticodeSignature -LiteralPath $file
      if ($signature.Status -ne "Valid") { throw "the signature is $($signature.Status)" }
      if ($null -eq $signature.TimeStamperCertificate) { throw "there is no timestamp" }
  - name: Install the app
    run: |
      # Git's shell would turn /S into a path.
      MSYS_NO_PATHCONV=1 "./$BUNDLE/nsis/signxline_\${VERSION}_x64-setup.exe" /S
  - name: Check the signature of the installed app
    shell: pwsh
    run: |
      $file = "$env:LOCALAPPDATA/signxline/signxline-desktop.exe"
      $signature = Get-AuthenticodeSignature -LiteralPath $file
      if ($signature.Status -ne "Valid") { throw "the signature is $($signature.Status)" }
      if ($null -eq $signature.TimeStamperCertificate) { throw "there is no timestamp" }
  - name: Check that it is not a build for the update test
    run: |
      node apps/desktop/release/find-marker.mjs --expect absent \\
        "$(cygpath -m "$LOCALAPPDATA")/signxline/signxline-desktop.exe"
  - name: Start the installed app
    run: |
      make desktop-start-test \\
        DESKTOP_EXECUTABLE="$(cygpath -m "$LOCALAPPDATA")/signxline/signxline-desktop.exe"
  - name: Collect the files
    run: |
      mkdir "$RUNNER_TEMP/files"
      mv "$BUNDLE/nsis/signxline_\${VERSION}_x64-setup.exe" "$RUNNER_TEMP/files"
  - name: Give the hashes to the next jobs
    id: hashes
    run: |
      cd "$RUNNER_TEMP/files"
      exe=$(sha256sum < "signxline_\${VERSION}_x64-setup.exe" | cut -d " " -f 1)
      echo "exe=$exe" >> "$GITHUB_OUTPUT"${uploadOf("files-windows", "files")}
`;

for (const [name, job, text] of [
  ["job_check_is_word_for_word", ({ RELEASE }) => RELEASE.jobs.check, CHECK_JOB],
  ["job_build_linux_is_word_for_word", ({ RELEASE }) => RELEASE.jobs["build-linux"], LINUX_JOB],
  ["job_build_macos_is_word_for_word", ({ RELEASE }) => RELEASE.jobs["build-macos"], MACOS_JOB],
  [
    "job_build_windows_is_word_for_word",
    ({ RELEASE }) => RELEASE.jobs["build-windows"],
    WINDOWS_JOB,
  ],
  ["job_sign_updates_is_word_for_word", ({ RELEASE }) => RELEASE.jobs["sign-updates"], SIGN_JOB],
  ["job_draft_is_word_for_word", ({ RELEASE }) => RELEASE.jobs.draft, DRAFT_JOB],
  ["job_publish_is_word_for_word", ({ PUBLISH }) => PUBLISH.jobs.publish, PUBLISH_JOB],
]) {
  rule(name, (workflows) => assert.deepEqual(job(workflows), parseYaml(text)));
}

// The order of the steps

rule("node_and_the_lock_file_are_checked_first", (workflows) => {
  const fetch = "cd apps/desktop/src-tauri && cargo fetch --locked";
  for (const { where, file, job } of listJobs(workflows)) {
    const scripts = scriptsOf(job);
    const checkout = file === "DESKTOP" ? "actions/checkout@v4" : CHECKOUT;
    assert.equal(job.steps[0].uses, checkout, where);
    assert.equal(scripts[1], "node apps/desktop/release/check-node.mjs", where);

    // `make` and Tauri's command line start cargo too.
    const first = scripts.findIndex((run) => /\bcargo (?!fetch)|\bmake |npm run tauri/.test(run));
    if (first !== -1) {
      assert.ok(scripts.includes(fetch), where);
      assert.ok(scripts.indexOf(fetch) < first, where);
    }
  }
});

rule("missing_secret_stops_the_job_before_anything_is_built", ({ RELEASE }) => {
  for (const [name, steps] of Object.entries(SECRETS)) {
    const job = RELEASE.jobs[name];
    assert.equal(job.steps[2].name, SECRETS_CHECK);
    const words = job.steps[2].run.split(/[\s\\]+/).filter((word) => word !== "");
    const all = Object.values(steps)[0];
    assert.deepEqual(words, ["node", "apps/desktop/release/check-secrets.mjs", ...all], name);
  }
});

rule("steps_with_secrets_build_nothing", ({ RELEASE }) => {
  for (const [name, steps] of Object.entries(SECRETS)) {
    for (const step of Object.keys(steps)) {
      const { run } = stepOf(RELEASE.jobs[name], step);
      assert.doesNotMatch(run, /\bcargo\b|\bmake\b|\bnpm (ci|install)\b|\bbuild\b/, step);
    }
  }
  // The job with the update key never does, with or without the key.
  const job = RELEASE.jobs["sign-updates"];
  assert.doesNotMatch(scriptsOf(job).join("\n"), /\bcargo\b|\bmake\b|\brustup\b|npm run|\bnpx\b/);
  const install = "cd apps/desktop/release/signer && npm ci --ignore-scripts --no-audit --no-fund";
  assert.ok(placeOf(job, install) < placeOf(job, "signer sign --app-version"));
  assert.ok(placeOf(job, "signer sign") < placeOf(job, "apps/desktop/release/verify.mjs"));
});

rule("both_commands_have_the_same_configuration", ({ RELEASE }) => {
  const files = ["tauri.package.conf.json", "tauri.release.conf.json"];
  assert.equal(RELEASE.env.CONFIGS, files.map((name) => `--config src-tauri/${name}`).join(" "));
  for (const [name, target] of [
    ["build-linux", ""],
    ["build-macos", "--target universal-apple-darwin "],
    ["build-windows", ""],
  ]) {
    const job = RELEASE.jobs[name];
    const calls = scriptsOf(job).flatMap((run) => run.match(/npm run .*/g) ?? []);
    assert.deepEqual(calls, [
      `npm run tauri -- build --no-bundle ${target}$CONFIGS`,
      `npm run tauri -- bundle ${target}$CONFIGS`,
    ]);
    assert.ok(placeOf(job, "make desktop-notices") < placeOf(job, "tauri -- build"), name);
  }
});

// Each of these is in a step of its own, in this order.
rule("packages_are_checked_before_they_are_uploaded", ({ RELEASE }) => {
  const marker = "release/find-marker.mjs --expect absent";
  const start = "make desktop-start-test";
  const hashes = '" >> "$GITHUB_OUTPUT"';
  for (const [name, texts] of Object.entries({
    "build-linux": [
      "release/clean-deb.mjs",
      'apt-get install -y "./$BUNDLE',
      marker,
      start,
      'mkdir "$RUNNER_TEMP/files"',
      hashes,
    ],
    "build-macos": [
      "hdiutil attach",
      "codesign --verify --deep --strict",
      "spctl --assess --type execute",
      'xcrun stapler validate "$app"',
      "xcrun notarytool submit",
      "xcrun stapler staple",
      "spctl --assess --type open",
      'xcrun stapler validate "$BUNDLE/dmg/',
      marker,
      start,
      "release/pack-macos.sh",
      hashes,
    ],
    "build-windows": [
      '$file = "$env:BUNDLE/nsis/',
      '_x64-setup.exe" /S',
      '$file = "$env:LOCALAPPDATA/signxline/signxline-desktop.exe"',
      marker,
      start,
      'mkdir "$RUNNER_TEMP/files"',
      hashes,
    ],
  })) {
    const job = RELEASE.jobs[name];
    const places = [placeOf(job, "tauri -- bundle"), ...texts.map((text) => placeOf(job, text))];
    assert.deepEqual(places, [...new Set(places)].sort((a, b) => a - b), name);
    // Nothing between the hashes and the upload.
    assert.equal(places.at(-1), job.steps.length - 2, name);
    assert.equal(job.steps.at(-1).uses, UPLOAD, name);
  }

  // `spctl` says yes to everything where it is switched off.
  for (const run of scriptsOf(RELEASE.jobs["build-macos"]).filter((run) => /spctl --/.test(run))) {
    assert.match(run, /^ *grep -Fxq "source=Notarized Developer ID" "\$RUNNER_TEMP\/spctl\.txt"$/m);
  }
  const windows = RELEASE.jobs["build-windows"].steps.filter(({ shell }) => shell !== undefined);
  assert.equal(windows.length, 2);
  for (const { shell, run } of windows) {
    assert.equal(shell, "pwsh");
    assert.match(run, /^\$signature = Get-AuthenticodeSignature -LiteralPath \$file$/m);
    assert.match(run, /^if \(\$signature\.Status -ne "Valid"\) \{ throw /m);
    assert.match(run, /^if \(\$null -eq \$signature\.TimeStamperCertificate\) \{ throw /m);
  }
});

rule("file_with_the_api_key_is_removed", ({ RELEASE }) => {
  const steps = RELEASE.jobs["build-macos"].steps.filter(({ run = "" }) => run.includes(".p8"));
  assert.deepEqual(
    steps.map(({ name }) => name),
    Object.keys(SECRETS["build-macos"]),
  );
  for (const { run } of steps) {
    const [path, trap, write, unset] = run.split("\n");
    const name = /^(?:export )?(\w+)="\$RUNNER_TEMP\/apple-api-key\.p8"$/.exec(path)?.[1];
    assert.ok(name !== undefined, path);
    // Also after a failure, and before there is a file.
    assert.equal(trap, `trap 'rm -f "$${name}"' EXIT`);
    assert.equal(write, `(umask 077 && printf '%s\\n' "$APPLE_API_KEY_P8" > "$${name}")`);
    assert.equal(unset, "unset APPLE_API_KEY_P8");
  }
});

// What is handed over and drafted

rule("files_are_handed_over_by_name", ({ RELEASE }) => {
  const upload = (name, folder) => [
    {
      name,
      path: `\${{ runner.temp }}/${folder}`,
      "if-no-files-found": "error",
      overwrite: "true",
    },
  ];
  assert.deepEqual(optionsOf(RELEASE, "upload-artifact"), {
    check: [],
    "build-linux": upload("files-linux", "files"),
    "build-macos": upload("files-macos", "files"),
    "build-windows": upload("files-windows", "files"),
    "sign-updates": upload("signatures", "signatures"),
    draft: [],
  });
  // Each into a folder of its own, so that none can replace a file of another one.
  const download = (name, folder) => ({ name, path: `\${{ runner.temp }}/${folder}` });
  const builds = ["linux", "macos", "windows"].map((name) => download(`files-${name}`, name));
  assert.deepEqual(optionsOf(RELEASE, "download-artifact"), {
    check: [],
    "build-linux": [],
    "build-macos": [],
    "build-windows": [],
    "sign-updates": builds,
    draft: [...builds, download("signatures", "signatures")],
  });
});

// The names of release files in a script.
function fileNames(run) {
  const words = run.match(/[\w.${}-]+/g) ?? [];
  const isFile = (word) => /^signxline_/.test(word) || /^(latest\.json|SHA256SUMS)$/.test(word);
  return words.filter(isFile).sort();
}

rule("hashes_go_from_job_to_job", ({ RELEASE }) => {
  const files = releaseFiles("${VERSION}");
  const { jobs } = RELEASE;
  for (const [job, kinds, tool, folder, end] of [
    ["build-linux", ["deb"], "sha256sum", "files", ""],
    ["build-macos", ["app", "dmg"], "shasum -a 256", "files", ""],
    ["build-windows", ["exe"], "sha256sum", "files", ""],
    ["sign-updates", ["app", "exe", "deb"], "sha256sum", "signatures", ".sig"],
  ]) {
    const found = jobs[job].steps.filter(({ id }) => id !== undefined);
    assert.deepEqual(found.map(({ id }) => id), ["hashes"], job);
    const [{ run }] = found;
    const lines = [
      `cd "$RUNNER_TEMP/${folder}"`,
      ...kinds.map((kind) => `${kind}=$(${tool} < "${files[kind]}${end}" | cut -d " " -f 1)`),
      ...kinds.map((kind) => `echo "${kind}=$${kind}" >> "$GITHUB_OUTPUT"`),
    ];
    assert.deepEqual(run.trimEnd().split("\n"), lines, job);
    const outputs = kinds.map((kind) => [kind, `\${{ steps.hashes.outputs.${kind} }}`]);
    assert.deepEqual(jobs[job].outputs, Object.fromEntries(outputs), job);
  }

  // Before anything else happens with the files.
  const check = "release/check-files.mjs";
  assert.ok(placeOf(jobs["sign-updates"], check) < placeOf(jobs["sign-updates"], "signer sign"));
  const order = [check, "release/verify.mjs", "release/manifest.mjs", "gh release create"];
  const places = order.map((text) => placeOf(jobs.draft, text));
  assert.deepEqual(places, places.toSorted((a, b) => a - b));
});

rule("names_are_those_of_the_release", ({ RELEASE }) => {
  const version = "${VERSION}";
  const { dmg, app, exe, deb } = releaseFiles(version);
  const signed = [app, exe, deb].sort();
  const signatures = signed.map((name) => `${name}.sig`);
  const { jobs } = RELEASE;
  assert.deepEqual(fileNames(stepOf(jobs["build-linux"], "Collect the files").run), [deb]);
  assert.deepEqual(fileNames(stepOf(jobs["build-windows"], "Collect the files").run), [exe]);
  const collect = stepOf(jobs["build-macos"], "Make the update file and collect the files");
  assert.deepEqual(fileNames(collect.run), [app, dmg].sort());

  const signer = jobs["sign-updates"];
  const compare = stepOf(signer, "Check that the files are those of the builds");
  assert.deepEqual(fileNames(compare.run), [...signed, dmg].sort());
  assert.deepEqual(fileNames(stepOf(signer, "Sign the update files").run), signed);
  assert.deepEqual(fileNames(stepOf(signer, "Check the signatures").run), signed);
  assert.deepEqual(fileNames(stepOf(signer, "Collect the signatures").run), signatures);

  const again = stepOf(jobs.draft, "Check that the files are those of the jobs before");
  assert.deepEqual(fileNames(again.run), [...signed, dmg, ...signatures].sort());
  assert.deepEqual(fileNames(stepOf(jobs.draft, "Check the signatures").run), signed);
  // Exactly what `publish.mjs` wants to find.
  const { run } = stepOf(jobs.draft, "Make the draft");
  assert.deepEqual(fileNames(run), publishedFiles(version).sort());
});

rule("draft_is_one_and_never_replaces_another", ({ RELEASE }) => {
  const { run } = stepOf(RELEASE.jobs.draft, "Make the draft");
  const calls = run.replaceAll("\\\n", " ").match(/^ *gh .*$/gm);
  assert.equal(calls.length, 2);
  assert.match(calls[0], /^gh api --paginate --jq '\.\[\]\.tag_name' /);
  assert.match(calls[1], /^gh release create "\$GITHUB_REF_NAME" --repo "\$GITHUB_REPOSITORY" /);
  for (const option of ["--draft", "--prerelease", "--verify-tag"]) {
    assert.ok(calls[1].split(/ +/).includes(option), option);
  }
  // Between the two calls.
  assert.match(
    run,
    /gh api[^]*^if grep -Fxq -- "\$GITHUB_REF_NAME" [^]*^ {2}exit 1\nfi\n[^]*gh release create/m,
  );
});

rule("addresses_are_those_that_are_checked_later", ({ RELEASE }) => {
  const { run } = stepOf(RELEASE.jobs.draft, "Make latest.json and the checksums");
  const releases = /^releases=(\S+)$/m.exec(run)?.[1];
  const script = run.replaceAll("$releases", releases);
  assert.ok(script.includes(`--base-url "${downloadUrl("$GITHUB_REF_NAME")}" `), script);
});

rule("tools_have_the_same_versions_everywhere", (workflows) => {
  const { DESKTOP, RELEASE } = workflows;
  const lines = listJobs(workflows).flatMap(({ job }) =>
    scriptsOf(job).flatMap((run) => run.split("\n")),
  );
  const versions = {};
  for (const line of lines.filter((line) => line.includes("cargo install"))) {
    const form = /^cargo install --locked ([\w-]+) --version (\d+\.\d+\.\d+)( --features cli)?$/;
    const match = form.exec(line);
    assert.ok(match !== null, line);
    (versions[match[1]] ??= new Set()).add(match[2]);
  }
  assert.deepEqual(Object.keys(versions).sort(), ["cargo-about", "cargo-deny"]);
  const notices = readFileSync(new URL("notices.mjs", import.meta.url), "utf8");
  const about = /^const ABOUT_VERSION = "(.*)";\r?$/m.exec(notices)?.[1];
  assert.deepEqual([...versions["cargo-about"]], [about]);
  assert.equal(versions["cargo-deny"].size, 1);

  // The `.deb` must run on the oldest system that the spec names, and is tested on it too.
  assert.equal(RELEASE.jobs["build-linux"]["runs-on"], "ubuntu-22.04");
  assert.ok(DESKTOP.jobs.package.strategy.matrix.os.includes("ubuntu-22.04"));
  const packages = new Set(lines.filter((line) => /apt-get install -y lib/.test(line)));
  assert.equal(packages.size, 1, [...packages].join("\n"));
});

// What the rules notice

// The text with another one in its place, which must be there exactly once.
function replace(from, to) {
  return (text) => {
    assert.equal(text.split(from).length, 2, `not exactly once: ${from}`);
    return text.split(from).join(to);
  };
}

function insertBefore(place, added) {
  return replace(place, added + place);
}

function insertAfter(place, added) {
  return replace(place, place + added);
}

// The text without everything from `start` up to `end`.
function cut(start, end) {
  return (text) => {
    assert.equal(text.split(start).length, 2, `not exactly once: ${start}`);
    const from = text.indexOf(start);
    const to = text.indexOf(end, from);
    assert.notEqual(to, -1, end);
    return text.slice(0, from) + text.slice(to);
  };
}

const SIGN_LOOP = "          for file in \\\n";
const SIGN_STEPS = "      - name: Install Tauri's command line\n";
const SIGN_HEAD = "  sign-updates:\n    needs: [check, build-linux, build-macos, build-windows]\n";
const SIGN_LIMIT = `${SIGN_HEAD}    runs-on: ubuntu-22.04\n    timeout-minutes: 60\n`;
const SIGN_OUTPUTS =
  "      exe: ${{ steps.hashes.outputs.exe }}\n      deb: ${{ steps.hashes.outputs.deb }}\n";
const CODESIGN = 'codesign --verify --deep --strict --verbose=2 "$app"\n';
const SIGN_WORDS = "job_sign_updates_is_word_for_word";
const CHECK_WORDS = "job_check_is_word_for_word";
const DRAFT_WORDS = "job_draft_is_word_for_word";
const LINUX_WORDS = "job_build_linux_is_word_for_word";
const MACOS_WORDS = "job_build_macos_is_word_for_word";
const WINDOWS_WORDS = "job_build_windows_is_word_for_word";

// Each with the rule that must notice it. Others may do so too.
const CHANGES = {
  "the update key for all later steps": [
    insertBefore(SIGN_LOOP, '          echo "K=$TAURI_SIGNING_PRIVATE_KEY" >> "$GITHUB_ENV"\n'),
    SIGN_WORDS,
  ],
  "every command in the log": [insertBefore(SIGN_LOOP, "          set -x\n"), SIGN_WORDS],
  "a request with the update key": [
    insertBefore(SIGN_LOOP, '          curl -d "$TAURI_SIGNING_PRIVATE_KEY" https://example.com\n'),
    SIGN_WORDS,
  ],
  "another program beside the update key": [
    insertBefore(SIGN_STEPS, "      - run: npx something\n"),
    SIGN_WORDS,
  ],
  "a variable for a later step": [
    insertBefore(SIGN_STEPS, '      - run: echo "BASH_ENV=x" >> "$GITHUB_ENV"\n'),
    "variables_are_only_the_known_ones",
  ],
  "no check of the configuration": [
    cut(
      "      - name: Check the configuration\n",
      "      - name: Check that the commit is on main\n",
    ),
    CHECK_WORDS,
  ],
  "no check of the commit": [
    cut("      - name: Check that the commit is on main\n", "\n  build-linux:\n"),
    CHECK_WORDS,
  ],
  "a shell that goes on after an error": [
    insertAfter("      - name: Check the signature of the app\n", "        shell: bash {0}\n"),
    "shells_end_a_step_at_the_first_error",
  ],
  "a shell that goes on after an error, for all": [
    replace("    shell: bash\n", "    shell: bash {0}\n"),
    "shells_end_a_step_at_the_first_error",
  ],
  "an ignored error in macOS": [
    replace(CODESIGN, CODESIGN.replace("\n", " || true\n")),
    MACOS_WORDS,
  ],
  "an ignored error in Linux": [
    replace(
      "--expect absent /usr/bin/signxline-desktop\n",
      "--expect absent /usr/bin/signxline-desktop || true\n",
    ),
    "shells_end_a_step_at_the_first_error",
  ],
  "an ignored timestamp": [
    cut("      - name: Check the signature of the installer\n", "      - name: Install the app\n"),
    WINDOWS_WORDS,
  ],
  "a search for the marker in another program": [
    replace("--expect absent /usr/bin/signxline-desktop\n", "--expect absent /bin/true\n"),
    LINUX_WORDS,
  ],
  "another version of Tauri's command line": [
    insertBefore(
      // Only this one has more than one line.
      "      - name: Build the app\n        run: |\n",
      "      - run: cd apps/desktop && npm install @tauri-apps/cli@latest\n",
    ),
    MACOS_WORDS,
  ],
  "a package that is replaced after its test": [
    insertAfter(
      "        run: make desktop-start-test DESKTOP_EXECUTABLE=/usr/bin/signxline-desktop\n",
      '      - run: cp other.deb "$BUNDLE/deb/signxline_${VERSION}_amd64.deb"\n',
    ),
    LINUX_WORDS,
  ],
  // The shell doesn't end at such a command, whatever its exit code is.
  "a check that may fail": [
    replace(
      "          node apps/desktop/release/clean-deb.mjs ",
      "          ! node apps/desktop/release/clean-deb.mjs ",
    ),
    LINUX_WORDS,
  ],
  "another computer for the update key": [
    replace(`${SIGN_HEAD}    runs-on: ubuntu-22.04\n`, `${SIGN_HEAD}    runs-on: self-hosted\n`),
    "jobs_run_only_on_these_computers",
  ],
  "another computer for a build": [
    replace("    runs-on: windows-latest\n", "    runs-on: [self-hosted, windows]\n"),
    "jobs_run_only_on_these_computers",
  ],
  "BASH_ENV for all jobs": [
    insertAfter("  CARGO_TERM_COLOR: always\n", "  BASH_ENV: x\n"),
    "variables_are_only_the_known_ones",
  ],
  "NODE_OPTIONS for a job": [
    insertAfter(`${SIGN_OUTPUTS}    env:\n`, "      NODE_OPTIONS: x\n"),
    "variables_are_only_the_known_ones",
  ],
  "NODE_OPTIONS for a step": [
    insertAfter(SIGN_STEPS, "        env:\n          NODE_OPTIONS: x\n"),
    "variables_are_only_the_known_ones",
  ],
  "files of any job": [
    replace(
      "          name: signatures\n          path: ${{ runner.temp }}/signatures\n      # Again",
      "          pattern: s*\n          path: ${{ runner.temp }}/signatures\n      # Again",
    ),
    "files_are_handed_over_by_name",
  ],
  "a hash of the wrong file": [
    replace('deb=$(sha256sum < "signxline_${VERSION}_amd64.deb" ', "deb=$(echo x "),
    "hashes_go_from_job_to_job",
  ],
  "a draft without the check of the hashes": [
    cut(
      "      - name: Check that the files are those of the jobs before\n",
      "      - name: Check the signatures\n",
    ),
    DRAFT_WORDS,
  ],
  "a release that isn't a draft": [
    replace("            --draft --prerelease ", "            --prerelease "),
    DRAFT_WORDS,
  ],
  "an action that can be moved": [
    replace(
      `      - uses: ${UPLOAD} # v4\n        with:\n          name: signatures\n`,
      "      - uses: actions/upload-artifact@v4\n        with:\n          name: signatures\n",
    ),
    "only_known_actions_are_used",
  ],
  "the update key without its environment": [
    replace(
      `${SIGN_LIMIT}    environment: desktop-update-key\n`,
      SIGN_LIMIT,
    ),
    "rights_and_environments_are_those_of_the_spec",
  ],
};

test("changes_of_the_release_are_noticed", () => {
  assert.deepEqual(problemsOf(TEXTS), []);
  for (const [what, [change, name]] of Object.entries(CHANGES)) {
    assertNoticed(RELEASE_FILE, change, name, what);
  }
});

function assertNoticed(file, change, name, what) {
  const text = change(TEXTS[file]);
  assert.notEqual(text, TEXTS[file], what);
  const problems = problemsOf({ ...TEXTS, [file]: text });
  assert.ok(problems.some((problem) => problem.startsWith(`${name}: `)), `${what}: ${problems}`);
}

test("changes_of_going_live_are_noticed", () => {
  const words = "job_publish_is_word_for_word";
  for (const [what, change, name] of [
    ["the code of the tag", replace("          ref: main\n", ""), words],
    ["another script", replace("release/publish.mjs", "release/other.mjs"), words],
    ["an error that is ignored", replace('"$TAG"\n', '"$TAG" || true\n'), words],
    ["an action that can be moved", replace(`${CHECKOUT} # v4`, "actions/checkout@v4"), words],
    [
      "a comment with another version",
      replace(`${CHECKOUT} # v4`, `${CHECKOUT} # v5`),
      "only_known_actions_are_used",
    ],
    [
      "another computer",
      replace("ubuntu-22.04", "self-hosted"),
      "jobs_run_only_on_these_computers",
    ],
  ]) {
    assertNoticed(PUBLISH_FILE, change, name, what);
  }
});

test("hidden_line_ends_are_noticed", () => {
  // Behind it, YAML could see a key where this test sees a comment.
  for (const end of ["\r", "\u0085", "\u2028"]) {
    for (const [file, comment] of [
      [RELEASE_FILE, "# One run at a time for each tag."],
      [PUBLISH_FILE, "# One run at a time."],
    ]) {
      const change = insertAfter(comment, `${end}env: {}${end}#`);
      assertNoticed(file, change, "reader", JSON.stringify(end));
    }
  }
  // This one is harmless, and only in the older file.
  const section = replace("(spec 7.3)", "(spec \u00a77.3)");
  assertNoticed(PUBLISH_FILE, section, "only_plain_characters_are_used", "a sign");
});

test("changes_of_the_checks_are_noticed", () => {
  const file = "desktop.yml";
  const start = "workflows_start_only_when_they_should";
  const limit = "jobs_have_a_time_limit";
  // Each text is there for pull requests and for pushes, so only the first one is changed.
  const first = (from, to) => (text) => {
    assert.ok(text.includes(from), from);
    return text.replace(from, () => to);
  };
  const all = "      - .github/workflows/**\n";
  assertNoticed(file, first(all, "      - .github/workflows/desktop*.yml\n"), start, "paths");
  assertNoticed(file, first(all, ""), start, "no path");
  assertNoticed(file, first("      - deny.toml\n", ""), start, "no deny.toml");
  assertNoticed(file, first("    timeout-minutes: 60\n", ""), limit, "no time limit");
  assertNoticed(file, first("timeout-minutes: 60", "timeout-minutes: 600"), limit, "a long one");
  assertNoticed(RELEASE_FILE, first("    timeout-minutes: 120\n", ""), limit, "macOS");
});

test("environments_in_other_workflows_are_noticed", () => {
  const name = "no_other_workflow_names_the_environments_or_their_secrets";
  assert.ok(Object.keys(TEXTS).includes("ci.yml"));
  for (const file of Object.keys(TEXTS).filter((file) => file !== RELEASE_FILE)) {
    for (const line of [
      "# environment: desktop-update-key\n",
      "# environment: Desktop-macOS\n",
      "# ${{ secrets.tauri_signing_private_key }}\n",
      "# ${{ secrets['APPLE_CERTIFICATE'] }}\n",
    ]) {
      assertNoticed(file, (text) => text + line, name, `${file}: ${line}`);
    }
  }
  // Also in a new file.
  const texts = { ...TEXTS, "new.yaml": "environment: desktop-windows\n" };
  assert.equal(problemsOf(texts).length, 1);
});
