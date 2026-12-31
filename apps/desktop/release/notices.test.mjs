import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  chmodSync,
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  truncateSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";

import {
  checkText,
  COPIED_TEXTS,
  ENGINE_ADDITIONS,
  LEFT_OUT,
  makeNotices,
  NOT_BUILT,
  npmPackages,
  OWN_ENGINE,
  readPageModules,
  readRustVersion,
  readStandardLibrary,
  readText,
  rustPackages,
} from "./notices.mjs";

const RELEASE = fileURLToPath(new URL(".", import.meta.url));
const APP = fileURLToPath(new URL("../", import.meta.url));

// The start of what cargo-about fills in where it finds no file.
const TEMPLATE = "MIT License\n\nCopyright (c) <year> <copyright holders>\n";

// Made-up texts with what the script knows the two licences by. The lines are broken
// elsewhere than in the standard texts, as in many real files.
const MIT = "Copyright 2020 M\n\nPermission is hereby\ngranted, free of charge, to all";
const BSD = "Copyright 2020 B\n\nRedistribution and use in source\nand binary forms";

// A new folder with these files.
function folder(t, files = {}) {
  const dir = mkdtempSync(join(tmpdir(), "notices-test-"));
  t.after(() => rmSync(dir, { recursive: true }));
  for (const [name, content] of Object.entries(files)) {
    mkdirSync(dirname(join(dir, name)), { recursive: true });
    writeFileSync(join(dir, name), content);
  }
  return dir;
}

const CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index";

// A crate in the JSON of cargo-about, with the folder that its files are in.
function crate(dir, name, { version = "1.0.0", license = "MIT" } = {}) {
  const source = name === "signxline-desktop" ? null : CRATES_IO;
  const manifest = join(dir, "Cargo.toml");
  return { license, package: { name, version, license, source, manifest_path: manifest } };
}

// A text in the JSON of cargo-about. Without a source it is a standard text.
function licence(text, crates, { id = "MIT", source = "/home/someone/.cargo/LICENSE" } = {}) {
  const users = crates.map(({ package: user }) => ({ crate: user, path: null }));
  return { id, name: id, text, source_path: source, used_by: users };
}

function about(crates, licenses) {
  return { crates, licenses, overview: [] };
}

// Without a table, there is an empty folder for it.
function rust(t, json, { table = [], texts = {}, leftOut } = {}) {
  const problems = [];
  const packages = rustPackages(problems, json, { table, folder: folder(t, texts), leftOut });
  return { packages, problems };
}

function npm(modules, root) {
  const problems = [];
  const packages = npmPackages(problems, modules, root);
  return { packages, problems };
}

// The files of one npm package.
function npmFiles(name, { licence: license = "MIT", files = { LICENSE: `Text of ${name}` } } = {}) {
  const all = {
    "package.json": JSON.stringify({ name, version: "1.0.0", license }),
    "index.js": "export {};\n",
    ...files,
  };
  return Object.fromEntries(
    Object.entries(all).map(([file, content]) => [`node_modules/${name}/${file}`, content]),
  );
}

