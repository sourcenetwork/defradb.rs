// A QR Code in byte mode at level L, versions 1 to 5, which covers any LAN address this demo prints.
const ECC_L = 1;
const QUIET = 4;

interface Spec {
  version: number;
  data: number;
  ecc: number;
  align: number[];
}

const SPECS: Spec[] = [
  { version: 1, data: 19, ecc: 7, align: [] },
  { version: 2, data: 34, ecc: 10, align: [6, 18] },
  { version: 3, data: 55, ecc: 15, align: [6, 22] },
  { version: 4, data: 80, ecc: 20, align: [6, 26] },
  { version: 5, data: 108, ecc: 26, align: [6, 30] },
];

const MASKS: ((x: number, y: number) => boolean)[] = [
  (x, y) => (x + y) % 2 === 0,
  (_x, y) => y % 2 === 0,
  (x) => x % 3 === 0,
  (x, y) => (x + y) % 3 === 0,
  (x, y) => (Math.floor(x / 3) + Math.floor(y / 2)) % 2 === 0,
  (x, y) => ((x * y) % 2) + ((x * y) % 3) === 0,
  (x, y) => (((x * y) % 2) + ((x * y) % 3)) % 2 === 0,
  (x, y) => (((x + y) % 2) + ((x * y) % 3)) % 2 === 0,
];

const EXP = new Uint8Array(512);
const LOG = new Uint8Array(256);
for (let i = 0, x = 1; i < 255; i++) {
  EXP[i] = x;
  LOG[x] = i;
  x = (x << 1) ^ (x & 0x80 ? 0x11d : 0);
}
for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255];

const mul = (a: number, b: number) => (a === 0 || b === 0 ? 0 : EXP[LOG[a] + LOG[b]]);

function divisor(degree: number): number[] {
  const out = new Array<number>(degree).fill(0);
  out[degree - 1] = 1;
  let root = 1;
  for (let i = 0; i < degree; i++) {
    for (let j = 0; j < out.length; j++) {
      out[j] = mul(out[j], root);
      if (j + 1 < out.length) out[j] ^= out[j + 1];
    }
    root = mul(root, 2);
  }
  return out;
}

function remainder(data: number[], div: number[]): number[] {
  const out = div.map(() => 0);
  for (const b of data) {
    const factor = b ^ out.shift()!;
    out.push(0);
    for (let i = 0; i < div.length; i++) out[i] ^= mul(div[i], factor);
  }
  return out;
}

function codewords(bytes: Uint8Array, spec: Spec): number[] {
  const out: number[] = [];
  const push = (value: number, len: number) => {
    for (let i = len - 1; i >= 0; i--) out.push((value >>> i) & 1);
  };
  push(0b0100, 4);
  push(bytes.length, 8);
  for (const b of bytes) push(b, 8);
  const room = spec.data * 8;
  push(0, Math.min(4, room - out.length));
  while (out.length % 8) out.push(0);
  const words: number[] = [];
  for (let i = 0; i < out.length; i += 8) {
    let word = 0;
    for (let j = 0; j < 8; j++) word = (word << 1) | out[i + j];
    words.push(word);
  }
  for (let pad = 0xec; words.length < spec.data; pad ^= 0xec ^ 0x11) words.push(pad);
  return words;
}

/** A byte-mode QR matrix: rows of booleans, true where the module is dark. */
export function qrMatrix(text: string): boolean[][] {
  const bytes = new TextEncoder().encode(text);
  const spec = SPECS.find((s) => 12 + bytes.length * 8 <= s.data * 8);
  if (!spec) throw new Error(`${bytes.length} bytes is more than this QR encoder carries`);
  const data = codewords(bytes, spec);
  const ecc = remainder(data, divisor(spec.ecc));
  const stream = [...data, ...ecc].flatMap((w) => [7, 6, 5, 4, 3, 2, 1, 0].map((i) => (w >>> i) & 1));
  let best: boolean[][] | null = null;
  let bestScore = Infinity;
  for (let mask = 0; mask < 8; mask++) {
    const grid = build(spec, stream, mask);
    const score = penalty(grid);
    if (score < bestScore) {
      bestScore = score;
      best = grid;
    }
  }
  return best!;
}

