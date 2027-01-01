import { DatabaseSync, type DatabaseSyncOptions } from "node:sqlite";
import { zstdDecompressSync } from "node:zlib";

export function openDatabase(file: string, options: DatabaseSyncOptions = {}) {
  const db = new DatabaseSync(file, options);
  db.function("unpack", { deterministic: true }, (packed) =>
    zstdDecompressSync(packed as Uint8Array).toString(),
  );
  return db;
}
