import type { ConnectTarget } from '$lib/ipc/bindings/ConnectTarget';
import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import type { SavedSiteInput } from '$lib/ipc/bindings/SavedSiteInput';

import { type ConnectForm, toTarget } from './target';

/** What the Connect dialog's fields hold for a connection to keep: those of a connection, a name and the folder to start in (only SFTP can be kept yet). */
export interface SavedForm extends ConnectForm {
  name: string;
  path: string;
}

/** The most characters a name can have. */
export const MOST_NAME = 100;

/** Control characters, and those that reorder or hide the text around them. */
const UNSHOWN = /[\u0000-\u001f\u007f-\u009f​-‏‪-‮⁦-⁩﻿]/u;

/** The fields of a form for the saved connection `site`. */
export function formOf(site: SavedSite): SavedForm {
  return {
    protocol: 'sftp',
    name: site.name,
    host: site.host,
    user: site.user ?? '',
    port: site.port === null ? '' : String(site.port),
    keyFile: site.keyFile ?? '',
    path: site.path ?? '',
  };
}

/** Where `site` is connected to, as the Connect dialog's fields would say it. */
export function targetOf(site: SavedSite): ConnectTarget {
  return { host: site.host, port: site.port, user: site.user, keyFile: site.keyFile, protocol: 'sftp' };
}

/** `user@host:port`, as far as the connection says them. */
export function describe(site: SavedSite): string {
  const user = site.user === null ? '' : `${site.user}@`;
  const port = site.port === null ? '' : `:${site.port}`;

  return `${user}${site.host}${port}`;
}

/**
 * What the form asks to be kept as the connection `id` (`null`: a new one), or why it cannot be sent. The app checks
 * all of it again; this is for the words next to the field. `keepPassword` says whether a saved password stays.
 */
export function toSavedInput(form: SavedForm, id: string | null, keepPassword: boolean): SavedSiteInput | string {
  if (form.protocol !== 'sftp') {
    return 'FTP connections cannot be saved yet.';
  }

  const target = toTarget(form);
  if (typeof target === 'string') {
    return target;
  }

  const name = form.name.trim();
  if (name === '') {
    return 'Enter a name for the connection.';
  }

  if ([...name].length > MOST_NAME) {
    return `The name is longer than ${MOST_NAME} characters.`;
  }

  if (UNSHOWN.test(name)) {
    return 'The name has characters that cannot be shown.';
  }

  if (target.keyFile !== null && UNSHOWN.test(target.keyFile)) {
    return 'The key file path is not valid.';
  }

  const path = form.path.trim();
  if (path !== '' && !path.startsWith('/')) {
    return 'The start folder must be an absolute path on the server.';
  }

  return {
    id,
    name,
    host: target.host,
    port: target.port,
    user: target.user,
    keyFile: target.keyFile,
    path: path === '' ? null : path,
    keepPassword,
    protocol: 'sftp',
    acceptPlain: false,
    keepCertificate: false,
  };
}
