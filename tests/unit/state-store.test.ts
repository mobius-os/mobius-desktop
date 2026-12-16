import { mkdir, mkdtemp, readFile, readdir, rm, stat, writeFile } from 'node:fs/promises';
import os from 'node:os';
import path from 'node:path';

import { afterEach, describe, expect, test } from 'vitest';

import { StateStore } from '../../src/main/state-store';

const temporaryDirectories: string[] = [];

async function temporaryStateFile(): Promise<string> {
  const directory = await mkdtemp(path.join(os.tmpdir(), 'mobius-desktop-state-'));
  temporaryDirectories.push(directory);
  return path.join(directory, 'state.json');
}

afterEach(async () => {
  await Promise.all(temporaryDirectories.splice(0).map((directory) => rm(directory, { recursive: true, force: true })));
});

describe('StateStore', () => {
  test('starts from a stable empty state and writes atomically with private permissions', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    const state = await store.read();
    expect(state.version).toBe(1);
    expect(state.instances).toEqual([]);

    state.localRuntime.port = 16000;
    await store.write(state);
    expect(JSON.parse(await readFile(file, 'utf8')).localRuntime.port).toBe(16000);
    expect((await stat(file)).mode & 0o777).toBe(0o600);
    expect((await readdir(path.dirname(file))).filter((entry) => entry.endsWith('.tmp'))).toEqual([]);
  });

  test('fails closed to defaults for corrupted state instead of inventing instances', async () => {
    const file = await temporaryStateFile();
    await writeFile(file, '{not-json');
    const state = await new StateStore(file).read();
    expect(state.instances).toEqual([]);
    expect(state.localRuntime.sharedFolders).toEqual([]);
  });

  test('upserts the single local instance without duplicating it', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    const base = {
      id: 'local-1',
      kind: 'local' as const,
      name: 'Local Möbius',
      origin: 'http://127.0.0.1:15123',
      createdAt: '2026-08-25T00:00:00.000Z',
      lastOpenedAt: null,
    };
    await store.upsertInstance(base);
    await store.upsertInstance({ ...base, id: 'local-2', origin: 'http://127.0.0.1:16000' });
    const state = await store.read();
    expect(state.instances).toHaveLength(1);
    expect(state.instances[0].origin).toBe('http://127.0.0.1:16000');
  });
});

describe('overlapping state operations', () => {
  const instance = {
    id: 'existing',
    kind: 'existing' as const,
    name: 'Workspace',
    origin: 'https://example.org',
    createdAt: '2026-08-25T00:00:00.000Z',
    lastOpenedAt: null,
  };

  test('saving a workspace and local settings together preserves both on reopen', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    const { localRuntime } = await store.read();
    await Promise.all([
      store.upsertInstance(instance),
      store.saveLocalRuntime({ ...localRuntime, port: 16000 }),
    ]);
    const saved = await new StateStore(file).read();
    expect(saved.instances).toEqual([instance]);
    expect(saved.localRuntime.port).toBe(16000);
    expect(await store.read()).toEqual(saved);
  });

  test('opening a workspace cannot resurrect a concurrently removed instance', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    await store.upsertInstance(instance);
    const [, opened] = await Promise.all([
      store.removeInstance(instance.id),
      store.markOpened(instance.id),
    ]);
    expect(opened).toBeNull();
    expect((await new StateStore(file).read()).instances).toEqual([]);
  });

  test('saving the same address twice at once keeps one shortcut on reopen', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    const [first, second] = await Promise.all([
      store.saveWorkspace({ kind: 'existing', name: 'First', origin: 'https://example.org' }),
      store.saveWorkspace({ kind: 'existing', name: 'Second', origin: 'https://example.org' }),
    ]);
    expect(second.id).toBe(first.id);
    expect(second.createdAt).toBe(first.createdAt);
    const saved = await new StateStore(file).read();
    expect(saved.instances).toEqual([second]);

    await store.removeInstance(first.id);
    expect((await new StateStore(file).read()).instances).toEqual([]);
  });

  test('saving two addresses at once keeps both shortcuts on reopen', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    const saved = await Promise.all([
      store.saveWorkspace({ kind: 'existing', name: 'One', origin: 'https://one.example.org' }),
      store.saveWorkspace({ kind: 'hosted', name: 'Two', origin: 'https://two.example.org' }),
    ]);
    expect(saved[0].id).not.toBe(saved[1].id);
    expect((await new StateStore(file).read()).instances).toEqual(saved);
  });

  test('saving a known address again keeps its identity and last open time', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    await store.upsertInstance(instance);
    const opened = await store.markOpened(instance.id);
    const renamed = await store.saveWorkspace({ kind: 'existing', name: 'Renamed', origin: instance.origin });
    expect(renamed).toEqual({ ...opened, name: 'Renamed' });
    expect((await new StateStore(file).read()).instances).toEqual([renamed]);
  });

  test('a failed read does not poison later saves', async () => {
    const file = await temporaryStateFile();
    const store = new StateStore(file);
    await mkdir(file);
    await expect(store.read()).rejects.toThrow();
    await rm(file, { recursive: true });
    await store.upsertInstance(instance);
    expect((await new StateStore(file).read()).instances).toEqual([instance]);
  });
});
