import { randomUUID } from "node:crypto";
import { rename, writeFile } from "node:fs/promises";
import { readPrivateFile, replacePrivateFile } from "../../../app/host/api";
import type { LayoutState, LoadedLayout } from "../shared/api";
import type { RepairedLayout } from "../shared/wiring";

type LayoutFile = { dataDir: string; path: string; maxBytes: number; parse(bytes: Uint8Array): RepairedLayout | null };

function backupPath(path: string, reason: string): string {
  return `${path}.${reason}-${new Date().toISOString().replace(/[:.]/g, "-")}-${randomUUID().slice(0, 8)}`;
}

async function moveAside(path: string): Promise<string | null> {
  const backup = backupPath(path, "invalid");
  try {
    await rename(path, backup);
    return backup;
  } catch (error) {
    console.warn("Unable to move the unreadable Electron layout aside:", error);
    return null;
  }
}

async function keepCopy(path: string, bytes: Uint8Array): Promise<string | null> {
  const backup = backupPath(path, "before-repair");
  try {
    await writeFile(backup, bytes, { flag: "wx", mode: 0o600 });
    return backup;
  } catch (error) {
    console.warn("Unable to keep a copy of the Electron layout:", error);
    return null;
  }
}

export async function loadLayout({ dataDir, path, maxBytes, parse }: LayoutFile): Promise<LoadedLayout> {
  let bytes: Buffer | null = null;
  try {
    bytes = await readPrivateFile(path, maxBytes, data => data);
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return { layout: null, recovery: null };
    console.warn("Unable to read the Electron layout:", error);
  }
  const parsed = bytes && parse(bytes);
  if (!bytes || !parsed) return { layout: null, recovery: { kind: "unreadable", backup: await moveAside(path) } };
  if (!parsed.repaired) return { layout: parsed.layout, recovery: null };
  const backup = await keepCopy(path, bytes);
  if (backup) {
    await saveLayout(dataDir, path, parsed.layout).catch(error => console.warn("Unable to save the repaired Electron layout:", error));
  }
  return { layout: parsed.layout, recovery: { kind: "repaired", backup } };
}

export function saveLayout(dataDir: string, path: string, layout: LayoutState): Promise<void> {
  return replacePrivateFile(dataDir, path, "sync", () => JSON.stringify(layout));
}
