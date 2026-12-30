// Reads pins.toml.

export const CLIENTS = ["php", "ruby"];
export const LANGUAGES = ["node", "python", "java", "csharp"];

// Only the forms of TOML that the file uses. The values are JSON as well.
function tables(text) {
  const all = {};
  let table = null;
  for (const [index, raw] of text.split("\n").entries()) {
    const line = raw.trim();
    const refuse = (why) => {
      throw new Error(`pins.toml, line ${index + 1}: ${why}`);
    };
    if (line === "" || line.startsWith("#")) {
      continue;
    }
    const head = line.match(/^\[([a-z]+)\]$/);
    if (head) {
      if (Object.hasOwn(all, head[1])) {
        refuse(`a second [${head[1]}]`);
      }
      table = all[head[1]] = {};
      continue;
    }
    const pair = line.match(/^([a-z]+) = (["[].*)$/);
    if (!pair || !table || Object.hasOwn(table, pair[1])) {
      refuse("not a table, or a name with a text or a list of texts");
    }
    try {
      table[pair[1]] = JSON.parse(pair[2]);
    } catch {
      refuse("the value can't be read");
    }
  }
  return all;
}

// The tests of DocuSign's suite that must run, per scenario. Each is written as
// "<scenario> <name>"; only scenarios 1, 2 and 10 have a suite.
function pinnedTests(entries, need) {
  const tests = {};
  for (const entry of entries) {
    const [, scenario, name] = (typeof entry === "string" && entry.match(/^(1|2|10) (\S.*)$/)) || [];
    need(name && !tests[scenario]?.includes(name));
    (tests[scenario] ??= []).push(name);
  }
  return tests;
}

// The clients have an SDK pin but no example source.
export function parsePins(text) {
  const { images = {}, ...languages } = tables(text);
  const need = (ok, table, name) => {
    if (!ok) {
      throw new Error(`pins.toml: [${table}] ${name} is missing or wrong`);
    }
  };
  const matches = (value, pattern) => typeof value === "string" && pattern.test(value);
  const sources = {};
  for (const language of LANGUAGES) {
    need(languages[language], language, "itself");
    const { repository, commit, sdk, added, tests = [] } = languages[language];
    // The examples are fetched from there and from nowhere else.
    need(matches(repository, /^https:\/\/github\.com\/docusign\/[a-z-]+$/), language, "repository");
    need(matches(commit, /^[0-9a-f]{40}$/), language, "commit");
    need(matches(sdk, /^\S+ \S+$/), language, "sdk");
    const relative = (path) => matches(path, /^[^/]/) && !path.split("/").includes("..");
    need(Array.isArray(added) && added.every(relative), language, "added");
    need(Array.isArray(tests), language, "tests");
    const pinned = pinnedTests(tests, (ok) => need(ok, language, "tests"));
    sources[language] = { repository, commit, sdk, added, tests: pinned };
  }
  for (const name of ["gotenberg", "node", "zeroauthy"]) {
    need(matches(images[name], /@sha256:[0-9a-f]{64}$/), "images", name);
  }
  const clients = {};
  for (const language of CLIENTS) {
    const sdk = languages[language]?.sdk;
    const name = language === "php" ? "docusign/esign-client" : "docusign_esign";
    need(matches(sdk, /^\S+ \d+\.\d+\.\d+$/) && sdk.startsWith(name + " "), language, "sdk");
    clients[language] = { sdk };
  }
  return { sources, images, clients };
}
