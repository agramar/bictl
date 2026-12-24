// Adds a button to copy each command. Without this script, or without access to the clipboard, there are no buttons.
if (navigator.clipboard) {
  const status = document.createElement("p");
  status.className = "status";
  status.setAttribute("role", "status");
  document.body.append(status);

  for (const block of document.querySelectorAll(".copy")) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = "Copy";
    button.addEventListener("click", async () => {
      let result = "Copied";
      try {
        await navigator.clipboard.writeText(block.querySelector("kbd").textContent);
      } catch {
        result = "Failed";
      }
      button.textContent = status.textContent = result;
      setTimeout(() => {
        button.textContent = "Copy";
        status.textContent = "";
      }, 2000);
    });
    block.append(button);
  }
}
