// The one delete question, shared by the shelf and a book's own page so both ask the same way.
import { esc } from "../js/core.js";

/** True when the reader chose to delete; a dialog that is dismissed answers no. */
export function confirmDelete(title) {
  return new Promise((resolve) => {
    const dlg = document.createElement("dialog");
    dlg.setAttribute("aria-labelledby", "del-h");
    dlg.innerHTML = `<div class="dlg-head"><h3 id="del-h">Delete this book?</h3></div>
      <div class="dlg-body"><p class="note">"${esc(title)}" and every passage cut from it will leave this node. This cannot be undone.</p></div>
      <div class="dlg-foot"><button type="button" data-no>Keep it</button>
        <button type="button" class="primary" data-yes>Delete</button></div>`;
    let answer = false;
    dlg.addEventListener("close", () => {
      dlg.remove();
      resolve(answer);
    });
    dlg.querySelector("[data-yes]").addEventListener("click", () => {
      answer = true;
      dlg.close();
    });
    dlg.querySelector("[data-no]").addEventListener("click", () => dlg.close());
    document.body.append(dlg);
    dlg.showModal();
    dlg.querySelector("[data-no]").focus();
  });
}
