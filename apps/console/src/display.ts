import { visible } from "./switch";

export const dates = new Intl.DateTimeFormat(undefined, {
  year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "numeric",
  timeZoneName: "shortOffset",
});
/** An instant of the server on the clock of `zone`, with its offset there and in UTC. */
export function localInstant(utc: string, zone: string): string {
  const at = new Date(utc);
  const local = new Intl.DateTimeFormat(undefined, {
    year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "numeric",
    timeZone: zone, timeZoneName: "shortOffset",
  });
  return `${local.format(at)} (${zone}) · ${at.toISOString().slice(0, 16).replace("T", " ")} UTC`;
}
export const zone = dates.resolvedOptions().timeZone;

export function label(labels: Record<string, string>, key: string) {
  return Object.hasOwn(labels, key) ? labels[key] : visible(key);
}

