import { createReadStream, realpathSync, statSync } from "node:fs";
import { createServer } from "node:http";
import { pipeline } from "node:stream";
import { extname, isAbsolute, join, relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = fileURLToPath(new URL(".", import.meta.url));
const root = resolve(here, "../..");
const port = Number(process.env.PORT || process.argv[2] || 4173);
// The page needs only itself and the browser package; nothing else in the
// checkout (`.git`, untracked keys, node data) is served.
const served = ["/tools/playground/", "/pkg/wasm/"];
const types = new Map([
  [".css", "text/css; charset=utf-8"],
  [".html", "text/html; charset=utf-8"],
  [".js", "text/javascript; charset=utf-8"],
  [".json", "application/json; charset=utf-8"],
  [".mjs", "text/javascript; charset=utf-8"],
  [".svg", "image/svg+xml"],
  [".wasm", "application/wasm"],
]);

function answer(response, status, message) {
  response.writeHead(status, { "content-type": "text/plain; charset=utf-8" });
  response.end(message);
}

// The real path of `pathname` when it is a file inside one of the served
// directories, after symlinks are resolved; null otherwise.
function servedFile(pathname) {
  const prefix = served.find((dir) => pathname.startsWith(dir));
  if (!prefix) return null;
  try {
    const dir = realpathSync(join(root, prefix));
    const file = realpathSync(join(root, pathname));
    const inside = relative(dir, file);
    if (!inside || inside.startsWith("..") || isAbsolute(inside)) return null;
    return statSync(file).isFile() ? file : null;
  } catch {
    return null;
  }
}

createServer((request, response) => {
  // A page on another name that resolves here (DNS rebinding) reads nothing.
  const host = request.headers.host;
  if (host !== `127.0.0.1:${port}` && host !== `localhost:${port}`) {
    answer(response, 403, "Forbidden");
    return;
  }
  const url = new URL(request.url || "/", "http://localhost");
  if (url.pathname === "/") {
    response.writeHead(302, { location: "/tools/playground/" });
    response.end();
    return;
  }
  // An encoded separator would survive URL parsing and become one here.
  if (/%2f|%5c/i.test(url.pathname)) {
    answer(response, 400, "Bad request");
    return;
  }
  let pathname;
  try {
    pathname = decodeURIComponent(url.pathname);
  } catch {
    answer(response, 400, "Bad request");
    return;
  }
  if (pathname.endsWith("/")) pathname += "index.html";
  const file = servedFile(pathname);
  if (!file) {
    answer(response, 404, "Not found");
    return;
  }
  // Headers wait for the open, so a file replaced meanwhile (a `just
  // build-wasm` run) still gets an answer instead of stopping the server.
  const stream = createReadStream(file);
  stream.on("open", () => {
    response.writeHead(200, {
      "cache-control": "no-store",
      "content-type": types.get(extname(file)) || "application/octet-stream",
      "cross-origin-opener-policy": "same-origin",
      "cross-origin-embedder-policy": "require-corp",
    });
    // Closes the file with the response, including on a client abort.
    pipeline(stream, response, () => {});
  });
  stream.on("error", () => {
    if (response.headersSent) response.destroy();
    else answer(response, 404, "Not found");
  });
}).listen(port, "127.0.0.1", () => {
  console.log(`DefraDB Playground: http://127.0.0.1:${port}/tools/playground/`);
});
