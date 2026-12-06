// Book covers: a book's own image when it has one, else a generated one with a stable hue per title, darkened until white text reaches 4.5:1.
import { hueOf } from "../js/core.js";
import { getNode } from "./store.js";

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

/** The book's own cover on the selected node; the node select applies here as it does to every route. */
const coverUrl = (book) => `/api/${encodeURIComponent(getNode())}/books/${encodeURIComponent(book.docID)}/cover`;

// The image is stretched over the whole cover, which already clips to the rounded corners.
const ART = "position:absolute;inset:0;width:100%;height:100%;object-fit:cover;border-radius:inherit";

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

  const generated = () => {
    const t = document.createElement("div");
    t.className = "ct";
    t.textContent = title;
    const a = document.createElement("div");
    a.className = "ca";
    a.textContent = author;
    el.append(t, a);
  };

  if (book?.hasCover && book.docID) {
    const img = document.createElement("img");
    img.loading = "lazy";
    img.alt = title;
    img.src = coverUrl(book);
    // A cover that will not load must leave a readable book on the shelf, not a blank rectangle.
    img.addEventListener("error", () => {
      img.remove();
      generated();
    });
    img.style.cssText = ART;
    el.append(img);
  } else {
    generated();
  }
  return el;
}
