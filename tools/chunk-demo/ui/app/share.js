// The panel that puts Folio on a phone: the address to open, the code to scan, and the token carried in both.
import { app } from "./store.js";
import { esc, toast } from "../js/core.js";

/** The server's SVG is the only markup built from a URL, so it is checked before it is trusted. */
export const isQrSvg = (svg) =>
  typeof svg === "string" && svg.startsWith("<svg ") && svg.endsWith("</svg>") && !/script|onload|href=|xlink/i.test(svg);

/** Nothing to say on loopback, where the only phone that could connect is this machine. */
export function phonePanel(share) {
  const { urls, qr } = share ?? {};
  const list = Array.isArray(urls) ? urls.filter((u) => typeof u === "string" && u) : [];
  const first = list[0];
  if (!first) return "";
  const code = isQrSvg(qr) ? qr : "";
  const shown = list.map((u) => `<li><a href="${esc(u)}">${esc(u.replace(/^http:\/\//, ""))}</a></li>`).join("");
  return `<div class="phone-card">
    ${code ? `<div class="phone-qr" aria-hidden="true">${code}</div>` : ""}
    <div class="phone-say">
      <h2>Open on your phone</h2>
      <p class="small muted">Same Wi-Fi, then scan the code or open one of these. The link carries a token this server made for this run.</p>
      <ul class="phone-urls">${shown}</ul>
      <button class="pill" type="button" id="phone-copy" data-url="${esc(first)}">Copy the link</button>
    </div>
  </div>`;
}

/** The code comes from the server that owns the port it was asked about, so it is read once per view. */
export function wireShare(host) {
  const box = host.querySelector("#phone-panel");
  if (!box) return;
  const paint = (share) => {
    const html = phonePanel(share);
    if (!html) return;
    box.innerHTML = html;
    box.hidden = false;
  };
  // A copy needs a secure context, which localhost has and a bare LAN address does not.
  const copy = (button) => {
    const url = button.dataset.url ?? "";
    navigator.clipboard?.writeText(url).then(
      () => toast("Link copied"),
      () => toast("Select the link above to copy it"),
    );
  };
  box.addEventListener("click", (e) => {
    const button = e.target.closest("#phone-copy");
    if (button) copy(button);
  });
  app("/api/share").then(paint, () => paint(null));
}
