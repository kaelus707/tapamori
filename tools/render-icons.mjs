// Renders the five app icons (assets/icons/*.svg) into the files the EXE and the web UI embed:
//   web/app-icons/<value>-{180,192,512}.png  opaque RGB tiles (home-screen icons)
//   assets/icons/<value>.ico                 tray icons, 16..48
//   assets/tapamori.ico                      EXE icon (Gate), 16..256
// Usage: node tools/render-icons.mjs   (needs Chrome or Edge; run by hand when a drawing changes)
import { execFileSync } from 'node:child_process';
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import zlib from 'node:zlib';

const root = resolve(dirname(fileURLToPath(import.meta.url)), '..');
const values = ['leaf', 'flower', 'gate', 'tap', 'seal'];
const TRAY = [16, 20, 24, 32, 40, 48];
const EXE = [16, 20, 24, 32, 40, 48, 64, 128, 256];
const TILES = [180, 192, 512];
const browser = [
  'C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe',
  'C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe',
].find(existsSync);
if (!browser) throw new Error('Chrome or Edge not found');

// ---- PNG decode/encode (8-bit, non-interlaced, RGB or RGBA) ----
const crcTable = Array.from({ length: 256 }, (_, n) => {
  let c = n;
  for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
  return c >>> 0;
});
const crc32 = (b) => {
  let c = 0xffffffff;
  for (const x of b) c = crcTable[(c ^ x) & 255] ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
};

function decodePng(buf) {
  let off = 8, w, h, ct;
  const idat = [];
  while (off < buf.length) {
    const len = buf.readUInt32BE(off), type = buf.toString('latin1', off + 4, off + 8);
    const data = buf.subarray(off + 8, off + 8 + len);
    if (type === 'IHDR') {
      w = data.readUInt32BE(0); h = data.readUInt32BE(4); ct = data[9];
      if (data[8] !== 8 || data[12] !== 0 || (ct !== 2 && ct !== 6)) throw new Error('unsupported PNG');
    } else if (type === 'IDAT') idat.push(data);
    off += 12 + len;
  }
  const bpp = ct === 6 ? 4 : 3, stride = w * bpp;
  const raw = zlib.inflateSync(Buffer.concat(idat));
  const px = Buffer.alloc(h * stride);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)];
    for (let i = 0; i < stride; i++) {
      const x = raw[y * (stride + 1) + 1 + i];
      const a = i >= bpp ? px[y * stride + i - bpp] : 0;
      const b = y ? px[(y - 1) * stride + i] : 0;
      const c = y && i >= bpp ? px[(y - 1) * stride + i - bpp] : 0;
      const p = a + b - c, pa = Math.abs(p - a), pb = Math.abs(p - b), pc = Math.abs(p - c);
      const pred = [0, a, b, (a + b) >> 1, pa <= pb && pa <= pc ? a : pb <= pc ? b : c][f];
      px[y * stride + i] = (x + pred) & 255;
    }
  }
  return { w, h, bpp, px };
}

function encodePng({ w, h, bpp, px }) {
  const stride = w * bpp, raw = Buffer.alloc(h * (stride + 1));
  for (let y = 0; y < h; y++) px.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride); // filter 0
  const chunk = (type, data) => {
    const t = Buffer.from(type, 'latin1'), out = Buffer.alloc(12 + data.length);
    out.writeUInt32BE(data.length, 0); t.copy(out, 4); data.copy(out, 8);
    out.writeUInt32BE(crc32(Buffer.concat([t, data])), 8 + data.length);
    return out;
  };
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0); ihdr.writeUInt32BE(h, 4); ihdr[8] = 8; ihdr[9] = bpp === 4 ? 6 : 2;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk('IHDR', ihdr),
    chunk('IDAT', zlib.deflateSync(raw, { level: 9 })), chunk('IEND', Buffer.alloc(0))]);
}

function crop(img, x0, y0, w, h) {
  const px = Buffer.alloc(w * h * img.bpp);
  for (let y = 0; y < h; y++)
    img.px.copy(px, y * w * img.bpp, ((y0 + y) * img.w + x0) * img.bpp, ((y0 + y) * img.w + x0 + w) * img.bpp);
  return { w, h, bpp: img.bpp, px };
}

