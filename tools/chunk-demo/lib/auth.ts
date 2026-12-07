// A phone on the Wi-Fi reaches the same server, so a token the terminal prints stands in for a login.
import { randomBytes, timingSafeEqual } from "node:crypto";
import { networkInterfaces, type NetworkInterfaceInfo } from "node:os";

export const TOKEN_PARAM = "t";
export const COOKIE_NAME = "folio_token";
// A bookmark that opens the library keeps working for a month; the token changes only on a restart.
const COOKIE_AGE = 60 * 60 * 24 * 30;
const TOKEN_CHARS = /^[A-Za-z0-9_-]{4,64}$/;

export type Interfaces = NodeJS.Dict<NetworkInterfaceInfo[]>;

/** A fresh token per start: the whole point is that it is not guessable from a previous run. */
export function makeToken(bytes = 9): string {
  return randomBytes(bytes).toString("base64url");
}

/** Only the shape is checked here, so a token from a stale URL is cheap to reject. */
export function isToken(value: unknown): value is string {
  return typeof value === "string" && TOKEN_CHARS.test(value);
}

function same(a: string, b: string): boolean {
  const [x, y] = [Buffer.from(a), Buffer.from(b)];
  return x.length === y.length && timingSafeEqual(x, y);
}

/** A `?t=` first visit and a cookie on every visit after it are the same question: does this client hold the token. */
export function authorized(given: Map<string, string>, expected: string): boolean {
  const held = given.get(TOKEN_PARAM) ?? given.get(COOKIE_NAME) ?? "";
  return isToken(held) && same(held, expected);
}

/** `a=1; folio_token=x` to a map; a value that is not valid encoding is dropped rather than thrown. */
export function readCookies(header: string | undefined): Map<string, string> {
  const out = new Map<string, string>();
  for (const part of String(header ?? "").split(";")) {
    const at = part.indexOf("=");
    if (at < 0) continue;
    const name = part.slice(0, at).trim();
    const raw = part.slice(at + 1).trim();
    if (!name) continue;
    try {
      out.set(name, decodeURIComponent(raw));
    } catch {
      // A cookie we cannot read is a cookie we do not have.
    }
  }
  return out;
}

/** The token a request carries, from the URL it was opened with or the cookie left by an earlier one. */
export function presented(tokenParams: URLSearchParams, cookieHeader: string | undefined): Map<string, string> {
  const out = readCookies(cookieHeader);
  const fromUrl = tokenParams.get(TOKEN_PARAM);
  if (fromUrl) out.set(TOKEN_PARAM, fromUrl);
  return out;
}

export function tokenCookie(token: string): string {
  return `${COOKIE_NAME}=${encodeURIComponent(token)}; Path=/; Max-Age=${COOKIE_AGE}; SameSite=Lax; HttpOnly`;
}

const LOOPBACK = new Set(["", "127.0.0.1", "::1", "localhost"]);

/** Anything but loopback can be reached by another machine, and only then does the token matter. */
export function exposed(host: string): boolean {
  return !LOOPBACK.has(host.trim().toLowerCase());
}

/** The addresses a phone on the same Wi-Fi can use, with the internal and link-less interfaces left out. */
export function lanAddresses(interfaces: Interfaces): string[] {
  const out: string[] = [];
  for (const list of Object.values(interfaces)) {
    for (const nic of list ?? []) {
      if (nic.internal) continue;
      const v4 = nic.family === "IPv4" || (nic.family as unknown) === 4;
      if (!v4 || out.includes(nic.address)) continue;
      out.push(nic.address);
    }
  }
  return out;
}

export const localAddresses = (): string[] => lanAddresses(networkInterfaces());

/** A wildcard host names no address at all, so the phone is given each real one instead. */
export function shareUrls(host: string, port: number, addresses: string[], token = ""): string[] {
  const hosts = host === "0.0.0.0" || host === "::" ? addresses : [host];
  const suffix = token ? `/?${TOKEN_PARAM}=${encodeURIComponent(token)}` : "/";
  return hosts.map((h) => `http://${h}:${port}${suffix}`);
}
