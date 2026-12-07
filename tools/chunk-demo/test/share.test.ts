import { test } from "node:test";
import assert from "node:assert/strict";
import { isQrSvg, phonePanel } from "../ui/app/share.js";
import { qrMatrix, qrSvg } from "../lib/qr.ts";

const LAN = "http://192.168.1.20:7700/?t=AbCdEfGhIj";
const code = qrSvg(qrMatrix(LAN), "Open Folio on your phone");

test("the panel carries the address, the code and the link to copy", () => {
  const html = phonePanel({ urls: [LAN], qr: code });
  assert.match(html, /Open on your phone/);
  assert.ok(html.includes(`href="${LAN}"`));
  assert.ok(html.includes(code));
  assert.ok(html.includes(`data-url="${LAN}"`));
});

test("a loopback run has no phone panel, since the phone could not reach it", () => {
  assert.equal(phonePanel({ urls: [], qr: "" }), "");
});

test("a share the server never answered is left blank instead of throwing", () => {
  assert.equal(phonePanel(null), "");
  assert.equal(phonePanel(undefined), "");
  assert.equal(phonePanel({}), "");
  assert.equal(phonePanel({ urls: "not a list" }), "");
  assert.equal(phonePanel({ urls: [""] }), "");
});

test("every address the server printed is listed, and the first is the one copied", () => {
  const html = phonePanel({ urls: [LAN, "http://10.0.0.7:7700/?t=AbCdEfGhIj"], qr: code });
  assert.equal(html.match(/<li>/g)?.length, 2);
  assert.ok(html.includes(`data-url="${LAN}"`));
});

test("an address or a code that carries markup is escaped or dropped, never run", () => {
  const evil = `http://x/"><script>alert(1)</script>`;
  const html = phonePanel({ urls: [evil], qr: "<svg onload=alert(1)></svg>" });
  assert.ok(!html.includes("<script>"));
  assert.ok(!html.includes("onload="));
  assert.ok(html.includes("&quot;"));
});

test("only a shape the encoder could have written is trusted as a code", () => {
  assert.equal(isQrSvg(code), true);
  for (const bad of ["", null, "<svg ", "<svg onload=x></svg>", `<svg><script></script></svg>`, `<svg href="x"></svg>`, "<div></div>"]) {
    assert.equal(isQrSvg(bad), false, String(bad));
  }
});
