// Runs a language's driver, which calls one of DocuSign's examples.

import { BASE_PATH } from "./api.mjs";
import { HOSTS } from "./network.mjs";
import { dialogue, run } from "./command.mjs";
import { answerOf, linksOf, PEOPLE, RETURN } from "./scenarios.mjs";
import { keep, keepLink } from "./secrets.mjs";

export const HOST = { name: "Conformance Sender", email: "sender@example.test" };

// Gives the function that runs the driver of `container` for one scenario. `log`
// omits downloads, and `writeLog` removes the secrets from it. Those that
// only turn up here are kept for that.
export function driverOf(container, scenario, { account, token, log, returnUrl = RETURN, timeout = 300_000 }) {
  return async (input, bearer = token) => {
    const page = { account, basePath: BASE_PATH, returnUrl };
    const all = { ...page, ...PEOPLE, ...input };
    if (scenario === "smoke") {
      const settings = JSON.stringify({ ...all, oauth: HOSTS[0] });
      return dialogue("docker", ["exec", "-i", container, "smoke", settings], timeout);
    }
    if (scenario === 20) all.host = HOST;
    log(`driver ${scenario}`);
    if (input.accessCode) {
      keep(input.accessCode);
    }
    // The token stands in the list of this machine's programs for a moment. It is
    // only good for the server of this run, which nobody outside can reach.
    const command = ["driver", String(scenario), JSON.stringify({ ...all, token: bearer })];
    const hear = ({ stdout, stderr }) => {
      // First, so that no log and no error can be without them.
      linksOf(stdout.toString()).forEach(keepLink);
      if (scenario === 22 || scenario === 23 || scenario === "groups") return;
      // A document can be many megabytes. Never keep it or a signing URL.
      if (scenario !== 8) log(`${stdout}${stderr}`.replace(/https:\/\/sign\.example\.test\/[^"\s]+/g, "[removed]"));
    };
    let ended;
    try {
      ended = await run("docker", ["exec", container, ...command], { check: false, timeout });
    } catch (error) {
      if (error.stdout) {
        hear(error);
      }
      if (scenario === "groups") throw new Error("signing group driver stopped");
      if (scenario === 22 || scenario === 23) throw new Error("console driver stopped");
      throw error;
    }
    hear(ended);
    return answerOf(ended.stdout.toString(), ended.status, scenario);
  };
}
