export function allowed(rights: string[], operation: string): boolean {
  return rights.includes(operation);
}