// The lines that aren't empty or a comment.
function settings(text) {
  return text.split(/\r?\n/).filter((line) => !/^\s*(#|$)/.test(line));
}

// The lines of a list, with its first and last one.
function list(lines, name) {
  const start = lines.indexOf(`${name} = [`);
  assert.notEqual(start, -1, name);
  return lines.slice(start, lines.indexOf("]", start) + 1);
}

test("about_lists_are_those_of_deny", () => {
  const read = (name) => settings(readFileSync(join(APP, "src-tauri", name), "utf8"));
  const deny = read("deny.toml");
  const allow = list(deny, "allow");
  const targets = list(deny, "targets");
  assert.ok(allow.length > 2);
  assert.equal(targets.length, 4 + 2);
  assert.deepEqual(read("about.toml"), [
    "accepted = [",
    ...allow.slice(1),
    ...targets,
    "ignore-build-dependencies = true",
    "ignore-dev-dependencies = true",
  ]);
});

test("page_packages_are_listed", () => {
  const modules = readPageModules(join(APP, "src-tauri", "gen"));
  const { packages, problems } = npm(modules, APP);
  assert.deepEqual(problems, []);
  const names = packages.map(({ name }) => name);
  for (const name of ["vue", "@vue/runtime-dom", "@tauri-apps/api"]) {
    assert.ok(names.includes(name), name);
  }
  for (const name of ["vitest", "vite", "typescript", "@tauri-apps/cli"]) {
    assert.ok(!names.includes(name), name);
  }
  assert.equal(new Set(names).size, names.length);
  assert.ok(packages.every(({ isNpm }) => isNpm === true));

  // A copy of `tslib` is in there, and its licence is only in a comment.
  const { version, licence: id, texts } = packages.find(({ name }) => name === "@tauri-apps/api");
  const tslib = texts.filter((text) => text.includes("Copyright (c) Microsoft Corporation."));
  assert.equal(tslib.length, 1);
  assert.match(tslib[0], /Permission to use, copy, modify, and\/or distribute/);
  assert.ok(texts.some((text) => text.includes("Tauri Apps Contributors")));
  const { dependencies } = JSON.parse(readFileSync(join(APP, "package.json"), "utf8"));
  assert.equal(version, dependencies["@tauri-apps/api"]);
  assert.equal(id, "Apache-2.0 OR MIT");
});

test("missing_text_is_an_error", (t) => {
  const bare = crate(folder(t), "a", { version: "1.2.3" });
  const good = crate(folder(t), "b");
  const message = "a 1.2.3: there is no licence text";

  // Not in the list of texts at all.
  const none = rust(t, about([bare, good], [licence("Text", [good])]));
  assert.deepEqual(none.problems, [message]);
  assert.deepEqual(none.packages.map(({ name }) => name), ["b"]);

  // Only as a template, also beside another text.
  const template = licence(TEMPLATE, [bare], { source: null });
  assert.deepEqual(rust(t, about([bare], [template])).problems, [message]);
  const both = about([bare], [template, licence("Text", [bare], { id: "Zlib" })]);
  assert.deepEqual(rust(t, both).problems, ["a 1.2.3: there is no text of MIT"]);

  // A folder isn't a text, and neither is a file in it.
  const inFolder = crate(folder(t, { "LICENSE/MIT": "Text" }), "a", { version: "1.2.3" });
  const folderOnly = about([inFolder], [licence(TEMPLATE, [inFolder], { source: null })]);
  assert.deepEqual(rust(t, folderOnly).problems, [message]);

  // A notice alone isn't a licence.
  const noticeOnly = crate(folder(t, { NOTICE: "Text" }), "a", { version: "1.2.3" });
  assert.deepEqual(rust(t, about([noticeOnly], [])).problems, [message]);

  const root = folder(t, npmFiles("a", { files: { NOTICE: "Text" } }));
  assert.deepEqual(npm(["node_modules/a/index.js"], root).problems, [
    "node_modules/a: there is no licence file",
  ]);
});

test("texts_of_crates_are_found", (t) => {
  const first = crate(folder(t), "a", { license: "MIT OR Zlib" });
  const second = crate(folder(t), "b");
  const { packages, problems } = rust(
    t,
    about(
      [first, second],
      [
        licence("\nOne\r\ntext \n", [first, second]),
        licence("Another", [second]),
        // The same again, for another licence.
        licence("Another", [second], { id: "Zlib" }),
      ],
    ),
  );
  assert.deepEqual(problems, []);
  assert.deepEqual(packages, [
    { name: "a", version: "1.0.0", licence: "MIT OR Zlib", texts: ["One\ntext"] },
    { name: "b", version: "1.0.0", licence: "MIT", texts: ["One\ntext", "Another"] },
  ]);
});

test("versions_of_a_crate_are_kept_apart", (t) => {
  const old = crate(folder(t), "a", { version: "1.0.0" });
  const current = crate(folder(t), "a", { version: "2.0.0" });
  const json = about([old, current], [licence("Old", [old]), licence("New", [current])]);
  const { packages, problems } = rust(t, json);
  assert.deepEqual(problems, []);
  assert.deepEqual(
    packages.map(({ version, texts }) => [version, texts]),
    [
      ["1.0.0", ["Old"]],
      ["2.0.0", ["New"]],
    ],
  );
  // One of them alone is missed too.
  const { problems: missing } = rust(t, about([old, current], [licence("Old", [old])]));
  assert.deepEqual(missing, ["a 2.0.0: there is no licence text"]);
});

test("standard_text_is_kept_for_apache_only", (t) => {
  const apache = crate(folder(t, { LICENSE: "Not read" }), "a", { license: "Apache-2.0" });
  const text = "Apache License\n\nCopyright [yyyy] [name of copyright owner]";
  const standard = licence(text, [apache], { id: "Apache-2.0", source: null });
  const kept = rust(t, about([apache], [standard]));
  assert.deepEqual(kept.problems, []);
  assert.deepEqual(kept.packages[0].texts, [text]);

  const files = {
    "LICENSE-MIT": MIT,
    "licence.txt": BSD,
    COPYING: "Three",
    "README.md": "Not a licence",
    "src/LICENSE": "Not in the folder itself",
  };
  const own = crate(folder(t, files), "b");
  for (const id of ["MIT", "BSD-3-Clause"]) {
    const replaced = rust(t, about([own], [licence(TEMPLATE, [own], { id, source: null })]));
    assert.deepEqual(replaced.problems, []);
    assert.deepEqual(
      replaced.packages[0].texts.toSorted(),
      [MIT, BSD, "Three", "Not in the folder itself"].sort(),
    );
  }
});

test("template_is_replaced_by_the_right_licence_only", (t) => {
  const apache = { "LICENSE-APACHE": "Apache License" };
  // The licences of a crate, the one that is only a template, and the crate's files.
  // With `false`, they don't have its text.
  for (const [license, id, files, isFound] of [
    ["MIT", "MIT", { LICENSE: MIT }, true],
    ["MIT", "MIT", { LICENSE: "Own" }, false],
    ["MIT", "MIT", { LICENSE: BSD }, false],
    ["BSD-3-Clause", "BSD-3-Clause", { LICENSE: BSD }, true],
    ["BSD-3-Clause", "BSD-3-Clause", { LICENSE: MIT }, false],

    // Both are needed.
    ["Apache-2.0 AND MIT", "MIT", apache, false],
    ["Apache-2.0 AND MIT", "MIT", { ...apache, "LICENSE-MIT": MIT }, true],
    ["BSD-3-Clause AND MIT", "MIT", { LICENSE: BSD }, false],
    ["(BSD-3-Clause OR MIT) AND Zlib", "MIT", { LICENSE: BSD }, false],

    // One is enough. brotli-decompressor is like the first one.
    ["BSD-3-Clause OR MIT", "MIT", { LICENSE: BSD }, true],
    ["MIT OR BSD-3-Clause", "BSD-3-Clause", { LICENSE: MIT }, true],
    ["BSD-3-Clause OR MIT", "MIT", { LICENSE: "Own" }, false],

    // Nothing is known about this licence, so no text can be the right one.
    ["ISC", "ISC", { LICENSE: "ISC License\n\nPermission to use, copy, modify" }, false],
  ]) {
    const a = crate(folder(t, files), "a", { license });
    const json = about([a], [licence(TEMPLATE, [a], { id, source: null })]);
    const { packages, problems } = rust(t, json);
    const what = `${license}: ${Object.keys(files)}`;
    assert.deepEqual(problems, isFound ? [] : [`a 1.0.0: there is no text of ${id}`], what);
    assert.deepEqual(
      packages.map(({ texts }) => texts.toSorted()),
      isFound ? [Object.values(files).sort()] : [],
      what,
    );
  }

  // Each template is replaced.
  const two = crate(folder(t, { LICENSE: MIT }), "a", { license: "MIT AND BSD-3-Clause" });
  const templates = ["MIT", "BSD-3-Clause"].map((id) =>
    licence(TEMPLATE, [two], { id, source: null }),
  );
  assert.deepEqual(rust(t, about([two], templates)).problems, [
    "a 1.0.0: there is no text of BSD-3-Clause",
  ]);
});

test("spdx_file_is_not_a_licence_text", (t) => {
  // Even if it had the text. It really only names the licence.
  const a = crate(folder(t, { "LICENSE.spdx": MIT }), "a");
  const json = about([a], [licence(TEMPLATE, [a], { source: null })]);
  assert.deepEqual(rust(t, json).problems, ["a 1.0.0: there is no licence text"]);

  const table = [{ crates: ["a"], file: "a.txt" }];
  const text = `Copied ${MIT}`;
  const copied = rust(t, json, { table, texts: { "a.txt": text } });
  assert.deepEqual(copied.problems, []);
  assert.deepEqual(copied.packages[0].texts, [text]);
});

test("copied_texts_are_used", (t) => {
  const table = [{ crates: ["a", "a-sys"], file: "a.txt" }];
  const texts = { "a.txt": `${MIT}\r\n` };
  const crates = ["a", "a-sys"].map((name) => crate(folder(t), name));
  const json = about(crates, [licence(TEMPLATE, crates, { source: null })]);
  const { packages, problems } = rust(t, json, { table, texts });
  assert.deepEqual(problems, []);
  assert.deepEqual(packages.map((entry) => entry.texts), [[MIT], [MIT]]);

  // It must be that of the right licence too.
  const { problems: wrong } = rust(t, json, { table, texts: { "a.txt": BSD } });
  assert.deepEqual(wrong, [
    "a 1.0.0: there is no text of MIT",
    "a-sys 1.0.0: there is no text of MIT",
  ]);

  // The file must be there.
  const { problems: missing } = rust(t, json, { table });
  assert.equal(missing.length, 2);
  assert.ok(missing[0].startsWith("a 1.0.0: a.txt: ENOENT"), missing[0]);
  assert.ok(missing[1].startsWith("a-sys 1.0.0: a.txt: ENOENT"), missing[1]);
});

test("stale_copied_texts_are_found", (t) => {
  const a = crate(folder(t), "a");
  const template = (user) => about([user], [licence(TEMPLATE, [user], { source: null })]);
  const table = [{ crates: ["a"], file: "a.txt" }];
  const texts = { "a.txt": MIT };

  const more = rust(t, template(a), { table, texts: { ...texts, "b.txt": MIT } });
  assert.deepEqual(more.problems, ["licence-texts/b.txt: the table doesn't name it"]);

  // The crate isn't there any more.
  const gone = rust(t, template(a), {
    table: [{ crates: ["a", "b"], file: "a.txt" }],
    texts,
  });
  const unused = (name) => [
    `licence-texts/a.txt: the table names it for ${name}, which doesn't need it`,
  ];
  assert.deepEqual(gone.problems, unused("b"));

  // It has a file now, or cargo-about finds its text.
  const withFile = crate(folder(t, { LICENSE: `Own ${MIT}` }), "a");
  const own = rust(t, template(withFile), { table, texts });
  assert.deepEqual(own.problems, unused("a"));
  assert.deepEqual(own.packages[0].texts, [`Own ${MIT}`]);
  const found = rust(t, about([a], [licence("Found", [a])]), { table, texts });
  assert.deepEqual(found.problems, unused("a"));

  // An addition is needed as long as the crate is there.
  const addition = [{ crates: ["a", "b"], file: "a.txt", isAddition: true }];
  const added = rust(t, about([a], [licence("Found", [a])]), { table: addition, texts });
  assert.deepEqual(added.problems, unused("b"));
});

test("additions_come_beside_the_own_text", (t) => {
  const a = crate(folder(t), "a");
  const found = about([a], [licence("Found", [a])]);
  const template = about([a], [licence(TEMPLATE, [a], { source: null })]);
  const addition = { crates: ["a"], file: "b.txt", isAddition: true };

  const beside = rust(t, found, { table: [addition], texts: { "b.txt": "Added\r\n" } });
  assert.deepEqual(beside.problems, []);
  assert.deepEqual(beside.packages[0].texts, ["Found", "Added"]);

  // Like webview2-com-sys, which is in a normal row too.
  const both = rust(t, template, {
    table: [{ crates: ["a"], file: "a.txt" }, addition],
    texts: { "a.txt": MIT, "b.txt": "Added" },
  });
  assert.deepEqual(both.problems, []);
  assert.deepEqual(both.packages[0].texts, [MIT, "Added"]);

  // It is somebody else's, so it can't be the licence of the crate itself.
  const alone = rust(t, template, { table: [addition], texts: { "b.txt": MIT } });
  assert.equal(alone.problems[0], "a 1.0.0: there is no licence text");
  assert.deepEqual(alone.packages, []);

  const { problems: missing } = rust(t, found, { table: [addition] });
  assert.equal(missing.length, 1);
  assert.ok(missing[0].startsWith("a 1.0.0: b.txt: ENOENT"), missing[0]);
});

test("real_table_names_the_real_files", () => {
  const files = COPIED_TEXTS.map(({ file }) => file);
  assert.deepEqual(files.toSorted(), readdirSync(join(RELEASE, "licence-texts")).sort());
  // Both kinds of address always show the same text.
  const sources = [
    /^https:\/\/github\.com\/[\w-]+\/[\w-]+\/blob\/[0-9a-f]{40}\/LICENSE(\.md)?$/,
    /^https:\/\/www\.nuget\.org\/packages\/[\w.]+\/\d+(\.\d+)+\/License$/,
  ];
  for (const { source } of COPIED_TEXTS) {
    assert.ok(sources.some((pattern) => pattern.test(source)), source);
  }
  // A crate can be in a normal row and in an addition, but in no kind twice.
  const additions = COPIED_TEXTS.filter(({ isAddition }) => isAddition === true);
  const normal = COPIED_TEXTS.filter(({ isAddition }) => isAddition === undefined);
  assert.equal(additions.length + normal.length, COPIED_TEXTS.length);
  for (const rows of [additions, normal]) {
    const crates = rows.flatMap((row) => row.crates);
    assert.equal(new Set(crates).size, crates.length);
  }
  assert.deepEqual(additions.flatMap((row) => row.crates), ["webview2-com-sys"]);
});

// The entries of a crate in the real lock file.
function locked(name) {
  const lock = readFileSync(join(APP, "src-tauri", "Cargo.lock"), "utf8").replaceAll("\r\n", "\n");
  return lock.split("\n[[package]]\n").filter((text) => text.startsWith(`name = "${name}"\n`));
}

test("added_text_is_for_the_version_that_is_used", () => {
  // Another version can have another WebView2 SDK. Then look at its licence again, and
  // change the address in the table and this number.
  const packages = locked("webview2-com-sys");
  assert.equal(packages.length, 1);
  assert.match(packages[0], /^version = "0\.39\.1"$/m);
});

test("texts_for_code_of_others_are_added", (t) => {
  const names = ["LICENSE-THIRD-PARTY", "THIRD_PARTY", "THIRDPARTYNOTICES", "src/third-party.txt"];
  for (const name of names) {
    const a = crate(folder(t, { [name]: "Of others" }), "a");
    const { packages, problems } = rust(t, about([a], [licence("Text", [a])]));
    assert.deepEqual(problems, []);
    assert.deepEqual(packages[0].texts, ["Text", "Of others"], name);

    // It isn't the licence of the crate itself.
    const alone = crate(folder(t, { [name]: MIT }), "a");
    const template = licence(TEMPLATE, [alone], { source: null });
    const missing = ["a 1.0.0: there is no licence text"];
    assert.deepEqual(rust(t, about([alone], [template])).problems, missing, name);
  }
});

test("only_the_text_that_was_read_is_left_out", (t) => {
  const sha256 = createHash("sha256").update("Of others").digest("hex");
  const leftOut = [{ crate: "a", file: "THIRD_PARTY", sha256 }];
  const find = (name, text) => {
    const user = crate(folder(t, { THIRD_PARTY: text }), name);
    const found = rust(t, about([user], [licence("Text", [user])]), { leftOut });
    return [found.packages[0].texts, found.problems];
  };
  const again = ["a: THIRD_PARTY isn't the text that was left out; read it again"];
  assert.deepEqual(find("a", "Of others\r\n"), [["Text"], []]);
  assert.deepEqual(find("a", "Of somebody else"), [["Text", "Of somebody else"], again]);
  // Another crate with the same text.
  assert.deepEqual(find("b", "Of others"), [["Text", "Of others"], again]);
  for (const row of LEFT_OUT) {
    assert.equal(locked(row.crate).length, 1);
    assert.match(row.sha256, /^[0-9a-f]{64}$/);
  }
});

test("crate_from_another_place_is_an_error", (t) => {
  const a = crate(folder(t), "a");
  for (const source of [null, undefined, "git+https://github.com/a/a#1", `${CRATES_IO}x`]) {
    a.package.source = source;
    const { problems } = rust(t, about([a], [licence("Text", [a])]));
    assert.deepEqual(problems, ["a 1.0.0: it isn't from crates.io"]);
  }
});

// The texts of a made-up repository that the engine's crates get.
const OUR_LICENCE = "Apache License\n\nOf signxline";
const OUR_NOTICE = "signxline\nCopyright 2026 The signxline authors";
const OUR_OFL = "SIL Open Font License of the fonts";
const ENGINE_FOLDER = "apps/desktop/release/engine-texts";

// A made-up repository with the folders of some crates and of the app.
function repository(t, files = {}) {
  return folder(t, {
    LICENSE: OUR_LICENCE,
    NOTICE: OUR_NOTICE,
    "crates/signxline-fonts/Cargo.toml": "",
    "crates/signxline-pdf/Cargo.toml": "",
    "crates/signxline-store/Cargo.toml": "",
    "apps/desktop/src-tauri/Cargo.toml": "",
    "apps/desktop/x/Cargo.toml": "",
    [`${ENGINE_FOLDER}/OFL-1.1.txt`]: OUR_OFL,
    ...files,
  });
}

// A crate by path, as cargo-about lists one: without a source.
function pathCrate(manifest, name, { license = "Apache-2.0", source = null } = {}) {
  return { license, package: { name, version: "1.0.0", license, source, manifest_path: manifest } };
}

// Like `rust`, with the repository as that of the engine, or without one.
function engineRust(t, repo, json, { withEngine = true } = {}) {
  const problems = [];
  const engine = { repository: repo, folder: join(repo, ENGINE_FOLDER) };
  const packages = rustPackages(problems, json, {
    table: [],
    folder: folder(t),
    ...(withEngine ? { engine } : {}),
  });
  return { packages, problems };
}

test("engine_crate_by_path_gets_licence_and_notice", (t) => {
  const repo = repository(t);
  const pdf = pathCrate(join(repo, "crates/signxline-pdf/Cargo.toml"), "signxline-pdf");
  const json = about([pdf], [licence("Text", [pdf], { id: "Apache-2.0" })]);
  const { packages, problems } = engineRust(t, repo, json);
  assert.deepEqual(problems, []);
  assert.deepEqual(packages, [
    {
      name: "signxline-pdf",
      version: "1.0.0",
      licence: "Apache-2.0",
      texts: ["Text", OUR_LICENCE, OUR_NOTICE],
    },
  ]);

  // They are checked like any other text, and must be there.
  const template = repository(t, { NOTICE: "Copyright <year> A" });
  const atTemplate = pathCrate(join(template, "crates/signxline-pdf/Cargo.toml"), "signxline-pdf");
  const withTemplate = about([atTemplate], [licence("Text", [atTemplate])]);
  assert.deepEqual(engineRust(t, template, withTemplate).problems, [
    "signxline-pdf 1.0.0: a licence text has the placeholder <year>",
  ]);
  const bare = repository(t);
  rmSync(join(bare, "NOTICE"));
  const atBare = pathCrate(join(bare, "crates/signxline-pdf/Cargo.toml"), "signxline-pdf");
  const { problems: missing } = engineRust(t, bare, about([atBare], [licence("Text", [atBare])]));
  assert.equal(missing.length, 1);
  assert.ok(missing[0].startsWith("signxline-pdf 1.0.0: NOTICE: ENOENT"), missing[0]);
});

test("engine_fonts_get_the_ofl_text", (t) => {
  const repo = repository(t);
  const fonts = pathCrate(join(repo, "crates/signxline-fonts/Cargo.toml"), "signxline-fonts");
  const json = about([fonts], [licence("Text", [fonts], { id: "Apache-2.0" })]);
  const { packages, problems } = engineRust(t, repo, json);
  assert.deepEqual(problems, []);
  assert.deepEqual(packages[0].texts, ["Text", OUR_LICENCE, OUR_NOTICE, OUR_OFL]);
});

test("other_path_crates_are_refused_by_name", (t) => {
  const repo = repository(t);
  const elsewhere = folder(t, { "Cargo.toml": "" });
  const pdf = join(repo, "crates/signxline-pdf/Cargo.toml");
  const noSource = pathCrate(pdf, "signxline-pdf");
  noSource.package.source = undefined;
  for (const [what, user, options] of [
    ["unlisted", pathCrate(join(repo, "crates/signxline-store/Cargo.toml"), "signxline-store")],
    ["outside", pathCrate(join(elsewhere, "Cargo.toml"), "signxline-pdf")],
    ["in the app", pathCrate(join(repo, "apps/desktop/x/Cargo.toml"), "signxline-pdf")],
    ["the app", pathCrate(join(repo, "apps/desktop/src-tauri/Cargo.toml"), "signxline-pdf")],
    ["git", pathCrate(pdf, "signxline-pdf", { source: "git+https://github.com/a/a#1" })],
    ["registry", pathCrate(pdf, "signxline-pdf", { source: `${CRATES_IO}x` })],
    ["no source", noSource],
    ["MIT", pathCrate(pdf, "signxline-pdf", { license: "MIT" })],
    ["no engine", pathCrate(pdf, "signxline-pdf"), { withEngine: false }],
  ]) {
    const text = user.license === "MIT" ? MIT : "Text";
    const { packages, problems } = engineRust(t, repo, about([user], [licence(text, [user])]), options);
    assert.deepEqual(problems, [`${user.package.name} 1.0.0: it isn't from crates.io`], what);
    // Without the texts of the repository.
    assert.deepEqual(packages[0].texts, [text], what);
  }
});

test("real_engine_texts_are_named", () => {
  assert.deepEqual(OWN_ENGINE, [
    "signxline-core",
    "signxline-fonts",
    "signxline-pdf",
    "signxline-seal",
  ]);
  const texts = join(RELEASE, "engine-texts");
  const files = [...ENGINE_ADDITIONS.values()].flat();
  assert.deepEqual(files.toSorted(), readdirSync(texts).sort());
  for (const name of ENGINE_ADDITIONS.keys()) {
    assert.ok(OWN_ENGINE.includes(name), name);
  }
  const ofl = readText(texts, "OFL-1.1.txt");
  checkText(ofl);
  for (const part of ["SIL OPEN FONT LICENSE Version 1.1", "Pacifico", "Sacramento"]) {
    assert.ok(ofl.includes(part), part);
  }
  // That font is under Apache-2.0, whose text is the repository's LICENSE.
  assert.ok(!ofl.includes("Yellowtail"));
  // It begins with the licence of signxline-fonts, word for word. Lines of spaces only
  // count as empty.
  const blank = (text) => text.replace(/^[ \t]+$/gm, "");
  const fonts = readText(join(APP, "../../crates/signxline-fonts/fonts"), "LICENSE");
  assert.ok(blank(ofl).startsWith(`${blank(fonts)}\n\n`));
});

test("unnamed_engine_text_is_a_problem", (t) => {
  const repo = repository(t, { [`${ENGINE_FOLDER}/x.txt`]: "Other" });
  const pdf = pathCrate(join(repo, "crates/signxline-pdf/Cargo.toml"), "signxline-pdf");
  const { problems } = engineRust(t, repo, about([pdf], [licence("Text", [pdf])]));
  assert.deepEqual(problems, ["engine-texts/x.txt: the table doesn't name it"]);
});

test("folder_that_is_not_built_is_really_not_built", () => {
  assert.deepEqual([...NOT_BUILT], [["libdbus-sys", ["vendor"]]]);
  const packages = locked("libdbus-sys");
  assert.equal(packages.length, 1);
  // The feature `vendored` would build the copy of D-Bus, and needs `cc` for that.
  const dependencies = /^dependencies = \[\n([^\]]*)\]$/m.exec(packages[0])?.[1];
  assert.equal(dependencies, ' "pkg-config",\n');
});

test("notice_files_are_added", (t) => {
  const files = { NOTICE: "A notice", "COPYRIGHT.txt": "Names", "other.txt": "Other" };
  const a = crate(folder(t, files), "a");
  const { packages, problems } = rust(t, about([a], [licence("Text", [a])]));
  assert.deepEqual(problems, []);
  assert.deepEqual(packages[0].texts.toSorted(), ["A notice", "Names", "Text"]);

  const root = folder(t, npmFiles("a", { files: { LICENCE: "Text", ...files } }));
  const page = npm(["node_modules/a/index.js"], root);
  assert.deepEqual(page.problems, []);
  assert.deepEqual(page.packages[0].texts.toSorted(), ["A notice", "Names", "Text"]);
});

test("files_in_subfolders_of_crates_are_added", (t) => {
  const files = {
    LICENSE: "Not read, because cargo-about found the text",
    "src/LICENSE": "One",
    "src/deep/er/licence-zlib.txt": "Two",
    "src/COPYING": "Three",
    "src/NOTICE": "Four",
    "src/Copyright.txt": "Five",
    // The top level has these names for what isn't in a library.
    "src/tests/LICENSE": "Six",
    "vendor/LICENSE": "Seven",

    "src/LICENSE.spdx": "Only a name",
    "NOTICE.spdx": "Only a name",
    "src/copying.rs": "fn copying() {}",
    "src/copyright.rs": "fn copyright() {}",
    "src/README.md": "Copyright 2020 A",
    "benches/LICENSE": "Not built",
    "examples/NOTICE": "Not built",
    "tests/deep/COPYING": "Not built",
  };
  const added = ["One", "Two", "Three", "Four", "Five", "Six"];
  for (const [name, expected] of [
    ["a", ["Text", ...added, "Seven"]],
    // Of this one, the folder `vendor` isn't built.
    ["libdbus-sys", ["Text", ...added]],
  ]) {
    const user = crate(folder(t, files), name);
    const { packages, problems } = rust(t, about([user], [licence("Text", [user])]));
    assert.deepEqual(problems, []);
    assert.deepEqual(packages[0].texts.toSorted(), expected.sort());
  }
});

test("text_that_is_not_whole_is_an_error", (t) => {
  const placeholder = (name) => `a licence text has the placeholder ${name}`;
  for (const [text, reason] of [
    ["", "a licence text is empty"],
    [" \r\n\t\n", "a licence text is empty"],
    ["Copyright <year> A", placeholder("<year>")],
    ["Copyright 2026 <copyright holders>", placeholder("<copyright holders>")],
    ["Copyright 2026 <COPYRIGHT HOLDER>", placeholder("<COPYRIGHT HOLDER>")],
    ["Copyright (c) 2026 <owner>.", placeholder("<owner>")],
    ["Copyright (c) [year] A", placeholder("[year]")],
    ["Copyright (c) [YEAR] A", placeholder("[YEAR]")],
    ["Copyright (c) 2026 [fullname]", placeholder("[fullname]")],
    ["Copyright (c) 2026 [FullName]", placeholder("[FullName]")],
  ]) {
    const a = crate(folder(t), "a");
    const found = rust(t, about([a], [licence(text, [a])]));
    assert.deepEqual(found.problems, [`a 1.0.0: ${reason}`]);
    assert.deepEqual(found.packages, []);

    // The other file has the licence, so that only this text is wrong.
    const own = crate(folder(t, { LICENSE: text, "LICENSE-MIT": MIT }), "a");
    const replaced = rust(t, about([own], [licence(TEMPLATE, [own], { source: null })]));
    assert.deepEqual(replaced.problems, [`a 1.0.0: ${reason}`]);

    const single = crate(folder(t, { LICENSE: text }), "a");
    const alone = rust(t, about([single], [licence(TEMPLATE, [single], { source: null })]));
    assert.deepEqual(alone.problems, ["a 1.0.0: there is no text of MIT"]);

    for (const name of ["NOTICE", "src/NOTICE", "src/LICENSE"]) {
      const noticed = crate(folder(t, { [name]: text }), "a");
      const notice = rust(t, about([noticed], [licence("Text", [noticed])]));
      assert.deepEqual(notice.problems, [`a 1.0.0: ${reason}`], name);
    }

    const table = [{ crates: ["a"], file: "a.txt", isAddition: true }];
    const texts = { "a.txt": text };
    const added = rust(t, about([a], [licence("Text", [a])]), { table, texts });
    assert.deepEqual(added.problems, [`a 1.0.0: ${reason}`]);

    const root = folder(t, npmFiles("a", { files: { LICENSE: text } }));
    const page = npm(["node_modules/a/index.js"], root);
    assert.deepEqual(page.problems, [`node_modules/a: ${reason}`]);
    assert.deepEqual(page.packages, []);
  }

  // This is in the appendix of Apache-2.0, where nobody fills it in.
  const appendix = "Copyright [yyyy] [name of copyright owner]";
  const a = crate(folder(t, { "src/LICENSE": `In a folder: ${appendix}` }), "a");
  const { packages, problems } = rust(t, about([a], [licence(appendix, [a])]));
  assert.deepEqual(problems, []);
  assert.deepEqual(packages[0].texts, [appendix, `In a folder: ${appendix}`]);
});

test("unreadable_files_are_errors", (t) => {
  const bytes = { LICENSE: Buffer.from([0x61, 0xff]) };
  const a = crate(folder(t, bytes), "a");
  const json = about([a], [licence(TEMPLATE, [a], { source: null })]);
  assert.deepEqual(rust(t, json).problems, ["a 1.0.0: LICENSE: not valid UTF-8"]);

  const root = folder(t, npmFiles("a", { files: bytes }));
  const modules = ["node_modules/a/index.js"];
  assert.deepEqual(npm(modules, root).problems, ["node_modules/a: LICENSE: not valid UTF-8"]);

  // The file has a hole, so it takes no space. With one byte less it is still read.
  truncateSync(join(root, "node_modules/a/LICENSE"), 20_000_000);
  assert.deepEqual(npm(modules, root).problems, ["node_modules/a: LICENSE: not valid UTF-8"]);
  truncateSync(join(root, "node_modules/a/LICENSE"), 20_000_001);
  assert.deepEqual(npm(modules, root).problems, [
    "node_modules/a: LICENSE: 20000001 bytes are too many for a text",
  ]);

  // Source files too, because a notice in them would be lost.
  const dir = folder(t, { "src/a.c": Buffer.from("/* Copyright 2020 \xc4 */", "latin1") });
  const b = crate(dir, "b");
  const found = about([b], [licence("Text", [b])]);
  const source = rust(t, found);
  assert.deepEqual(source.problems, ["b 1.0.0: src/a.c: not valid UTF-8"]);
  assert.deepEqual(source.packages, []);
  truncateSync(join(dir, "src/a.c"), 20_000_001);
  assert.deepEqual(rust(t, found).problems, [
    "b 1.0.0: src/a.c: 20000001 bytes are too many for a text",
  ]);
});

test("list_without_crates_is_an_error", (t) => {
  const own = crate(folder(t), "signxline-desktop");
  const empty = ["cargo about: there is no crate in its output"];
  assert.deepEqual(rust(t, about([], [])).problems, empty);
  assert.deepEqual(rust(t, about([own], [licence("Text", [own])])).problems, empty);
  const shape = ["cargo about: its output is not a list of crates and licences"];
  for (const json of [null, [], {}, { crates: [] }, { licenses: [] }, "x"]) {
    assert.deepEqual(rust(t, json).problems, shape);
  }
});

test("own_crate_is_not_listed", (t) => {
  const own = crate(folder(t), "signxline-desktop");
  const a = crate(folder(t), "a");
  // Its own text isn't judged here.
  const json = about([own, a], [licence("", [own]), licence("Text", [own, a])]);
  const { packages, problems } = rust(t, json);
  assert.deepEqual(problems, []);
  assert.deepEqual(packages.map(({ name }) => name), ["a"]);
});

test("text_of_an_unknown_crate_is_an_error", (t) => {
  const [a, b] = ["a", "b"].map((name) => crate(folder(t), name));
  assert.deepEqual(rust(t, about([a], [licence("Text", [a, b])])).problems, [
    "b 1.0.0: it has a licence text, but isn't in the list of crates",
  ]);
});

test("modules_belong_to_the_innermost_package", (t) => {
  const inner = Object.fromEntries(
    Object.entries(npmFiles("c")).map(([name, content]) => [`node_modules/a/${name}`, content]),
  );
  const root = folder(t, { ...npmFiles("a"), ...npmFiles("@b/b"), ...inner });
  const { packages, problems } = npm(
    [
      "index.html",
      "src/App.vue",
      "src/lib/x.ts",
      "node_modules/a/index.js",
      "node_modules/@b/b/index.js",
      "node_modules/a/node_modules/c/index.js",
    ],
    root,
  );
  assert.deepEqual(problems, []);
  assert.deepEqual(
    packages.map(({ name, texts }) => [name, texts]),
    [
      ["a", ["Text of a"]],
      ["@b/b", ["Text of @b/b"]],
      ["c", ["Text of c"]],
    ],
  );
});

test("module_of_unknown_origin_is_an_error", (t) => {
  const root = folder(t, npmFiles("a"));
  for (const id of [
    "\0vite/modulepreload-polyfill.js",
    "\0node_modules/a/index.js",
    "node_modules/a/\0index.js",
    "virtual:x",
    "other/x.js",
    "main.js",
    "src",
    "../x.js",
    "src/../../x.js",
    "node_modules/a/../../../x.js",
    "/home/someone/x.js",
    "/node_modules/a/index.js",
    "C:/x.js",
    "src\\x.ts",
    "src/node_modules/a/index.js",
    "node_modules/x.js",
    "node_modules/@b/x.js",
    "node_modules//x.js",
    "./src/x.ts",
    "",
  ]) {
    const { packages, problems } = npm(["node_modules/a/index.js", id], root);
    assert.deepEqual(problems, [
      `page-modules.json: nobody knows the licence of ${JSON.stringify(id)}`,
    ]);
    assert.equal(packages.length, 1);
  }
});

test("list_without_packages_is_an_error", (t) => {
  const root = folder(t);
  const problem = (reason) => [`page-modules.json: ${reason}`];
  assert.deepEqual(npm([], root).problems, problem("the list is empty"));
  const own = npm(["index.html", "src/main.ts"], root);
  assert.deepEqual(own.problems, problem("there is no package in the list"));
  for (const modules of [null, {}, "x", [5], [null], ["src/main.ts", ["x"]]]) {
    assert.deepEqual(npm(modules, root).problems, problem("not a list of names"));
  }
});

test("list_of_modules_must_be_readable", (t) => {
  const dir = folder(t);
  assert.throws(() => readPageModules(dir), {
    message: "it is missing; run `make desktop-package`, which builds the page first",
  });
  const file = join(dir, "page-modules.json");
  writeFileSync(file, "[");
  assert.throws(() => readPageModules(dir), SyntaxError);
  writeFileSync(file, Buffer.from([0x22, 0xff, 0x22]));
  assert.throws(() => readPageModules(dir), { message: "not valid UTF-8" });
  writeFileSync(file, '["\\u0000x"]\n');
  assert.deepEqual(readPageModules(dir), ["\0x"]);
});

test("npm_package_must_say_what_it_is", (t) => {
  const modules = ["node_modules/a/index.js"];
  const reason = "node_modules/a: package.json has no name, no version or no licence";
  const whole = { name: "a", version: "1.0.0", license: "MIT" };
  for (const change of [
    { name: undefined },
    { version: "" },
    { license: undefined },
    { license: { type: "MIT" } },
  ]) {
    const text = JSON.stringify({ ...whole, ...change });
    const root = folder(t, npmFiles("a", { files: { LICENSE: "Text", "package.json": text } }));
    assert.deepEqual(npm(modules, root).problems, [reason]);
  }

  const root = folder(t, npmFiles("a"));
  rmSync(join(root, "node_modules/a/package.json"));
  const { problems } = npm(modules, root);
  assert.equal(problems.length, 1);
  assert.ok(problems[0].startsWith("node_modules/a: package.json: ENOENT"), problems[0]);

  // A module that isn't there can't be searched for notices.
  const missing = npm(["node_modules/a/x.js"], folder(t, npmFiles("a"))).problems;
  assert.equal(missing.length, 1);
  assert.ok(missing[0].startsWith("node_modules/a: node_modules/a/x.js: ENOENT"), missing[0]);
});

test("npm_package_with_an_unlisted_licence_is_a_problem", (t) => {
  const root = folder(t, {
    ...npmFiles("a", { licence: "GPL-3.0" }),
    ...npmFiles("b", { licence: "SEE LICENSE IN x" }),
  });
  const { packages, problems } = npm(["node_modules/a/index.js", "node_modules/b/index.js"], root);
  assert.deepEqual(packages, []);
  assert.deepEqual(problems, [
    "node_modules/a: licence not in the list: GPL-3.0",
    'node_modules/b: not a licence expression: "SEE LICENSE IN x"',
  ]);
});

test("notices_in_the_code_are_found", (t) => {
  const files = {
    LICENSE: "Text",
    "a.js": [
      "/*! Copyright A */",
      "/* nothing */ const a = 1; /* (C) 2020 B\r\n * more */",
      "// Copyright in a line",
      "/** @LICENSE MIT */",
    ].join("\n"),
    "b.js": "/*! Copyright A */",
    "not-in-the-page.js": "/* Copyright C */",
    "c.js": "/* (C) Bob\n * more */",
  };
  const root = folder(t, npmFiles("a", { files }));
  const { packages, problems } = npm(
    ["node_modules/a/a.js", "node_modules/a/b.js", "node_modules/a/c.js"],
    root,
  );
  assert.deepEqual(problems, []);
  assert.deepEqual(packages[0].texts, [
    "Text",
    "/*! Copyright A */",
    "/* (C) 2020 B\n * more */",
    "// Copyright in a line",
    "/** @LICENSE MIT */",
    "/* (C) Bob\n * more */",
  ]);
});

// Code, and the notices that are in it.
const CODE = [
  "//! A module that has no notice here.",
  "",
  "// Copyright 2020 A",
  "//",
  "// Neighbouring lines are one text.",
  "",
  "// Also with an empty line between them.",
  "//////////",
  "// And with a line of slashes.",
  "/// Documentation is another comment.",
  "fn a() {}",
  "    // (c) 2020 B",
  "fn b() {}",
  "  /*",
  "   * © 2020 C",
  "   */",
  "fn c() {} /* ©2020 D */",
  "/* @license E */",
  "/* What it does:",
  " * (a) it reads, (b) it counts,",
  " * (c) it writes 2020 lines. */",
  "// (c) is the third one.",
  "fn d() {}",
  "//! (C) Frank, without a year",
  "fn e() {}",
  "// © Frank, without a year",
  'const F: &str = "Copyright 2020 F";',
  "",
].join("\n");
const NOTICES_IN_CODE = [
  "// Copyright 2020 A\n//\n// Neighbouring lines are one text.\n\n" +
    "// Also with an empty line between them.\n//////////\n// And with a line of slashes.",
  "// (c) 2020 B",
  "/*\n * © 2020 C\n */",
  "/* ©2020 D */",
  "/* @license E */",
  "//! (C) Frank, without a year",
  "// © Frank, without a year",
];

test("notices_in_the_code_of_crates_are_found", (t) => {
  const files = {
    "src/lib.rs": CODE.replaceAll("\n", "\r\n"),
    // The same again is there once.
    "src/same.rs": CODE,
    "build.rs": "// Copyright 2020 in the folder itself",
    "vendor/a.c": "/* Copyright 2020 in C */",
    "vendor/include/a.H": "/* Copyright 2020 in a header */",
    "src/part.inl": "/* Copyright 2020 in a part */",
    "src/tests/a.rs": "// Copyright 2020 in a module for tests",
    // It is code, and not a licence file.
    "src/copying.rs": "// Copyright 2020 in copying.rs\nfn copying() {}",

    "notes.md": "// Copyright 2020 not in code",
    "benches/a.rs": "// Copyright 2020 not built",
    "examples/a.rs": "// Copyright 2020 not built",
    "tests/deep/a.rs": "// Copyright 2020 not built",
  };
  const inVendor = ["/* Copyright 2020 in C */", "/* Copyright 2020 in a header */"];
  const others = [
    "Text",
    ...NOTICES_IN_CODE,
    "// Copyright 2020 in the folder itself",
    "// Copyright 2020 in a module for tests",
    "// Copyright 2020 in copying.rs",
    "/* Copyright 2020 in a part */",
  ];
  for (const [name, expected] of [
    ["a", [...others, ...inVendor]],
    // Of this one, the folder `vendor` isn't built.
    ["libdbus-sys", others],
  ]) {
    const user = crate(folder(t, files), name);
    const { packages, problems } = rust(t, about([user], [licence("Text", [user])]));
    assert.deepEqual(problems, []);
    assert.deepEqual(packages[0].texts.toSorted(), expected.toSorted());
  }
});

test("notice_in_the_code_is_not_the_licence", (t) => {
  const a = crate(folder(t, { "src/lib.rs": `/* ${MIT} */` }), "a");
  const json = about([a], [licence(TEMPLATE, [a], { source: null })]);
  assert.deepEqual(rust(t, json).problems, ["a 1.0.0: there is no licence text"]);
});

test("comments_may_show_a_template", (t) => {
  const comment = "// Copyright (c) <year> <owner>, [fullname]";
  const a = crate(folder(t, { "src/lib.rs": comment }), "a");
  const { packages, problems } = rust(t, about([a], [licence("Text", [a])]));
  assert.deepEqual(problems, []);
  assert.deepEqual(packages[0].texts, ["Text", comment]);

  const root = folder(t, npmFiles("a", { files: { LICENSE: "Text", "index.js": comment } }));
  const page = npm(["node_modules/a/index.js"], root);
  assert.deepEqual(page.problems, []);
  assert.deepEqual(page.packages[0].texts, ["Text", comment]);
});

test("source_file_as_a_text_is_reduced_to_its_notices", (t) => {
  const a = crate(folder(t), "a");
  const texts = (text, source) => {
    const { packages, problems } = rust(t, about([a], [licence(text, [a], { source })]));
    assert.deepEqual(problems, []);
    return packages[0].texts;
  };
  for (const source of ["/home/someone/.cargo/a/src/lib.rs", "C:\\cargo\\a\\a.C"]) {
    assert.deepEqual(texts(CODE, source), NOTICES_IN_CODE);
    // Without any, nobody knows which part it is.
    assert.deepEqual(texts("// A licence\nfn a() {}\n", source), ["// A licence\nfn a() {}"]);
  }
  // Any other file is one text.
  assert.deepEqual(texts(CODE, "/home/someone/.cargo/a/LICENSE"), [CODE.trim()]);

  // The script finds the same notices in the folder again.
  const b = crate(folder(t, { "src/lib.rs": CODE }), "b");
  const source = join(dirname(b.package.manifest_path), "src/lib.rs");
  const again = rust(t, about([b], [licence(CODE, [b], { source })]));
  assert.deepEqual(again.problems, []);
  assert.deepEqual(again.packages[0].texts, NOTICES_IN_CODE);
});

test("notices_of_the_standard_library_are_needed", (t) => {
  const name = "share/doc/rust/COPYRIGHT-library.html";
  const bytes = Buffer.from([0x3c, 0x0d, 0x0a, 0xff]);
  assert.deepEqual(readStandardLibrary(folder(t, { [name]: bytes })), bytes);
  assert.throws(() => readStandardLibrary(folder(t)), { code: "ENOENT" });
  for (const content of ["", " \n"]) {
    assert.throws(() => readStandardLibrary(folder(t, { [name]: content })), {
      message: "COPYRIGHT-library.html is empty",
    });
  }
});

test("version_of_rust_is_read_without_its_date", () => {
  assert.equal(readRustVersion("rustc 1.98.0 (0123456789 2026-08-01)\n"), "1.98.0");
  assert.equal(readRustVersion("rustc 1.99.0-nightly (0123456789 2026-08-01)\n"), "1.99.0-nightly");
  for (const text of ["", "1.98.0", "cargo 1.98.0"]) {
    assert.throws(() => readRustVersion(text), /^Error: not a version of rustc: /);
  }
});

const OWN = "Apache License\n\nThe text";

function entry(name, texts, { version = "1.0.0", licence: id = "MIT", isNpm } = {}) {
  return { name, version, licence: id, texts, isNpm };
}

function notices(packages) {
  return makeNotices({ licence: OWN, rustVersion: "1.98.0", packages });
}

// Each text with the names above it.
function sections(text) {
  const rule = "=".repeat(70);
  const [introduction, ...rest] = text.split(`\n${rule}\n`);
  const pairs = [];
  for (let index = 0; index < rest.length; index += 2) {
    pairs.push([rest[index], rest[index + 1].trim()]);
  }
  return { introduction, pairs };
}

test("equal_texts_are_there_once", () => {
  const text = notices([
    entry("b", ["Shared", "Only b"]),
    entry("a", ["Shared"], { version: "2.0.0", licence: "MIT OR Zlib" }),
    entry("c", [OWN], { licence: "Apache-2.0" }),
    entry("a", ["Shared"]),
    // The same package again.
    entry("a", ["Shared"]),
  ]);
  const { introduction, pairs } = sections(text);
  assert.match(introduction, /Apache License, Version 2\.0/);
  assert.match(introduction, /Rust 1\.98\.0/);
  assert.match(introduction, /RUST-STANDARD-LIBRARY\.html/);
  assert.deepEqual(pairs, [
    ["signxline (Apache-2.0), c 1.0.0 (Apache-2.0)", OWN],
    ["a 1.0.0 (MIT), a 2.0.0 (MIT OR Zlib), b 1.0.0 (MIT)", "Shared"],
    ["b 1.0.0 (MIT)", "Only b"],
  ]);
  assert.ok(text.endsWith("Only b\n"));
});

test("source_of_each_package_can_be_found", () => {
  const { introduction, pairs } = sections(
    notices([
      entry("vue", ["Shared"], { version: "3.5.47", isNpm: true }),
      // A crate can have the same name.
      entry("vue", ["Shared"], { version: "3.5.47" }),
    ]),
  );
  assert.equal(pairs[1][0], "vue 3.5.47 (MIT), vue 3.5.47 (MIT, npm)");
  // MPL-2.0 asks for this. An address isn't broken, so that it can be copied.
  assert.match(introduction, /\bnpm:\s+https:\/\/www\.npmjs\.com\/package\/<name>\/v\/<version>\n/);
  assert.match(introduction, /\ball others:\s+https:\/\/crates\.io\/crates\/<name>\/<version>\n/);
  // The crates of the engine are in this repository.
  const own = "signxline-core, signxline-fonts, signxline-pdf and signxline-seal:";
  assert.ok(introduction.includes(`\n- ${own}\n  part of signxline, https://github.com/occupysaas/signxline\n`));
});

test("long_lists_of_names_are_wrapped", () => {
  const names = Array.from({ length: 30 }, (_, index) => `package-${index + 10}`);
  const text = notices([
    ...names.map((name) => entry(name, ["Shared"])),
    entry("x".repeat(80), ["Other"]),
  ]);
  const { introduction, pairs } = sections(text);
  const [, [heading], [long]] = pairs;
  const lines = heading.split("\n");
  assert.ok(lines.length > 1);
  assert.ok([...lines, ...introduction.split("\n")].every((line) => line.length <= 70));
  assert.deepEqual(
    lines.join(" ").split(", "),
    names.map((name) => `${name} 1.0.0 (MIT)`),
  );
  // Nothing is cut off.
  assert.equal(long, `${"x".repeat(80)} 1.0.0 (MIT)`);
});

test("order_of_the_input_does_not_matter", () => {
  const packages = [
    entry("a", ["One", "Two", "Three"]),
    entry("B", ["Two", "Four"]),
    entry("ä", ["One"]),
    entry("a-b", ["Four", OWN]),
    entry("a", ["One", "Five"], { version: "0.9.0" }),
  ];
  const expected = notices(packages);
  for (let index = 0; index < packages.length; index++) {
    const turned = [...packages.slice(index), ...packages.slice(0, index)];
    assert.equal(notices(turned), expected);
    const reversed = turned.map((item) => ({ ...item, texts: item.texts.toReversed() }));
    assert.equal(notices(reversed.toReversed()), expected);
  }
});

test("name_can_not_add_a_line", () => {
  const { pairs } = sections(notices([entry("a\nb", ["Text"], { licence: "MIT\r\nx" })]));
  assert.equal(pairs[1][0], "a b 1.0.0 (MIT x)");
});

// What stands in for `cargo`. It keeps its arguments, and copies the JSON that the test
// made to where it was asked to write.
const CARGO = `#!/bin/sh
if [ "$1 $2" = "about --version" ]; then
  if [ -z "$FAKE_VERSION" ]; then
    echo 'error: no such command: about' >&2
    exit 101
  fi
  echo "cargo-about $FAKE_VERSION"
  exit 0
fi
pwd -P > "$FAKE_DIR/cargo-folder"
echo "$*" > "$FAKE_DIR/cargo-arguments"
for file in "$@"; do :; done
cp "$FAKE_DIR/about.json" "$file"
`;

const RUSTC = `#!/bin/sh
if [ "$1" = "--version" ]; then
  echo 'rustc 1.98.0 (0123456789 2026-08-01)'
else
  echo "$FAKE_DIR/sysroot"
fi
`;

// One can be in two rows.
const TABLE_CRATES = [...new Set(COPIED_TEXTS.flatMap((row) => row.crates))];

// A copy of the script with an app of its own, because it takes no arguments.
function makeApp(t) {
  // The script would see another path on macOS, where the folder is behind a link.
  const root = realpathSync(
    folder(t, {
      LICENSE: "Apache License\r\n\r\nOur own\r\n",
      "bin/cargo": CARGO,
      "bin/rustc": RUSTC,
      "sysroot/share/doc/rust/COPYRIGHT-library.html": "<html>\r\n</html>",
      "crates/a/COPYRIGHT": "Copyright 2020 A\r\n",
      "crates/bare/Cargo.toml": "",
      "apps/desktop/src-tauri/gen/page-modules.json": JSON.stringify([
        "index.html",
        "node_modules/vue/index.js",
        "src/main.ts",
      ]),
      ...Object.fromEntries(
        Object.entries(npmFiles("vue")).map(([name, text]) => [`apps/desktop/${name}`, text]),
      ),
    }),
  );
  mkdirSync(join(root, "tmp"));
  chmodSync(join(root, "bin/cargo"), 0o755);
  chmodSync(join(root, "bin/rustc"), 0o755);

  const release = join(root, "apps/desktop/release");
  mkdirSync(release);
  for (const name of ["notices.mjs", "npm-licences.mjs", "lib", "licence-texts"]) {
    cpSync(join(RELEASE, name), join(release, name), { recursive: true });
  }

  // The crates of the list `LEFT_OUT`. The real texts are long, so the copy of the script
  // gets the hashes of short ones.
  const script = join(release, "notices.mjs");
  const leftOut = LEFT_OUT.map(({ crate: name, file, sha256 }) => {
    const dir = join(root, "crates", name);
    mkdirSync(dir);
    writeFileSync(join(dir, file), `Left out of ${name}`);
    const hash = createHash("sha256").update(`Left out of ${name}`).digest("hex");
    writeFileSync(script, readFileSync(script, "utf8").replace(sha256, hash));
    return crate(dir, name);
  });

  // The crates of the real table, because the script compares the two. Their licences
  // are the real ones too, because the texts must fit.
  const bare = TABLE_CRATES.map((name) =>
    crate(join(root, "crates/bare"), name, {
      license: name === "alloc-stdlib" ? "BSD-3-Clause" : "MIT",
    }),
  );
  const templates = ["BSD-3-Clause", "MIT"].map((id) =>
    licence(
      TEMPLATE,
      bare.filter(({ license }) => license === id),
      { id, source: null },
    ),
  );
  const a = crate(join(root, "crates/a"), "a");
  const own = crate(join(root, "apps/desktop/src-tauri"), "signxline-desktop");
  const json = about(
    [a, own, ...bare, ...leftOut],
    [
      ...leftOut.map((user) => licence(`Text of ${user.package.name}`, [user])),
      licence("Text of a\r\n", [a], { source: join(root, "crates/a/LICENSE") }),
      ...templates,
    ],
  );
  writeFileSync(join(root, "about.json"), JSON.stringify(json));

  const gen = join(root, "apps/desktop/src-tauri/gen");
  return {
    root,
    gen,
    notices: join(gen, "THIRD-PARTY.txt"),
    library: join(gen, "RUST-STANDARD-LIBRARY.html"),
    run(args = [], env = {}) {
      return spawnSync(process.execPath, [join(release, "notices.mjs"), ...args], {
        encoding: "utf8",
        env: {
          ...process.env,
          CARGO: join(root, "bin/cargo"),
          RUSTC: join(root, "bin/rustc"),
          TMPDIR: join(root, "tmp"),
          FAKE_DIR: root,
          FAKE_VERSION: "0.9.3",
          ...env,
        },
      });
    },
  };
}

// What stands in for the two programs is a shell script.
const onWindows = { skip: process.platform === "win32" };

test("command_writes_both_files", onWindows, (t) => {
  const app = makeApp(t);
  writeFileSync(app.notices, "old");
  const result = app.run();
  assert.equal(result.stderr, "");
  // The texts are our own one, two of `a`, one of Vue, those in `licence-texts`, and one of
  // each crate that has another one left out.
  const crates = 1 + TABLE_CRATES.length + LEFT_OUT.length;
  const texts = 4 + COPIED_TEXTS.length + LEFT_OUT.length;
  assert.equal(
    result.stdout,
    `licence texts written: ${crates} crates, 1 npm packages, ${texts} texts\n`,
  );
  assert.equal(result.status, 0);

  assert.equal(
    readFileSync(join(app.root, "cargo-folder"), "utf8"),
    `${join(app.root, "apps/desktop/src-tauri")}\n`,
  );
  assert.match(
    readFileSync(join(app.root, "cargo-arguments"), "utf8"),
    /^about generate -c about\.toml --locked --offline --fail --format json -o \S+\n$/,
  );

  const text = readFileSync(app.notices, "utf8");
  const { introduction, pairs } = sections(text);
  assert.match(introduction, /Rust 1\.98\.0\./);
  assert.deepEqual(pairs[0], ["signxline (Apache-2.0)", "Apache License\n\nOur own"]);
  for (const pair of [
    ["a 1.0.0 (MIT)", "Copyright 2020 A"],
    ["a 1.0.0 (MIT)", "Text of a"],
    ["vue 1.0.0 (MIT, npm)", "Text of vue"],
    [
      "webview2-com-sys 1.0.0 (MIT)",
      readFileSync(join(RELEASE, "licence-texts/webview2-loader.txt"), "utf8").trim(),
    ],
  ]) {
    assert.ok(
      pairs.some(([heading, body]) => heading === pair[0] && body === pair[1]),
      pair[1],
    );
  }
  assert.ok(text.includes("Copyright (c) 2021 Bill Avery"));
  assert.ok(!text.includes("<year>"));
  assert.ok(!text.includes("Left out of"));

  // The same on every computer and every day.
  assert.ok(!text.includes("\r"));
  assert.ok(!text.includes(app.root));
  assert.ok(!text.includes("/home/"));
  assert.doesNotMatch(text, /\d{4}-\d\d-\d\d/);
  assert.equal(app.run().status, 0);
  assert.equal(readFileSync(app.notices, "utf8"), text);

  assert.equal(readFileSync(app.library, "utf8"), "<html>\r\n</html>");
  assert.deepEqual(readdirSync(join(app.root, "tmp")), []);
});

test("command_leaves_no_file_after_a_failure", onWindows, (t) => {
  const install = "cargo install --locked cargo-about --version 0.9.3 --features cli";
  const remove = (name) => (app) => rmSync(join(app.root, name));
  const write = (name, text) => (app) => writeFileSync(join(app.root, name), text);
  const library = "sysroot/share/doc/rust/COPYRIGHT-library.html";
  const modules = "apps/desktop/src-tauri/gen/page-modules.json";
  const nothing = () => {};

  // What is broken, and texts that must be in the one line about it.
  for (const [change, env, ...expected] of [
    [nothing, { FAKE_VERSION: "" }, "cargo about: ", install, "no such command"],
    [nothing, { FAKE_VERSION: "0.9.2" }, "cargo about: ", install, "cargo-about 0.9.2"],
    [nothing, { CARGO: "/missing/cargo" }, "cargo about: ", install, "ENOENT"],
    [remove("about.json"), {}, "cargo about: exit code 1"],
    [write("about.json", "{"), {}, "cargo about: "],
    [write("about.json", "{}"), {}, "cargo about: its output is not a list"],
    [remove(modules), {}, "page-modules.json: it is missing", "make desktop-package"],
    [write(modules, "["), {}, "page-modules.json: "],
    [write(modules, "[]"), {}, "page-modules.json: the list is empty"],
    [remove(library), {}, "Rust's standard library: ENOENT"],
    [write(library, ""), {}, "Rust's standard library: COPYRIGHT-library.html is empty"],
    [write("bin/rustc", RUSTC.replace("rustc 1", "x 1")), {}, "rustc: not a version of rustc"],
    [remove("LICENSE"), {}, "signxline: LICENSE: ENOENT"],
    [write("LICENSE", "\n"), {}, "signxline: a licence text is empty"],
    [
      write("apps/desktop/release/licence-texts/other.txt", "x"),
      {},
      "licence-texts/other.txt: the table doesn't name it",
    ],
  ]) {
    const app = makeApp(t);
    assert.equal(app.run().status, 0);
    assert.ok(existsSync(app.notices) && existsSync(app.library));

    change(app);
    const result = app.run([], env);
    assert.equal(result.status, 1, expected[0]);
    assert.equal(result.stdout, "");
    assert.equal(result.stderr.trimEnd().split("\n").length, 1, result.stderr);
    assert.ok(result.stderr.startsWith(expected[0]), result.stderr);
    for (const text of expected) {
      assert.ok(result.stderr.includes(text), result.stderr);
    }
    assert.ok(!existsSync(app.notices) && !existsSync(app.library), expected[0]);
    assert.deepEqual(readdirSync(join(app.root, "tmp")), []);
  }
});

test("all_problems_are_named", onWindows, (t) => {
  const app = makeApp(t);
  rmSync(join(app.root, "LICENSE"));
  rmSync(join(app.gen, "page-modules.json"));
  const result = app.run([], { FAKE_VERSION: "" });
  const subjects = result.stderr.trimEnd().split("\n").map((line) => line.split(":")[0]);
  assert.deepEqual(subjects, ["cargo about", "page-modules.json", "signxline"]);
  assert.equal(result.status, 1);
});

test("wrong_arguments_are_refused", onWindows, (t) => {
  const app = makeApp(t);
  writeFileSync(app.notices, "old");
  const result = app.run(["x"]);
  assert.match(result.stderr, /^usage: /);
  assert.equal(result.stdout, "");
  assert.equal(result.status, 1);
  assert.ok(!existsSync(app.notices));
});
