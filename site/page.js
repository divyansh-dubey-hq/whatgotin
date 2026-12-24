// The page also works without this: the two kinds of buttons only appear with it.
const byId = (id) => document.getElementById(id);

const takeBack = byId("take-back");
takeBack.hidden = false;
takeBack.addEventListener("click", () => {
  const removed = byId("receipt").classList.toggle("removed");
  takeBack.textContent = removed ? "Show it again" : "Take it all back";
});

for (const button of document.querySelectorAll("[data-copy]")) {
  const line = byId(button.dataset.copy);
  let timer;
  button.hidden = false;
  button.addEventListener("click", async () => {
    let said = "Copied. Paste it into your terminal.";
    try {
      await navigator.clipboard.writeText(line.textContent);
      button.textContent = "Copied";
    } catch {
      // Some browsers don't allow it, so mark the line for Ctrl+C.
      getSelection().selectAllChildren(line);
      said = "The line is marked. Copy it with Ctrl+C or Cmd+C.";
    }
    byId("said").textContent = said;
    clearTimeout(timer);
    timer = setTimeout(() => {
      button.textContent = "Copy";
      byId("said").textContent = "";
    }, 4000);
  });
}
