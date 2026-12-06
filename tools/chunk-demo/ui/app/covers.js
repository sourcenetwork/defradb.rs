// Generated covers: a stable hue per title, darkened until white text reaches 4.5:1.
import { hueOf } from "../js/core.js";

function rgb(h, s, l) {
  const a = s / 100;
  const L = l / 100;
  const k = (n) => (n + h / 30) % 12;
  const f = (n) => L - a * Math.min(L, 1 - L) * Math.max(-1, Math.min(k(n) - 3, Math.min(9 - k(n), 1)));
  return [f(0) * 255, f(8) * 255, f(4) * 255];
}

const linear = (v) => {
  const c = v / 255;
  return c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
};

const luminance = (channels) => 0.2126 * linear(channels[0]) + 0.7152 * linear(channels[1]) + 0.0722 * linear(channels[2]);

// .cover::after lays a white sheen over the top of the gradient, so the stop it brightens is measured after it.
const SHEEN = 0.13;
const sheened = (channels) => channels.map((v) => v * (1 - SHEEN) + 255 * SHEEN);

const MAX_LUMINANCE = 1.05 / 4.5 - 0.05; // white text stays at or above 4.5:1 below this

/** The lightest base lightness at which both gradient stops keep white text readable (4.5:1). */
function baseLightness(h, s) {
  const ok = (l) => luminance(sheened(rgb(h, s, l + 7))) <= MAX_LUMINANCE && luminance(rgb((h + 40) % 360, s, l)) <= MAX_LUMINANCE;
  for (let l = 34; l >= 0; l--) if (ok(l)) return l;
  return 0;
}

/** `size` is "sm" for rows and thumbnails, "md" for the shelf, "lg" for a hero. */
export function cover(book, size = "md") {
  const title = book?.title || "Untitled";
  const author = book?.author || "";
  const h = hueOf(title);
  const h2 = (h + 40) % 360;
  const s = 44;
  const l = baseLightness(h, s);

  const el = document.createElement("div");
  el.className = `cover${size === "sm" ? " sm" : size === "lg" ? " lg" : ""}`;
  el.style.background = `linear-gradient(155deg, hsl(${h} ${s}% ${l + 7}%) 0%, hsl(${h2} ${s}% ${l}%) 100%)`;
  el.setAttribute("aria-hidden", "true"); // the title and author are repeated as text next to the cover
  const t = document.createElement("div");
  t.className = "ct";
  t.textContent = title;
  const a = document.createElement("div");
  a.className = "ca";
  a.textContent = author;
  el.append(t, a);
  return el;
}