function ico(pngs) { // pngs: [{size, data}]
  const head = Buffer.alloc(6 + 16 * pngs.length);
  head.writeUInt16LE(1, 2); head.writeUInt16LE(pngs.length, 4);
  let off = head.length;
  pngs.forEach(({ size, data }, i) => {
    const e = 6 + 16 * i;
    head[e] = head[e + 1] = size === 256 ? 0 : size;
    head.writeUInt16LE(1, e + 4); head.writeUInt16LE(32, e + 6);
    head.writeUInt32LE(data.length, e + 8); head.writeUInt32LE(off, e + 12);
    off += data.length;
  });
  return Buffer.concat([head, ...pngs.map((p) => p.data)]);
}

// ---- render: one page per icon, every size at a known offset, one screenshot ----
const tmp = mkdtempSync(join(tmpdir(), 'tapamori-icons-'));
const PAD = 8, MARK_SIZES = EXE; // the mark row holds the largest set; tray sizes are a subset
function shot(value) {
  const markUrl = pathToFileURL(join(root, 'assets', 'icons', `${value}.svg`)).href;
  const tileUrl = pathToFileURL(join(root, 'assets', 'icons', `${value}-tile.svg`)).href;
  const rects = []; // {kind, size, x, y}
  let x = PAD;
  for (const s of MARK_SIZES) { rects.push({ kind: 'mark', size: s, x, y: PAD }); x += s + PAD; }
  const tileY = PAD + 256 + PAD, W = Math.max(x, PAD + TILES.reduce((a, s) => a + s + PAD, 0));
  x = PAD;
  for (const s of TILES) { rects.push({ kind: 'tile', size: s, x, y: tileY }); x += s + PAD; }
  const H = tileY + 512 + PAD;
  const imgs = rects.map((r) => `<img src="${r.kind === 'mark' ? markUrl : tileUrl}" style="left:${r.x}px;top:${r.y}px;width:${r.size}px;height:${r.size}px">`).join('');
  const page = join(tmp, `${value}.html`), out = join(tmp, `${value}.png`);
  writeFileSync(page, `<!doctype html><meta charset="utf-8"><style>html,body{margin:0;background:transparent}img{position:absolute}</style>${imgs}`);
  execFileSync(browser, ['--headless', '--disable-gpu', '--hide-scrollbars', '--force-device-scale-factor=1',
    '--default-background-color=00000000', `--user-data-dir=${join(tmp, 'profile')}`,
    `--window-size=${W},${H}`, `--screenshot=${out}`, pathToFileURL(page).href], { stdio: 'ignore' });
  const full = decodePng(readFileSync(out));
  if (full.bpp !== 4) throw new Error('screenshot has no alpha channel');
  return { full, rects };
}

try {
  for (const value of values) {
    const { full, rects } = shot(value);
    const cut = (r) => crop(full, r.x, r.y, r.size, r.size);
    const marks = (sizes) => ico(sizes.map((size) => ({ size, data: encodePng(cut(rects.find((r) => r.kind === 'mark' && r.size === size))) })));
    writeFileSync(join(root, 'assets', 'icons', `${value}.ico`), marks(TRAY));
    if (value === 'gate') writeFileSync(join(root, 'assets', 'tapamori.ico'), marks(EXE));
    for (const size of TILES) {
      const t = cut(rects.find((r) => r.kind === 'tile' && r.size === size));
      const rgb = Buffer.alloc(size * size * 3);
      for (let i = 0; i < size * size; i++) {
        if (t.px[i * 4 + 3] !== 255) throw new Error(`${value}-${size}: tile pixel not opaque`);
        t.px.copy(rgb, i * 3, i * 4, i * 4 + 3);
      }
      writeFileSync(join(root, 'web', 'app-icons', `${value}-${size}.png`), encodePng({ w: size, h: size, bpp: 3, px: rgb }));
    }
    console.log('rendered', value);
  }
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
