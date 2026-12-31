import { getUpdateState } from "../api";

const ASK_EVERY = 1000;

let waiting: Promise<void> | undefined;

// Waits until the update that made a command answer "updating" isn't running any more.
// Then it has failed: after one that succeeds, the app starts again. All callers wait for
// the same loop, so there is one question at a time.
export function updateEnded(): Promise<void> {
  waiting ??= askUntilItEnds();
  return waiting;
}

async function askUntilItEnds() {
  for (;;) {
    // Before the first question too. So a command that answers "updating" again and
    // again is called once a second at the most.
    await new Promise((resolve) => window.setTimeout(resolve, ASK_EVERY));
    try {
      const { state } = await getUpdateState();
      if (state !== "downloading" && state !== "installing") break;
    } catch {
      // Nobody knows, so it counts as still running. UpdateNotice.vue logs it.
    }
  }
  waiting = undefined;
}
