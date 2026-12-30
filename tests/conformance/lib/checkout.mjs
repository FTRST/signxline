// Says which program a checkout of signxline holds, so that a run can tell
// whether its image is of that program, and the same for a language's image.

import { createHash } from "node:crypto";
import { existsSync } from "node:fs";
import { lstat, readFile, readlink } from "node:fs/promises";
import { dirname, join } from "node:path";
import { git } from "./source.mjs";

// Engines take these before .dockerignore or Dockerfile. Only those two are read here.
const OTHERS = [".containerignore", "Dockerfile.dockerignore", "Dockerfile.containerignore", "Containerfile"];

// The files that go into the image, as arguments for Git. It is told by
// .dockerignore, whose rules aren't quite Git's. So only a plain form of it is
// taken, which means the same to both: `*`, then what goes in, by name, then what
// of that stays out. A file that is missed here would let an old image pass.
async function filesOfImage(root) {
  for (const name of OTHERS) {
    if (existsSync(join(root, name))) {
      throw new Error(`${name} would be used in place of .dockerignore or Dockerfile, and isn't understood here`);
    }
  }
  const files = [":(literal)Dockerfile", ":(literal).dockerignore"];
  const text = await readFile(join(root, ".dockerignore"), "utf8");
  const lines = text.split("\n").filter((line) => !line.startsWith("#")).map((line) => line.trim()).filter(Boolean);
  const refuse = (line, why) => {
    throw new Error(`.dockerignore: "${line}" ${why}, which isn't understood here`);
  };
  if (lines[0] !== "*") {
    refuse(lines[0] ?? "", "is the first rule and not `*`");
  }
  let excluded = false;
  for (const line of lines.slice(1)) {
    const path = line.replace(/^!/, "");
    if (!/^[\w.*-]+(\/[\w.*-]+)*$/.test(path) || path.split("/").some((part) => part === "." || part === "..")) {
      refuse(line, "is not a plain path");
    }
    if (line === path) {
      excluded = true;
      files.push(`:(exclude,glob)${path}`, `:(exclude,glob)${path}/**`);
    } else if (path.includes("*")) {
      refuse(line, "takes files in by a pattern");
    } else if (excluded) {
      refuse(line, "takes files in after others were left out");
    } else {
      files.push(`:(literal)${path}`);
    }
  }
  return files;
}

// `{commit, changed, content}`: the commit, whether files that go into the image
// differ from it, and a hash of all these files. Only `content` decides what is
// the same program: two changed trees can differ, and a commit may change
// nothing but texts. Files that Git ignores count, as Docker takes them too.
export async function readCheckout(root, harness = false) {
  const files = await filesOfImage(root);
  if (harness) {
    files.push("tests/conformance", "tests/validators", "Makefile", "rust-toolchain.toml",
      ":(exclude)tests/conformance/.cache", ":(exclude,glob)tests/conformance/**/node_modules/**");
  }
  const ask = async (...args) => (await git(root, ["--no-optional-locks", ...args])).stdout.toString();
  const commit = (await ask("rev-parse", "--verify", "HEAD")).trim();
  const changed = (await ask("status", "--porcelain", "--untracked-files=all", "--ignored", "--", ...files)) !== "";
  const paths = (await ask("ls-files", "-z", "--cached", "--others", "--", ...files)).split("\0").filter(Boolean);
  if (paths.length === 0) {
    throw new Error(`${root} has no file for the image`);
  }
  const all = createHash("sha256");
  for (const path of [...new Set(paths)].sort()) {
    let found;
    try {
      found = await lstat(join(root, path));
    } catch (error) {
      if (error.code === "ENOENT") {
        continue; // Deleted, but still in the index.
      }
      throw error;
    }
    const link = found.isSymbolicLink();
    const content = link ? await readlink(join(root, path)) : await readFile(join(root, path));
    const kind = link ? "link" : found.mode & 0o111 ? "program" : "file";
    all.update(JSON.stringify([path, kind, createHash("sha256").update(content).digest("hex")]));
  }
  return { commit, changed, content: all.digest("hex") };
}

// Files in the build context. A language whose examples
// already list their packages needs none.
export function listsOf(dockerfile) {
  const folder = dirname(dockerfile);
  if (existsSync(join(folder, "composer.json"))) {
    return ["composer.json", "composer.lock", "smoke.php"].map(name => join(folder, name));
  }
  if (existsSync(join(folder, "Gemfile"))) {
    return ["Gemfile", "Gemfile.lock", "smoke.rb"].map(name => join(folder, name));
  }
  const file = join(folder, "packages.lock");
  return existsSync(file) ? [file] : [];
}

// What the image of a language is made from: its Dockerfile, whose base has a
// digest, the context and the commit or SDK version. It is given nothing else.
export async function recipeOf(dockerfile, pin) {
  const files = await Promise.all([dockerfile, ...listsOf(dockerfile)].map((file) => readFile(file, "utf8")));
  return createHash("sha256").update(JSON.stringify([...files, pin])).digest("hex");
}
