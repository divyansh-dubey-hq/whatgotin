// The buttons next to the two install lines. They only appear with this.
const said = document.getElementById("copy-said");

for (const button of document.querySelectorAll("[data-copy]")) {
  const line = document.getElementById(button.dataset.copy);
  let timer;
  button.hidden = false;
  button.addEventListener("click", async () => {
    let text = "Copied. Paste it into your terminal.";
    try {
      await navigator.clipboard.writeText(line.textContent);
      button.textContent = "Copied";
    } catch {
      // Some browsers don't allow it, so mark the line for Ctrl+C.
      getSelection().selectAllChildren(line);
      text = "The line is marked. Copy it with Ctrl+C or Cmd+C.";
    }
    said.textContent = text;
    clearTimeout(timer);
    timer = setTimeout(() => {
      button.textContent = "Copy";
      said.textContent = "";
    }, 4000);
  });
}
