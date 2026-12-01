// Test helpers for saved connections: a record as the app lists it.
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';

/** The 32 hexadecimal digits of an id, made of the characters of `name` (one id for each name). */
export function idOf(name: string): string {
  const digits = [...name].map((char) => (char.codePointAt(0) ?? 0).toString(16).padStart(2, '0')).join('');

  return digits.padEnd(32, '0').slice(0, 32);
}

/** A saved connection `name`: `ann@<name>.example:2222`, no password, starting in the home folder. */
export function saved(name: string, extra: Partial<SavedSite> = {}): SavedSite {
  return { id: idOf(name), name, host: `${name.toLowerCase()}.example`, port: 2222, user: 'ann', keyFile: null, path: null, hasPassword: false, protocol: 'sftp', certificate: null, plainAccepted: false, ...extra };
}
