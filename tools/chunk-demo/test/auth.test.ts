import { test } from "node:test";
import assert from "node:assert/strict";
import {
  authorized,
  exposed,
  isToken,
  lanAddresses,
  makeToken,
  presented,
  readCookies,
  shareUrls,
  tokenCookie,
} from "../lib/auth.ts";

const interfaces = {
  lo0: [{ address: "127.0.0.1", family: "IPv4", internal: true, netmask: "255.0.0.0", mac: "00:00:00:00:00:00", cidr: "127.0.0.1/8" }],
  en0: [{ address: "192.168.1.20", family: "IPv4", internal: false, netmask: "255.255.255.0", mac: "aa:bb:cc:dd:ee:ff", cidr: "192.168.1.20/24" }],
  en1: [
    { address: "fe80::1", family: "IPv6", internal: false, netmask: "ffff:ffff:ffff:ffff::", mac: "aa:bb:cc:dd:ee:00", cidr: "fe80::1/64", scopeid: 5 },
    { address: "10.0.0.7", family: "IPv4", internal: false, netmask: "255.0.0.0", mac: "aa:bb:cc:dd:ee:00", cidr: "10.0.0.7/8" },
  ],
  utun0: [],
} as any;

test("only a host that is not loopback reaches another machine", () => {
  for (const host of ["127.0.0.1", "::1", "localhost", ""]) assert.equal(exposed(host), false, host);
  for (const host of ["0.0.0.0", "::", "192.168.1.20"]) assert.equal(exposed(host), true, host);
});

test("the phone addresses are the IPv4 ones, with loopback and IPv6 left out", () => {
  assert.deepEqual(lanAddresses(interfaces), ["192.168.1.20", "10.0.0.7"]);
  assert.deepEqual(lanAddresses({}), []);
  assert.deepEqual(lanAddresses({ lo0: interfaces.lo0 }), []);
});

test("a wildcard host hands the phone every real address, and a named one only itself", () => {
  const addresses = ["192.168.1.20", "10.0.0.7"];
  assert.deepEqual(shareUrls("0.0.0.0", 7700, addresses), [
    "http://192.168.1.20:7700/",
    "http://10.0.0.7:7700/",
  ]);
  assert.deepEqual(shareUrls("192.168.1.20", 7700, addresses), ["http://192.168.1.20:7700/"]);
  assert.deepEqual(shareUrls("127.0.0.1", 7700, []), ["http://127.0.0.1:7700/"]);
});

test("a shared link carries the token, so opening it needs nothing typed", () => {
  assert.deepEqual(shareUrls("0.0.0.0", 7700, ["192.168.1.20"], "Ab-C_d"), ["http://192.168.1.20:7700/?t=Ab-C_d"]);
});

test("each start makes a new token, and it survives a URL and a cookie unchanged", () => {
  const a = makeToken();
  const b = makeToken();
  assert.notEqual(a, b);
  assert.ok(isToken(a), a);
  assert.equal(decodeURIComponent(encodeURIComponent(a)), a);
  assert.equal(makeToken(3).length >= 4, true);
});

test("a token of the wrong shape is refused before it is compared", () => {
  for (const bad of ["", "ab", "has space", "semi;colon", "x".repeat(65), null, undefined, 7]) {
    assert.equal(isToken(bad), false, String(bad));
  }
});

test("the token in the URL is the one that works on the first visit", () => {
  const token = makeToken();
  assert.equal(authorized(presented(new URLSearchParams(`t=${token}`), undefined), token), true);
});

test("the cookie left by the first visit is the token on every visit after it", () => {
  const token = makeToken();
  const cookie = tokenCookie(token);
  assert.match(cookie, /^folio_token=/);
  assert.match(cookie, /HttpOnly/);
  assert.match(cookie, /SameSite=Lax/);
  assert.equal(authorized(presented(new URLSearchParams(""), cookie), token), true);
});

test("a missing, wrong or stale token gets nothing", () => {
  const token = makeToken();
  assert.equal(authorized(presented(new URLSearchParams(""), undefined), token), false);
  assert.equal(authorized(presented(new URLSearchParams("t=nope"), undefined), token), false);
  assert.equal(authorized(presented(new URLSearchParams(""), "folio_token=nope"), token), false);
  assert.equal(authorized(presented(new URLSearchParams("t="), ""), token), false);
});

test("other cookies beside the token are neither read as it nor dropped", () => {
  const cookies = readCookies("theme=dark; folio_token=abc-123; size=large");
  assert.equal(cookies.get("folio_token"), "abc-123");
  assert.equal(cookies.get("theme"), "dark");
  assert.deepEqual([...readCookies(undefined)], []);
  assert.deepEqual([...readCookies("garbage; =x; folio_token=%E0%A4%A")].map(([k]) => k), []);
});

test("a URL token wins over a stale cookie", () => {
  const token = makeToken();
  const stale = `folio_token=${makeToken()}`;
  assert.equal(authorized(presented(new URLSearchParams(`t=${token}`), stale), token), true);
});
