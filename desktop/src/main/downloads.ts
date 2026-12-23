import fs from "node:fs";
import path from "node:path";
import type { DownloadStart, Downloading } from "../shared/bridge.ts";

const OPENS = new Set(
  (
    "pdf png jpg jpeg gif webp avif svg bmp tif tiff heic txt md csv tsv json log xml yaml yml html htm " +
    "doc docx odt rtf xls xlsx ods ppt pptx odp epub mp3 wav ogg flac m4a mp4 webm mov mkv zip tar gz tgz xz 7z"
  ).split(" "),
);

export function opens(file: string): boolean {
  return OPENS.has(path.extname(file).slice(1).toLowerCase());
}

export function downloadsFolder(named: string, home: string): string {
  const folder =
    path.resolve(named) === path.resolve(home)
      ? path.join(home, "Downloads")
      : named;
  fs.mkdirSync(folder, { recursive: true });
  return folder;
}

export function freeName(
  folder: string,
  name: string,
  taken: (file: string) => boolean,
): string {
  const clean = path.basename(name).replace(/^\.+$/, "") || "download";
  const { name: stem, ext } = path.parse(clean);
  for (let n = 0; ; n++) {
    const file = path.join(folder, n ? `${stem} (${n})${ext}` : clean);
    if (!taken(file)) return file;
  }
}

export type Arriving = {
  getURL(): string;
  getURLChain(): string[];
  getFilename(): string;
  getReceivedBytes(): number;
  getTotalBytes(): number;
  setSavePath(file: string): void;
  cancel(): void;
  on(event: "updated", heard: () => void): unknown;
  once(event: "done", heard: (e: unknown, how: string) => void): unknown;
};

type Kept = { state: Downloading; item?: Arriving };

export class Downloads {
  private readonly kept = new Map<string, Kept>();
  private readonly wanted: DownloadStart[] = [];
  private readonly folder: () => string;
  private readonly changed: (state: Downloading) => void;

  constructor(folder: () => string, changed: (state: Downloading) => void) {
    this.folder = folder;
    this.changed = changed;
  }

  list(): Downloading[] {
    return [...this.kept.values()].map((k) => k.state);
  }

  start(from: { downloadURL(url: string): void }, wanted: DownloadStart): void {
    if (this.kept.get(wanted.id)?.state.status === "running") return;
    this.wanted.push(wanted);
    from.downloadURL(wanted.url);
  }

  began(item: Arriving): void {
    const url = item.getURLChain()[0] ?? item.getURL();
    const at = this.wanted.findIndex((w) => w.url === url);
    if (at < 0) return;
    const [{ id }] = this.wanted.splice(at, 1);
    const running = [...this.kept.values()]
      .filter((k) => k.state.status === "running")
      .map((k) => k.state.path);
    const file = freeName(
      this.folder(),
      item.getFilename(),
      (f) => running.includes(f) || fs.existsSync(f),
    );
    item.setSavePath(file);
    const say = (status: Downloading["status"]) => {
      const state: Downloading = {
        id,
        status,
        path: file,
        name: path.basename(file),
        opens: opens(file),
        got: item.getReceivedBytes(),
        size: item.getTotalBytes(),
      };
      this.kept.set(id, status === "running" ? { state, item } : { state });
      this.changed(state);
    };
    item.on("updated", () => say("running"));
    item.once("done", (_e, how) =>
      say(
        how === "completed"
          ? "done"
          : how === "cancelled"
            ? "cancelled"
            : "failed",
      ),
    );
    say("running");
  }

  cancel(id: string): void {
    this.kept.get(id)?.item?.cancel();
  }

  file(id: string): string | null {
    const state = this.kept.get(id)?.state;
    if (state?.status !== "done") return null;
    if (fs.existsSync(state.path)) return state.path;
    const gone: Downloading = { ...state, status: "gone" };
    this.kept.set(id, { state: gone });
    this.changed(gone);
    return null;
  }
}
