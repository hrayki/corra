import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

const state = process.argv[2];
if (!state) {
  console.error("usage: node scripts/dev/fake-phone.ts STATE_DIR");
  process.exit(2);
}

const bin = path.join(state, "bin");
const png = path.join(state, "phone.png");
const log = path.join(state, "phone-adb.log");
const home = path.join(state, "home-phone");
fs.mkdirSync(bin, { recursive: true });
fs.mkdirSync(path.join(home, ".corra"), { recursive: true });
fs.writeFileSync(path.join(home, ".corra", "scrcpy-server-v5.0.1"), "");

const width = 360;
const height = 800;
const raw = Buffer.alloc((width * 3 + 1) * height);
const set = (x: number, y: number, r: number, g: number, b: number) => {
  if (x < 0 || y < 0 || x >= width || y >= height) return;
  const i = y * (width * 3 + 1) + 1 + x * 3;
  raw[i] = r;
  raw[i + 1] = g;
  raw[i + 2] = b;
};
const rect = (
  x: number,
  y: number,
  w: number,
  h: number,
  r: number,
  g: number,
  b: number,
  radius = 0,
) => {
  for (let yy = y; yy < y + h; yy++) {
    for (let xx = x; xx < x + w; xx++) {
      if (radius) {
        const dx = Math.max(x + radius - xx, xx - (x + w - 1 - radius), 0);
        const dy = Math.max(y + radius - yy, yy - (y + h - 1 - radius), 0);
        if (dx * dx + dy * dy > radius * radius) continue;
      }
      set(xx, yy, r, g, b);
    }
  }
};
for (let y = 0; y < height; y++) {
  const t = y / height;
  const r = Math.round(24 + 34 * (1 - t));
  const g = Math.round(38 + 44 * (1 - t));
  const b = Math.round(64 + 70 * (1 - t));
  for (let x = 0; x < width; x++) set(x, y, r, g, b);
}
rect(0, 0, width, 34, 15, 23, 42);
rect(275, 11, 58, 12, 52, 62, 84, 6);
rect(20, 10, 52, 13, 235, 238, 246, 6);
const icons = [
  [34, 92, 220, 90, 86],
  [124, 92, 86, 178, 132],
  [214, 92, 238, 170, 74],
  [304, 92, 84, 152, 226],
  [34, 240, 154, 112, 224],
  [124, 240, 234, 106, 138],
  [214, 240, 78, 196, 206],
  [304, 240, 236, 194, 84],
];
for (const [x, y, r, g, b] of icons) {
  rect(x, y, 62, 62, r, g, b, 16);
  rect(x + 10, y + 10, 42, 42, 255, 255, 255, 10);
}
rect(54, 350, 252, 124, 255, 255, 255, 18);
rect(72, 370, 118, 16, 42, 52, 74, 6);
rect(72, 398, 204, 10, 150, 158, 174, 5);
rect(72, 420, 162, 10, 178, 184, 198, 5);
rect(28, 690, width - 56, 76, 255, 255, 255, 28);
for (let i = 0; i < 4; i++)
  rect(52 + i * 72, 704, 44, 44, 92 + i * 32, 120, 190 - i * 24, 12);
rect(132, 782, 96, 10, 226, 232, 242, 5);
for (let y = 0; y < height; y++) raw[y * (width * 3 + 1)] = 0;

const crcTable = new Int32Array(256);
for (let n = 0; n < 256; n++) {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  crcTable[n] = c;
}
const crc = (data: Buffer) => {
  let c = -1;
  for (const byte of data) c = crcTable[(c ^ byte) & 0xff] ^ (c >>> 8);
  return (c ^ -1) >>> 0;
};
const chunk = (type: string, data: Buffer) => {
  const head = Buffer.alloc(4);
  head.writeUInt32BE(data.length);
  const body = Buffer.concat([Buffer.from(type), data]);
  const tail = Buffer.alloc(4);
  tail.writeUInt32BE(crc(body));
  return Buffer.concat([head, body, tail]);
};
const ihdr = Buffer.alloc(13);
ihdr.writeUInt32BE(width, 0);
ihdr.writeUInt32BE(height, 4);
ihdr[8] = 8;
ihdr[9] = 2;
const pngBytes = Buffer.concat([
  Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]),
  chunk("IHDR", ihdr),
  chunk("IDAT", zlib.deflateSync(raw)),
  chunk("IEND", Buffer.alloc(0)),
]);
fs.writeFileSync(png, pngBytes);

const sh = (value: string) => `'${value.replaceAll("'", "'\\''")}'`;
const xml =
  '<hierarchy><node text="Phone" content-desc="" hint="" class="android.widget.TextView" resource-id="com.android.launcher:id/title" clickable="false" bounds="[60,660][300,700]" /><node text="Settings" content-desc="" hint="" class="android.widget.Button" resource-id="com.android.settings:id/app" clickable="true" bounds="[180,180][240,260]" /></hierarchy>';
fs.writeFileSync(
  path.join(bin, "adb"),
  `#!/bin/sh
printf '%s\\n' "$*" >> ${sh(log)}
case "$*" in
  "-e shell wm size"*) echo "Physical size: ${width * 2}x${height * 2}";;
  "-e exec-out screencap -p") cat ${sh(png)};;
  "-e exec-out uiautomator"*) printf '%s' ${sh(xml)};;
  "-e install"*|"-e install-multiple"*) echo "Success";;
  "-e shell getprop init.svc.bootanim"*) echo "stopped";;
  "-e shell dumpsys window"*) echo "mCurrentFocus=Window{abc u0 com.android.launcher3/.Launcher}";;
  "-e forward tcp:0"*) echo "forwarding is not available" >&2; exit 1;;
  "-e forward --remove"*) exit 0;;
  *) exit 0;;
esac
`,
  { mode: 0o755 },
);
fs.chmodSync(path.join(bin, "adb"), 0o755);
fs.writeFileSync(
  path.join(bin, "android-wait"),
  `#!/bin/sh
printf 'wait %s\\n' "$*" >> ${sh(log)}
`,
  { mode: 0o755 },
);
fs.chmodSync(path.join(bin, "android-wait"), 0o755);
