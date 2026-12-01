import { describe, expect, it } from 'vitest';

import type { SavedSite } from '$lib/ipc/bindings/SavedSite';
import type { SavedSiteInput } from '$lib/ipc/bindings/SavedSiteInput';

import { fakeBackend } from '../../../tests/panes';
import { saved } from '../../../tests/saved';
import { Sites } from './saved.svelte';

const INPUT: SavedSiteInput = { id: null, name: 'Work', host: 'work.example', port: null, user: null, keyFile: null, path: null, keepPassword: true, protocol: 'sftp', acceptPlain: false, keepCertificate: false };

describe('Sites', () => {
  it('lists what the app keeps, with the keychain and the problem it reports', async () => {
    const work = saved('Work');
    const backend = fakeBackend({ sites_list: () => ({ sites: [work], problem: 'The file is damaged.', keychain: true }) });
    const sites = new Sites(backend.ipc);

    expect([sites.sites, sites.problem, sites.keychain]).toEqual([[], undefined, false]);
    await sites.load();

    expect(sites.sites).toEqual([work]);
    expect(sites.problem).toBe('The file is damaged.');
    expect(sites.keychain).toBe(true);
  });

  it('keeps what it had, and says why, when they cannot be listed', async () => {
    const work = saved('Work');
    const backend = fakeBackend({
      sites_list: () => Promise.reject({ code: 'io', message: 'The saved connections could not be read.' }),
    });
    const sites = new Sites(backend.ipc);
    sites.replace(work);
    sites.keychain = true;

    await sites.load();

    expect([sites.sites, sites.problem, sites.keychain]).toEqual([[work], 'The saved connections could not be read.', true]);
  });

  it('keeps what it had, and says nothing, when the app is only busy', async () => {
    const work = saved('Work');
    const answers: unknown[] = [
      { sites: [work], problem: null, keychain: true },
      Promise.reject({ code: 'busy', message: 'The saved connections are busy; try again shortly.' }),
    ];
    const sites = new Sites(fakeBackend({ sites_list: () => answers.shift() }).ipc);

    await sites.load();
    await sites.load();

    expect([sites.sites, sites.problem, sites.keychain]).toEqual([[work], undefined, true]);

    // What it says is gone when the next listing works.
    answers.push(Promise.reject({ code: 'io', message: 'no' }), { sites: [work], problem: null, keychain: true });
    await sites.load();
    expect(sites.problem).toBe('no');
    await sites.load();
    expect(sites.problem).toBeUndefined();
  });

  it('keeps the newest answer when two loads overlap', async () => {
    const answers = [
      new Promise<unknown>((resolve) => setTimeout(() => resolve({ sites: [saved('Old')], problem: null, keychain: true }), 10)),
      { sites: [saved('New')], problem: null, keychain: true },
    ];
    const backend = fakeBackend({ sites_list: () => answers.shift() });
    const sites = new Sites(backend.ipc);

    await Promise.all([sites.load(), sites.load()]);

    expect(sites.sites.map((site) => site.name)).toEqual(['New']);
  });

  it('keeps a connection and puts it in name order, ignoring case', async () => {
    const backend = fakeBackend({ sites_save: ({ site }: { site: SavedSiteInput }) => saved(site.name) });
    const sites = new Sites(backend.ipc);
    sites.replace(saved('beta'));
    sites.replace(saved('Gamma'));

    const kept = await sites.save({ ...INPUT, name: 'Alpha' });

    expect(kept).toMatchObject({ name: 'Alpha' });
    expect(sites.sites.map((site) => site.name)).toEqual(['Alpha', 'beta', 'Gamma']);
    expect(backend.invoke).toHaveBeenCalledWith('sites_save', { site: { ...INPUT, name: 'Alpha' } });
  });

  it('replaces a connection it already has, by its id', async () => {
    const work = saved('Work');
    const sites = new Sites(fakeBackend().ipc);
    sites.replace(work);

    sites.replace({ ...work, hasPassword: true });

    expect(sites.sites).toEqual([{ ...work, hasPassword: true }]);
  });

  it('says why a connection was not kept, and changes nothing', async () => {
    const backend = fakeBackend({ sites_save: () => Promise.reject({ code: 'invalidInput', message: 'A saved connection with this name exists already.' }) });
    const sites = new Sites(backend.ipc);

    const result = await sites.save(INPUT);

    expect(result).toBe('A saved connection with this name exists already.');
    expect(sites.sites).toEqual([]);
  });

  it('forgets a connection, and keeps it when the app could not', async () => {
    const work = saved('Work');
    const refuse = { value: true };
    const backend = fakeBackend({
      sites_forget: () => (refuse.value ? Promise.reject({ code: 'io', message: 'The saved password could not be removed from the system keychain, so the connection was not forgotten.' }) : null),
    });
    const sites = new Sites(backend.ipc);
    sites.replace(work);

    const first = await sites.forget(work.id);
    expect(first).toMatch(/was not forgotten/);
    expect(sites.sites).toEqual([work]);

    refuse.value = false;
    expect(await sites.forget(work.id)).toBeUndefined();
    expect(sites.sites).toEqual([]);
    expect(backend.invoke).toHaveBeenLastCalledWith('sites_forget', { id: work.id });
  });

  it('never holds a password: a record has only whether there is one', () => {
    const record: SavedSite = saved('Work', { hasPassword: true });
    const sites = new Sites(fakeBackend().ipc);
    sites.replace(record);

    expect(Object.keys(sites.sites[0]).sort()).toEqual(['certificate', 'hasPassword', 'host', 'id', 'keyFile', 'name', 'path', 'plainAccepted', 'port', 'protocol', 'user']);
  });
});
