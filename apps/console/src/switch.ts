export function mayLeave(dirty: boolean, abandon: boolean): boolean {
  return !dirty || abandon;
}

export function visible(text: string) {
  return text.replace(/[\p{Cc}\p{Cf}]/gu, c =>
    "U+" + c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0"));
}
