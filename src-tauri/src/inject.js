// Runs in the GitLab page. It has no access to the app: its only signal is window.open.
(() => {
  if (window.top !== window) return;
  const mac = navigator.platform.startsWith("Mac");

  window.addEventListener(
    "keydown",
    (event) => {
      const mod = mac ? event.metaKey : event.ctrlKey;
      if (mod && !event.shiftKey && !event.altKey && event.key.toLowerCase() === "k") {
        event.preventDefault();
        event.stopImmediatePropagation();
        window.open("gwa-palette://toggle");
      } else if (mac ? event.metaKey && event.key === "[" : event.altKey && event.key === "ArrowLeft") {
        event.preventDefault();
        history.back();
      } else if (mac ? event.metaKey && event.key === "]" : event.altKey && event.key === "ArrowRight") {
        event.preventDefault();
        history.forward();
      }
    },
    true,
  );

  // Links to other sites go through window.open so the app can send them to the browser.
  window.addEventListener("click", (event) => {
    const link = event.target.closest?.("a[href]");
    if (event.defaultPrevented || event.button !== 0 || !link) return;
    if (/^https?:$/.test(link.protocol) && link.origin !== location.origin) {
      event.preventDefault();
      window.open(link.href);
    }
  });
})();
