<script lang="ts">
  import type { EditorSetting } from '$lib/ipc/bindings/EditorSetting';
  import { IpcFailure, type Transport } from '$lib/ipc/transport';
  import { displayName } from '$lib/panes/format';
  import { GIT_UNAVAILABLE } from '$lib/panes/git.svelte';
  import { isWindowsPlatform } from '$lib/panes/keys';
  import PluginSettings from '$lib/plugins/PluginSettings.svelte';
  import type { ThemeChoice } from '$lib/ipc/bindings/ThemeChoice';
  import '$lib/ops/fields.css';

  import InboxSetting from './InboxSetting.svelte';
  import Modal from './Modal.svelte';
  import { type Flag, type Preferences } from './preferences.svelte';

  let {
    preferences,
    ipc,
    loadEditor,
    onEditSettings,
    onClose,
  }: {
    preferences: Preferences;
    /** The app, for the settings it keeps (the Inbox); without it the Devices section is left out. */
    ipc?: Transport;
    /** The external editor the settings file names (`null`: the built-in editor), shown as it is: never changed here. */
    loadEditor?: () => Promise<EditorSetting | null>;
    /** "Edit settings file…": the settings file opens in the built-in editor. */
    onEditSettings: () => void;
    onClose: () => void;
  } = $props();

  /** What the Editor section says of the external editor: being read, its command line, or why it is not known. */
  let editorText = $state('Reading the settings file…');

  $effect(() => {
    if (loadEditor === undefined) {
      editorText = '';
      return;
    }

    let current = true;
    loadEditor().then(
      (setting) => {
        if (current) {
          editorText = setting === null ? 'None: F4 opens the built-in editor.' : [setting.program, ...setting.args].join(' ');
        }
      },
      (error: unknown) => {
        if (current) {
          editorText = `The settings file cannot be used: ${error instanceof IpcFailure ? error.message : 'it cannot be read'}.`;
        }
      },
    );

    return () => (current = false);
  });

  interface Toggle {
    flag: Flag;
    text: string;
    /** Why the preference cannot be set on this system: the box is off and cannot be changed, and the text says why. */
    unavailable?: string;
  }

  const THEMES: readonly { choice: ThemeChoice; text: string }[] = [
    { choice: 'system', text: 'System' },
    { choice: 'light', text: 'Light' },
    { choice: 'dark', text: 'Dark' },
  ];

  const COLUMNS: readonly Toggle[] = [
    { flag: 'showExt', text: 'Ext' },
    { flag: 'showSize', text: 'Size' },
    { flag: 'showModified', text: 'Modified' },
    { flag: 'showDimensions', text: 'Dimensions' },
    { flag: 'showChecksum', text: 'Checksum' },
    { flag: 'showGit', text: 'Git status', unavailable: isWindowsPlatform() ? GIT_UNAVAILABLE : undefined },
  ];

  const FILES: readonly Toggle[] = [{ flag: 'showHidden', text: 'Show hidden files' }];

  const CONFIRMATIONS: readonly Toggle[] = [
    { flag: 'confirmTrash', text: 'Ask before moving to the Trash' },
    { flag: 'confirmTransfer', text: 'Ask for the target folder when copying or moving' },
    { flag: 'confirmQuitWithTransfers', text: 'Ask before quitting while transfers are running' },
  ];

  const UPDATES: readonly Toggle[] = [{ flag: 'checkUpdatesAtStart', text: 'Check for updates at start' }];
</script>

{#snippet toggles(items: readonly Toggle[])}
  {#each items as { flag, text, unavailable } (flag)}
    <label class="check" title={unavailable}>
      <input
        type="checkbox"
        checked={unavailable === undefined && preferences.value[flag]}
        disabled={unavailable !== undefined}
        onchange={(event) => preferences.set({ [flag]: event.currentTarget.checked })}
      />{text}
    </label>
    {#if unavailable !== undefined}
      <p class="note">{unavailable}.</p>
    {/if}
  {/each}
{/snippet}

<Modal title="Settings" {onClose}>
  <div class="sections">
    <fieldset class="group">
      <legend>Appearance</legend>
      {#each THEMES as { choice, text } (choice)}
        <label class="check">
          <input type="radio" name="theme" checked={preferences.value.theme === choice} onchange={() => preferences.set({ theme: choice })} />{text}
        </label>
      {/each}
    </fieldset>

    <fieldset class="group">
      <legend>Columns</legend>
      {@render toggles(COLUMNS)}
    </fieldset>

    {#if ipc !== undefined}
      <fieldset class="group">
        <legend>Plugins</legend>
        <PluginSettings {preferences} {ipc} />
      </fieldset>
    {/if}

    <fieldset class="group">
      <legend>Files</legend>
      {@render toggles(FILES)}
    </fieldset>

    <fieldset class="group">
      <legend>Confirmations</legend>
      {@render toggles(CONFIRMATIONS)}
      <p class="note">Deleting for good always asks.</p>
    </fieldset>

    <fieldset class="group">
      <legend>Editor</legend>
      <p class="note">The external editor for F4 is set in the settings file.</p>
      {#if editorText}
        <p class="editor" aria-label="External editor">{displayName(editorText)}</p>
      {/if}
      <button class="btn" type="button" onclick={onEditSettings}>Edit settings file…</button>
    </fieldset>

    {#if ipc !== undefined}
      <fieldset class="group">
        <legend>Devices</legend>
        <InboxSetting {ipc} />
      </fieldset>
    {/if}

    <fieldset class="group">
      <legend>Updates</legend>
      {@render toggles(UPDATES)}
    </fieldset>
  </div>

  <div class="footer">
    <button class="btn btn-primary" type="button" data-autofocus onclick={onClose}>Close</button>
  </div>
</Modal>

<style>
  .sections {
    display: flex;
    flex-direction: column;
    gap: 10px;
    max-height: min(520px, 62vh);
    overflow: auto;
  }

  .note {
    flex-basis: 100%;
    margin: 0;
    color: var(--dim);
  }

  .footer {
    display: flex;
    justify-content: flex-end;
    margin-top: 12px;
  }

  .editor {
    flex-basis: 100%;
    margin: 4px 0 8px;
    font: 12px var(--font-mono);
    overflow-wrap: anywhere;
  }
</style>
