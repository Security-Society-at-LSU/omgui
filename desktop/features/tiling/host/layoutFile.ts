import { randomUUID } from "node:crypto";
import { constants } from "node:fs";
import { mkdir, open, rename, rm, writeFile } from "node:fs/promises";
import type { LayoutState, LoadedLayout } from "../shared/api";
import type { RepairedLayout } from "../shared/wiring";

type LayoutFile = { dataDir: string; path: string; maxBytes: number; parse(bytes: Uint8Array): RepairedLayout | null };

async function readLayoutFile(path: string, maxBytes: number): Promise<Buffer | null> {
  const file = await open(path, constants.O_RDONLY | constants.O_NONBLOCK | constants.O_NOFOLLOW);
  try {
    const stat = await file.stat();
    if (!stat.isFile() || stat.size === 0 || stat.size > maxBytes) return null;
    const bytes = Buffer.allocUnsafe(stat.size + 1);
    let length = 0;
    while (length < bytes.length) {
      const { bytesRead } = await file.read(bytes, length, bytes.length - length);
      if (!bytesRead) break;
      length += bytesRead;
    }
    return length === bytes.length ? null : bytes.subarray(0, length);
  } finally {
    await file.close();
  }
}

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
    bytes = await readLayoutFile(path, maxBytes);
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

export async function saveLayout(dataDir: string, path: string, layout: LayoutState): Promise<void> {
  await mkdir(dataDir, { recursive: true, mode: 0o700 });
  const temp = `${path}.${randomUUID()}.tmp`;
  const file = await open(temp, "wx", 0o600);
  try {
    try {
      await file.writeFile(JSON.stringify(layout));
      await file.sync();
    } finally {
      await file.close();
    }
    await rename(temp, path);
  } catch (error) {
    await rm(temp, { force: true });
    throw error;
  }
}
