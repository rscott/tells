// Offscreen page: tells the background script whether Chrome is in light or
// dark mode, now and whenever it changes, so the toolbar robot can be drawn
// to match (service workers can't read the color scheme themselves).
const dark = matchMedia("(prefers-color-scheme: dark)");
function report() {
  chrome.runtime.sendMessage({ type: "theme", dark: dark.matches }).catch(() => {});
}
dark.addEventListener("change", report);
report();