function build(spec: Spec, stream: number[], mask: number): boolean[][] {
  const size = 17 + spec.version * 4;
  const dark = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
  const fixed = Array.from({ length: size }, () => new Array<boolean>(size).fill(false));
  const put = (x: number, y: number, on: boolean) => {
    if (x >= 0 && x < size && y >= 0 && y < size) {
      dark[y][x] = on;
      fixed[y][x] = true;
    }
  };

  const finder = (x0: number, y0: number) => {
    for (let dy = -1; dy <= 7; dy++) {
      for (let dx = -1; dx <= 7; dx++) {
        const d = Math.max(Math.abs(dx - 3), Math.abs(dy - 3));
        put(x0 + dx, y0 + dy, d !== 2 && d !== 4);
      }
    }
  };
  finder(0, 0);
  finder(size - 7, 0);
  finder(0, size - 7);

  for (let i = 0; i < spec.align.length; i++) {
    for (let j = 0; j < spec.align.length; j++) {
      const corner = (i === 0 && j === 0) || (i === 0 && j === spec.align.length - 1) || (i === spec.align.length - 1 && j === 0);
      if (corner) continue;
      for (let dy = -2; dy <= 2; dy++) {
        for (let dx = -2; dx <= 2; dx++) {
          put(spec.align[j] + dx, spec.align[i] + dy, Math.max(Math.abs(dx), Math.abs(dy)) !== 1);
        }
      }
    }
  }

  for (let i = 0; i < size; i++) {
    if (!fixed[6][i]) put(i, 6, i % 2 === 0);
    if (!fixed[i][6]) put(6, i, i % 2 === 0);
  }

  const format = (bits: number) => {
    for (let i = 0; i <= 5; i++) put(8, i, bit(bits, i));
    put(8, 7, bit(bits, 6));
    put(8, 8, bit(bits, 7));
    put(7, 8, bit(bits, 8));
    for (let i = 9; i < 15; i++) put(14 - i, 8, bit(bits, i));
    for (let i = 0; i < 8; i++) put(size - 1 - i, 8, bit(bits, i));
    for (let i = 8; i < 15; i++) put(8, size - 15 + i, bit(bits, i));
    put(8, size - 8, true);
  };

  let seed = (ECC_L << 3) | mask;
  for (let i = 0; i < 10; i++) seed = (seed << 1) ^ ((seed >>> 9) * 0x537);
  format(((ECC_L << 3 | mask) << 10 | seed) ^ 0x5412);

  let at = 0;
  for (let right = size - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let vert = 0; vert < size; vert++) {
      for (let j = 0; j < 2; j++) {
        const x = right - j;
        const up = (right + 1) & 2 ? false : true;
        const y = up ? size - 1 - vert : vert;
        if (fixed[y][x]) continue;
        dark[y][x] = (stream[at++] ?? 0) === 1;
      }
    }
  }

  const rule = MASKS[mask];
  for (let y = 0; y < size; y++) {
    for (let x = 0; x < size; x++) if (!fixed[y][x] && rule(x, y)) dark[y][x] = !dark[y][x];
  }
  return dark;
}

const bit = (value: number, i: number) => ((value >>> i) & 1) !== 0;

function penalty(grid: boolean[][]): number {
  const size = grid.length;
  let score = 0;
  const runs = (get: (i: number) => boolean) => {
    let run = 1;
    for (let i = 1; i < size; i++) {
      if (get(i) === get(i - 1)) {
        run++;
        if (run === 5) score += 3;
        else if (run > 5) score += 1;
      } else run = 1;
    }
  };
  for (let i = 0; i < size; i++) {
    runs((j) => grid[i][j]);
    runs((j) => grid[j][i]);
  }

  for (let y = 0; y < size - 1; y++) {
    for (let x = 0; x < size - 1; x++) {
      const v = grid[y][x];
      if (v === grid[y][x + 1] && v === grid[y + 1][x] && v === grid[y + 1][x + 1]) score += 3;
    }
  }

  const FINDER = [true, false, true, true, true, false, true];
  const matches = (get: (i: number) => boolean, at: number, offset: number) => {
    for (let i = 0; i < 7; i++) {
      const j = at + i - offset;
      if (j < 0 || j >= size) return false;
      if (get(j) !== FINDER[i]) return false;
    }
    return true;
  };
  const clear = (get: (i: number) => boolean, at: number, from: number, to: number) => {
    for (let j = from; j < to; j++) {
      const k = at + j;
      if (k >= 0 && k < size && get(k)) return false;
    }
    return true;
  };
  for (let i = 0; i < size; i++) {
    for (let at = 0; at < size; at++) {
      for (const [get] of [
        [(j: number) => grid[i][j]],
        [(j: number) => grid[j][i]],
      ] as [(j: number) => boolean][]) {
        if (matches(get, at, 0) && clear(get, at, -4, 0)) score += 40;
        if (matches(get, at, 0) && clear(get, at, 7, 11)) score += 40;
      }
    }
  }

  let on = 0;
  for (const row of grid) for (const v of row) if (v) on++;
  const percent = (on * 100) / (size * size);
  score += Math.floor(Math.abs(percent - 50) / 5) * 10;
  return score;
}

/** The matrix as an SVG, white margin included so a phone camera can find its edges. */
export function qrSvg(matrix: boolean[][], label: string): string {
  const n = matrix.length;
  const side = n + QUIET * 2;
  let path = "";
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) if (matrix[y][x]) path += `M${x + QUIET} ${y + QUIET}h1v1h-1z`;
  }
  return `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 ${side} ${side}" shape-rendering="crispEdges" role="img" aria-label="${label}"><rect width="${side}" height="${side}" fill="#fff"/><path d="${path}" fill="#000"/></svg>`;
}

/** The matrix as terminal lines, two characters to a module so a camera sees squares. */
export function qrLines(matrix: boolean[][]): string[] {
  const n = matrix.length;
  const width = n + QUIET * 2;
  const out: string[] = [];
  for (let y = 0; y < width; y++) {
    let line = "";
    for (let x = 0; x < width; x++) {
      const on = y >= QUIET && y < QUIET + n && x >= QUIET && x < QUIET + n && matrix[y - QUIET][x - QUIET];
      line += on ? "\u001b[40m  " : "\u001b[47m  ";
    }
    out.push(`${line}\u001b[0m`);
  }
  return out;
}
