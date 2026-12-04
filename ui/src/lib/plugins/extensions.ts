/** The biggest file a viewer or an archive plugin is offered for (the backend reads the whole file into the plugin): 64 MiB. */
export const MAX_PLUGIN_FILE_BYTES = 64 * 1024 * 1024;

/**
 * How long the longest of `extensions` that `name` ends with is, or 0 when it is none of them. This is the rule the
 * backend applies (`views_name`): the name, in lowercase, ends with a dot and the extension, and something comes before
 * that dot. So `A.PNG` has `png`, `x.tar.gz` has `tar.gz` and `gz`, `..png` has `png`, but `.png` (a hidden file with no
 * name before the dot) has none, and an empty extension matches nothing.
 */
export function matchLength(name: string, extensions: readonly string[]): number {
  const lower = name.toLowerCase();
  let longest = 0;

  for (const extension of extensions) {
    if (extension === '' || extension.length <= longest) {
      continue;
    }

    const stem = lower.length - extension.length - 1;
    if (stem > 0 && lower.endsWith(extension) && lower[stem] === '.') {
      longest = extension.length;
    }
  }

  return longest;
}

/**
 * The plugin (a viewer, or one that reads archives) to use for a file called `name`: the one with the longest matching
 * extension, and of those the one with the lowest id (in ASCII order). `undefined` when none matches. Only this one gets
 * a button, or opens the archive.
 */
export function pickPlugin<T extends { id: string; extensions: readonly string[] }>(plugins: readonly T[], name: string): T | undefined {
  let best: T | undefined;
  let length = 0;

  for (const plugin of plugins) {
    const matched = matchLength(name, plugin.extensions);
    if (matched === 0) {
      continue;
    }

    if (matched > length || (matched === length && best !== undefined && plugin.id < best.id)) {
      best = plugin;
      length = matched;
    }
  }

  return best;
}
