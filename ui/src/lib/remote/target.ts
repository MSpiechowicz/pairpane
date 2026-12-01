import type { ConnectTarget } from '$lib/ipc/bindings/ConnectTarget';
import type { RemoteProtocol } from '$lib/ipc/bindings/RemoteProtocol';

/** What the Connect dialog's fields hold, as typed. */
export interface ConnectForm {
  host: string;
  user: string;
  port: string;
  keyFile: string;
  /** What the connection speaks; SFTP, FTP over TLS or plain FTP. */
  protocol: RemoteProtocol;
}

/** The port a protocol listens on when the field is empty. */
export function defaultPort(protocol: RemoteProtocol): number {
  return protocol === 'sftp' ? 22 : 21;
}

/** The lowest and the highest port a server can listen on. */
const PORTS = { min: 1, max: 65_535 };

/** What the fields ask for, or why they cannot be sent. A field left empty is the configuration's (or the default). */
export function toTarget(form: ConnectForm): ConnectTarget | string {
  const host = form.host.trim();
  if (host === '') {
    return 'Enter the host to connect to.';
  }

  const typed = form.port.trim();
  const port = typed === '' ? null : Number(typed);
  if (port !== null && !(/^\d+$/.test(typed) && port >= PORTS.min && port <= PORTS.max)) {
    return `The port is a number from ${PORTS.min} to ${PORTS.max}.`;
  }

  const user = form.user.trim() || null;
  if (form.protocol !== 'sftp') {
    // An FTP server has no configuration to give a user, and no key.
    return user === null ? 'Enter the user name; anonymous for a public server.' : { host, port, user, keyFile: null, protocol: form.protocol };
  }

  return { host, port, user, keyFile: form.keyFile.trim() || null, protocol: form.protocol };
}
