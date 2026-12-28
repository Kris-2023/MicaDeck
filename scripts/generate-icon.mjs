// Regenerate assets/micadeck.ico with Node.js 22.2+ and no packages.
// Every tray size is rendered directly to keep tile edges on the pixel grid.
import { mkdirSync, writeFileSync } from 'node:fs';
import { crc32, deflateSync } from 'node:zlib';

const sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256];
const samples = 8;

function roundedSquare(x, y, half, radius) {
  const dx = Math.max(0, Math.abs(x) - half + radius);
  const dy = Math.max(0, Math.abs(y) - half + radius);
  return dx * dx + dy * dy <= radius * radius;
}

function render(n) {
  const rgba = Buffer.alloc(n * n * 4);
  const margin = Math.round(n * 0.19);
  const gap = Math.max(1, Math.round(n * 0.052));
  const half = (n / 2 - margin - gap) / 2;
  const center = gap + half;
  const offset = center + n * 0.018;
  const radius = n * 0.47;

  // Coordinates are measured from the centre of the icon.
  function shade(x, y) {
    const edge = (x / radius) ** 4 + (y / radius) ** 4;
    if (edge > 1) return null;

    if (x > 0 && y < 0) {
      // Rotate the lifted mint tile through 45 degrees.
      const u = (x + y) * Math.SQRT1_2;
      const v = (x - y - 2 * offset) * Math.SQRT1_2;
      if (roundedSquare(u, v, half * 0.97, half * 0.42)) return [146, 255, 213];
    } else if (roundedSquare(
      Math.abs(x) - center, Math.abs(y) - center, half, half * 0.48,
    )) {
      return [251, 255, 254];
    }

    // Dark jade body with a narrow illuminated upper rim.
    const light = -(0.65 * x + 1.3 * y) / n;
    const rim = Math.max(0, edge - 0.77) * Math.max(0, light) * 190;
    return [11 + light * 11 + rim, 121 + light * 65 + rim, 104 + light * 51 + rim];
  }

  for (let j = 0; j < n; j++) {
    for (let i = 0; i < n; i++) {
      let r = 0, g = 0, b = 0, covered = 0;
      for (let v = 0; v < samples; v++) {
        for (let u = 0; u < samples; u++) {
          const pixel = shade(i + (u + 0.5) / samples - n / 2, j + (v + 0.5) / samples - n / 2);
          if (!pixel) continue;
          r += pixel[0];
          g += pixel[1];
          b += pixel[2];
          covered++;
        }
      }
      if (covered) {
        rgba.set([r, g, b].map(c => Math.round(c / covered)), 4 * (j * n + i));
        rgba[4 * (j * n + i) + 3] = Math.round(255 * covered / (samples * samples));
      }
    }
  }
  return rgba;
}

// Classic ICO frames have bottom-up BGRA pixels followed by a 1-bit AND mask.
function dib(n, rgba) {
  const stride = Math.ceil(n / 32) * 4;
  const data = Buffer.alloc(40 + rgba.length + n * stride);
  data.writeUInt32LE(40, 0);
  data.writeUInt32LE(n, 4);
  data.writeUInt32LE(n * 2, 8);
  data.writeUInt16LE(1, 12);
  data.writeUInt16LE(32, 14);
  for (let j = 0; j < n; j++) {
    for (let i = 0; i < n; i++) {
      const p = ((n - j - 1) * n + i) * 4;
      const alpha = rgba[p + 3];
      data.set([rgba[p + 2], rgba[p + 1], rgba[p], alpha], 40 + (j * n + i) * 4);
      if (!alpha) data[40 + rgba.length + j * stride + (i >> 3)] |= 128 >> (i & 7);
    }
  }
  return data;
}

// Compress larger Explorer icons so they take little space in the executable.
function png(n, rgba) {
  function chunk(type, data) {
    const out = Buffer.alloc(12 + data.length);
    out.writeUInt32BE(data.length);
    out.write(type, 4);
    data.copy(out, 8);
    out.writeUInt32BE(crc32(out.subarray(4, -4)), out.length - 4);
    return out;
  }
  const header = Buffer.alloc(13);
  header.writeUInt32BE(n);
  header.writeUInt32BE(n, 4);
  header.set([8, 6], 8);
  const rows = Buffer.alloc(n * (1 + n * 4));
  for (let j = 0; j < n; j++) {
    rgba.copy(rows, j * (1 + n * 4) + 1, j * n * 4, (j + 1) * n * 4);
  }
  return Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR', header),
    chunk('IDAT', deflateSync(rows, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

const index = Buffer.alloc(6 + sizes.length * 16);
index.writeUInt16LE(1, 2);
index.writeUInt16LE(sizes.length, 4);
let offset = index.length;
const frames = sizes.map((n, i) => {
  const frame = (n <= 64 ? dib : png)(n, render(n));
  const entry = 6 + i * 16;
  index[entry] = index[entry + 1] = n % 256;
  index.writeUInt16LE(1, entry + 4);
  index.writeUInt16LE(32, entry + 6);
  index.writeUInt32LE(frame.length, entry + 8);
  index.writeUInt32LE(offset, entry + 12);
  offset += frame.length;
  return frame;
});

mkdirSync(new URL('../assets/', import.meta.url), { recursive: true });
writeFileSync(new URL('../assets/micadeck.ico', import.meta.url), Buffer.concat([index, ...frames]));
