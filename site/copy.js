// Adds a button to copy each command. Without this script, or without access to the clipboard, there are no buttons.
// The texts are in the attributes of the script element, because they depend on the language of the page.
if (navigator.clipboard) {
  const { copy, copied, failed } = document.currentScript.dataset;
  const status = document.createElement("p");
  status.className = "status";
  status.setAttribute("role", "status");
  document.body.append(status);

  for (const block of document.querySelectorAll(".copy")) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = copy;
    button.addEventListener("click", async () => {
      let result = copied;
      try {
        await navigator.clipboard.writeText(block.querySelector("kbd").textContent);
      } catch {
        result = failed;
      }
      button.textContent = status.textContent = result;
      setTimeout(() => {
        button.textContent = copy;
        status.textContent = "";
      }, 2000);
    });
    block.append(button);
  }
}
