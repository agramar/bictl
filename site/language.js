// Opens the page in the language of the browser, or in the one that the visitor chose with the link at the top.
{
  const key = "bictl-language";
  const page = document.documentElement.lang;

  // The browser may refuse access to the storage. Then the choice is not remembered.
  let chosen;
  try {
    chosen = localStorage.getItem(key);
  } catch {}

  // Only the address without a language chooses one. Whoever comes from another page of this site wants this one.
  if (page === "en" && !document.referrer.startsWith(new URL(".", location.href).href)) {
    const pages = [...document.querySelectorAll("link[hreflang]")].map((link) => link.hreflang);
    const wanted = [chosen ?? "", ...navigator.languages].map((language) => language.toLowerCase().split("-")[0]);
    const found = wanted.find((language) => pages.includes(language));
    if (found && found !== page) location.replace(`${found}/${location.hash}`);
  }

  document.addEventListener("click", (event) => {
    const link = event.target.closest("a[hreflang]");
    try {
      if (link) localStorage.setItem(key, link.hreflang);
    } catch {}
  });
}
