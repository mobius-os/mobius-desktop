import { randomUUID } from 'node:crypto';
import { mkdir, readFile, rename, writeFile } from 'node:fs/promises';
import path from 'node:path';

import type {
  DesktopState,
  LocalRuntimeSettings,
  SavedInstance,
  SharedFolder,
} from '../shared/contracts';

export const DEFAULT_LOCAL_IMAGE = 'ghcr.io/mobius-os/mobius:main';
export const DEFAULT_LOCAL_PORT = 15123;

function defaultLocalRuntime(): LocalRuntimeSettings {
  return {
    image: DEFAULT_LOCAL_IMAGE,
    port: DEFAULT_LOCAL_PORT,
    sharedFolders: [],
  };
}

function defaultState(): DesktopState {
  return {
    version: 1,
    instances: [],
    localRuntime: defaultLocalRuntime(),
  };
}

function isSharedFolder(value: unknown): value is SharedFolder {
  if (!value || typeof value !== 'object') return false;
  const folder = value as Partial<SharedFolder>;
  return (
    typeof folder.id === 'string'
    && typeof folder.name === 'string'
    && typeof folder.hostPath === 'string'
    && typeof folder.containerPath === 'string'
    && typeof folder.readOnly === 'boolean'
  );
}

function isSavedInstance(value: unknown): value is SavedInstance {
  if (!value || typeof value !== 'object') return false;
  const instance = value as Partial<SavedInstance>;
  return (
    typeof instance.id === 'string'
    && ['hosted', 'existing', 'local'].includes(instance.kind ?? '')
    && typeof instance.name === 'string'
    && typeof instance.origin === 'string'
    && typeof instance.createdAt === 'string'
    && (instance.lastOpenedAt === null || typeof instance.lastOpenedAt === 'string')
  );
}

export function normalizeState(value: unknown): DesktopState {
  if (!value || typeof value !== 'object') return defaultState();
  const candidate = value as Partial<DesktopState>;
  if (candidate.version !== 1) return defaultState();

  const local = candidate.localRuntime;
  return {
    version: 1,
    instances: Array.isArray(candidate.instances)
      ? candidate.instances.filter(isSavedInstance)
      : [],
    localRuntime: {
      image: typeof local?.image === 'string' ? local.image : DEFAULT_LOCAL_IMAGE,
      port: Number.isInteger(local?.port) && Number(local?.port) >= 1024 && Number(local?.port) <= 65535
        ? Number(local?.port)
        : DEFAULT_LOCAL_PORT,
      sharedFolders: Array.isArray(local?.sharedFolders)
        ? local.sharedFolders.filter(isSharedFolder)
        : [],
    },
  };
}

export class StateStore {
  private state: DesktopState | null = null;

  private pending: Promise<void> = Promise.resolve();

  constructor(private readonly filePath: string) {}

  // Atomic rename protects a single file, not two edits based on the same
  // snapshot. Queue the whole operation, including the first load from disk.
  private enqueue<T>(operation: () => Promise<T>): Promise<T> {
    const result = this.pending.then(operation);
    this.pending = result.then(() => undefined, () => undefined);
    return result;
  }

  read(): Promise<DesktopState> {
    return this.enqueue(() => this.snapshot());
  }

  write(next: DesktopState): Promise<DesktopState> {
    return this.enqueue(() => this.persist(next));
  }

  private update(edit: (state: DesktopState) => void): Promise<DesktopState> {
    return this.enqueue(async () => {
      const state = await this.snapshot();
      edit(state);
      return this.persist(state);
    });
  }

  private async snapshot(): Promise<DesktopState> {
    if (this.state) return structuredClone(this.state);
    try {
      const raw = await readFile(this.filePath, 'utf8');
      this.state = normalizeState(JSON.parse(raw));
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (code !== 'ENOENT' && !(error instanceof SyntaxError)) throw error;
      this.state = defaultState();
    }
    return structuredClone(this.state);
  }

  private async persist(next: DesktopState): Promise<DesktopState> {
    const normalized = normalizeState(next);
    await mkdir(path.dirname(this.filePath), { recursive: true });
    const temporary = `${this.filePath}.${process.pid}.${randomUUID()}.tmp`;
    await writeFile(temporary, `${JSON.stringify(normalized, null, 2)}\n`, { mode: 0o600 });
    await rename(temporary, this.filePath);
    this.state = normalized;
    return structuredClone(normalized);
  }

  upsertInstance(instance: SavedInstance): Promise<DesktopState> {
    return this.update((state) => {
      const index = state.instances.findIndex((item) => (
        item.id === instance.id || (instance.kind === 'local' && item.kind === 'local')
      ));
      if (index >= 0) state.instances[index] = instance;
      else state.instances.push(instance);
    });
  }

  // Finding the saved record for an address and assigning the identity happen
  // in the same queued step as the write, so two saves of one address cannot
  // both miss the existing record and keep two shortcuts.
  saveWorkspace(draft: Pick<SavedInstance, 'kind' | 'name' | 'origin'>): Promise<SavedInstance> {
    return this.enqueue(async () => {
      const state = await this.snapshot();
      const index = state.instances.findIndex((item) => item.origin === draft.origin);
      const matching = index >= 0 ? state.instances[index] : undefined;
      const instance: SavedInstance = {
        id: matching?.id ?? randomUUID(),
        kind: draft.kind,
        name: draft.name,
        origin: draft.origin,
        createdAt: matching?.createdAt ?? new Date().toISOString(),
        lastOpenedAt: matching?.lastOpenedAt ?? null,
      };
      if (matching) state.instances[index] = instance;
      else state.instances.push(instance);
      await this.persist(state);
      return structuredClone(instance);
    });
  }

  removeInstance(id: string): Promise<DesktopState> {
    return this.update((state) => {
      state.instances = state.instances.filter((instance) => instance.id !== id);
    });
  }

  saveLocalRuntime(settings: LocalRuntimeSettings): Promise<DesktopState> {
    return this.update((state) => {
      state.localRuntime = settings;
    });
  }

  markOpened(id: string): Promise<SavedInstance | null> {
    return this.enqueue(async () => {
      const state = await this.snapshot();
      const instance = state.instances.find((item) => item.id === id);
      if (!instance) return null;
      instance.lastOpenedAt = new Date().toISOString();
      await this.persist(state);
      return structuredClone(instance);
    });
  }
}
