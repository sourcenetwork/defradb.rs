import { test } from "node:test";
import assert from "node:assert/strict";
import { qrLines, qrMatrix, qrSvg } from "../lib/qr.ts";

const LAN = "http://192.168.1.20:7700/?t=AbCdEfGhIj";

test("a byte-mode QR carries the address a phone has to open", () => {
  const m = qrMatrix(LAN);
  assert.equal(m.length, 29);
  assert.ok(m.every((row) => row.length === 29));
});

test("the matrix for a LAN address is the one OpenCV decoded back to it", () => {
  assert.deepEqual(
    qrMatrix(LAN).map((row) => row.map((on) => (on ? "1" : "0")).join("")),
    [
      "11111110010011100001101111111",
      "10000010001111010101101000001",
      "10111010111010001011001011101",
      "10111010011100100001101011101",
      "10111010001001110001101011101",
      "10000010010000011101101000001",
      "11111110101010101010101111111",
      "00000000111011001100100000000",
      "11101111101100101110011000100",
      "10011101101100011000001101001",
      "00000010010001001100111110111",
      "01001000100100001110011101010",
      "00000010000010001111001101011",
      "01000101110111001010001101101",
      "00010111010110100100100000011",
      "11101100111011111111010011010",
      "01000011101100101100001000011",
      "01011100001100111110011100101",
      "10110010111001001000110001011",
      "01101101000100011100011101010",
      "10110110001010001110111110000",
      "00000000100111001010100010111",
      "11111110110110100001101011011",
      "10000010101011100111100011011",
      "10111010100100101000111111011",
      "10111010011100111101110011011",
      "10111010101001001011010011101",
      "10000010100100000111110001010",
      "11111110100010001100111001011",
    ],
  );
});

test("the three finder squares sit in three corners, and the fourth corner is not one", () => {
  const m = qrMatrix(LAN);
  const finder = (x0, y0) => {
    for (let y = 0; y < 7; y++) {
      for (let x = 0; x < 7; x++) {
        const edge = x === 0 || x === 6 || y === 0 || y === 6;
        const core = x >= 2 && x <= 4 && y >= 2 && y <= 4;
        if (m[y0 + y][x0 + x] !== (edge || core)) return false;
      }
    }
    return true;
  };
  const n = m.length;
  assert.ok(finder(0, 0));
  assert.ok(finder(n - 7, 0));
  assert.ok(finder(0, n - 7));
  assert.equal(finder(n - 7, n - 7), false);
});

test("a longer address needs a bigger code, and the size stays square and odd", () => {
  const small = qrMatrix("a").length;
  const long = qrMatrix("X".repeat(100)).length;
  assert.equal(small, 21);
  assert.ok(long > small);
  assert.equal(long, qrMatrix("X".repeat(100)).length);
  assert.equal(long % 2, 1);
});

test("a payload the encoder cannot carry fails loudly instead of printing a wrong code", () => {
  assert.throws(() => qrMatrix("X".repeat(109)), /more than this QR encoder carries/);
});

test("the SVG carries a quiet zone, so a phone camera can find the edges", () => {
  const m = qrMatrix("a");
  const svg = qrSvg(m, "Open Folio");
  const side = m.length + 8;
  assert.match(svg, new RegExp(`viewBox="0 0 ${side} ${side}"`));
  assert.match(svg, /<rect width="\d+" height="\d+" fill="#fff"\/>/);
  assert.match(svg, /fill="#000"/);
  assert.match(svg, /aria-label="Open Folio"/);
  const drawn = (svg.match(/M\d+ \d+h1v1h-1z/g) ?? []).length;
  assert.equal(drawn, m.flat().filter(Boolean).length);
});

test("the terminal code is two characters a module, with a margin on every side", () => {
  const m = qrMatrix("a");
  const lines = qrLines(m);
  assert.equal(lines.length, m.length + 8);
  for (const line of lines) {
    assert.equal(line.replace(/\u001b\[\d+m/g, "").length, (m.length + 8) * 2);
  }
  assert.ok(lines[0].includes("\u001b[47m"));
});

test("two renders of the same address are the same code, so a scan always opens the same page", () => {
  assert.deepEqual(qrMatrix(LAN), qrMatrix(LAN));
});
