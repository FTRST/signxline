import { visible } from "./switch";

export const dates = new Intl.DateTimeFormat(undefined, {
  year: "numeric", month: "short", day: "numeric", hour: "numeric", minute: "numeric",
  timeZoneName: "shortOffset",
});
export const zone = dates.resolvedOptions().timeZone;

export function label(labels: Record<string, string>, key: string) {
  return Object.hasOwn(labels, key) ? labels[key] : visible(key);
}

