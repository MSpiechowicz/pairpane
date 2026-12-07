/** What the "Other program…" arguments field holds to begin with: the file alone. */
export const DEFAULT_ARGUMENTS = '{file}';

/** The arguments typed in the field: the words between spaces (`{file}` stands for the file). */
export function splitArguments(text: string): string[] {
  return text.split(/\s+/).filter((word) => word !== '');
}
