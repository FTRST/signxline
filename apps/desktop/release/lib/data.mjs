// Small helpers for data from outside.

// The text in these bytes. Throws if it isn't valid UTF-8, where Node would put
// in replacement characters. Nothing is left out, also not a byte order mark.
export function decodeUtf8(bytes) {
  try {
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    throw new Error("not valid UTF-8");
  }
}

export function isObject(value) {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}
