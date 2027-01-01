import { knownError } from "../api";
import { server as s } from "../strings";
import type { ServerError, SendOutcome } from "./types";

export function problem(reason: unknown) {
  const error = knownError<ServerError>(reason, "server");
  if (!error || !Object.prototype.hasOwnProperty.call(s.errors, error.kind))
    return s.errors.unexpected;
  const text = s.errors[error.kind];
  if (error.kind === "busy" && error.seconds) return text + " " + s.retry(error.seconds);
  if (error.kind === "refused" && error.code) return text + " " + error.code;
  return text;
}

// In the way of the person's system. What isn't a time stays as it is.
export function when(text: string) {
  const time = new Date(text);
  if (Number.isNaN(time.getTime())) return text;
  return time.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
}

// What is left to say of an outcome once a later reading says that it was sent.
export function settled(result: SendOutcome) {
  return outcome({ ...result, state: "sent", error: null });
}

export function outcome(result: SendOutcome) {
  return [
    s.state[result.state],
    result.error && problem(result.error),
    result.notRecorded && s.notRecorded,
  ]
    .filter(Boolean)
    .join(" ");
}
