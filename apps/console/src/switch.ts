export function mayLeave(dirty: boolean, abandon: boolean): boolean {
  return !dirty || abandon;
}

export function leaveGuard(dirty: () => boolean) {
  return (event: BeforeUnloadEvent) => { if (dirty()) event.preventDefault(); };
}

export function visible(text: string) {
  return text.replace(/[\p{Cc}\p{Cf}]/gu, c =>
    "U+" + c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0"));
}

// Safari moves the focus to what has only just appeared, but not always the page.
export function reveal(target?: HTMLElement | null) {
  target?.focus();
  target?.scrollIntoView({ block: "nearest" });
}
