// The app's version.

// Three plain numbers. There are no beta versions.
export function isVersion(text) {
  return typeof text === "string" && /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(text);
}

// The version in the [package] section of a Cargo.toml. Throws if it isn't
// there exactly once, as a plain text.
export function packageVersion(cargoToml) {
  const lines = cargoToml.split(/\r?\n/);
  const start = lines.indexOf("[package]");
  if (start === -1) {
    throw new Error("there is no [package] section");
  }
  const rest = lines.slice(start + 1);
  const end = rest.findIndex((line) => /^\s*\[/.test(line));
  const section = end === -1 ? rest : rest.slice(0, end);

  // Also finds `version.workspace = true`, which is refused below.
  const found = section.filter((line) => /^\s*["']?version["']?\s*[.=]/.test(line));
  if (found.length !== 1) {
    throw new Error(`the [package] section has ${found.length} versions instead of one`);
  }
  const version = /^version\s*=\s*"([^"]*)"\s*(#.*)?$/.exec(found[0])?.[1];
  if (!isVersion(version)) {
    throw new Error(`not a version: ${found[0]}`);
  }
  return version;
}
