// Menus are <details> elements, which work without JavaScript but stay
// open until their own button is pressed again. This closes them the way
// people expect: on a click elsewhere, on Escape (returning focus to the
// button), and when another menu opens.
(() => {
  "use strict";
  const openMenus = () => document.querySelectorAll("details.menu[open]");
  document.addEventListener("click", (event) => {
    for (const menu of openMenus()) {
      if (!menu.contains(event.target)) menu.removeAttribute("open");
    }
  });
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Escape") return;
    for (const menu of openMenus()) {
      menu.removeAttribute("open");
      menu.querySelector("summary")?.focus();
    }
  });
  document.addEventListener("toggle", (event) => {
    const opened = event.target;
    if (!(opened instanceof HTMLDetailsElement) || !opened.open || !opened.matches(".menu")) return;
    for (const menu of openMenus()) {
      if (menu !== opened && !menu.contains(opened)) menu.removeAttribute("open");
    }
  }, true);
})();
