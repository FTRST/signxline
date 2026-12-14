// Fails if a secret is missing, before a release builds anything.
//
//   node release/check-secrets.mjs <NAME>...
//
// Looks at the environment variables with these names. GitHub gives an empty text for a
// secret that doesn't exist. Exit code 0, or 1 with one line per missing secret. No value
// is ever printed.
//
// The workflow gives this script only the word "set" for each secret that has a value, so
// that the secrets themselves reach no step but the one that uses them.

import { isMain, readOptions, report } from "./lib/cli.mjs";

// Returns the names without a value.
export function missingSecrets(names, env) {
  return names.filter((name) => (env[name] ?? "").trim() === "");
}

function main(args) {
  const names = readOptions(args, [], true)?.files ?? [];
  // Someone could give the value instead of the name, so a wrong one isn't printed either.
  if (names.length === 0 || names.some((name) => !/^[A-Z][A-Z0-9_]*$/.test(name))) {
    console.error("usage: node release/check-secrets.mjs <NAME>...");
    return 1;
  }
  const missing = missingSecrets(names, process.env);
  if (missing.length === 0) {
    console.log(`secrets ok: ${names.length}`);
  }
  return report(
    missing.map((name) => `the secret ${name} is missing or empty in this job's environment`),
  );
}

if (isMain(import.meta.url)) {
  process.exitCode = main(process.argv.slice(2));
}
