// Smooth exit motion for custom pro dialogs without delaying .hidden class state or blocking pointer input.
const MODAL_SELECTOR = "#page-organizer-modal, .pcm-modal, .awm-modal, .ocrm-modal, .psm-modal";
const EXIT_MS = 160;

function motionDisabled() {
  return document.body.classList.contains("no-motion")
    || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches === true;
}

const shownMap = new WeakMap();
const exitingSet = new Set();
const timers = new Map();

function removeExitClass(el) {
  exitingSet.delete(el);
  if (el.classList.contains("rb-exiting")) el.classList.remove("rb-exiting");
}

function cleanupExit(el) {
  const t = timers.get(el);
  if (t) { clearTimeout(t); timers.delete(el); }
  removeExitClass(el);
}

function onClassChange(el) {
  if (!(el instanceof HTMLElement)) return;
  if (!el.matches(MODAL_SELECTOR)) return;
  const hidden = el.classList.contains("hidden");
  if (!hidden) {
    cleanupExit(el);
    shownMap.set(el, true);
    return;
  }
  if (exitingSet.has(el)) return; // own .rb-exiting addition mutation — ignore
  if (!shownMap.get(el) || motionDisabled()) { removeExitClass(el); return; }
  shownMap.set(el, false);
  exitingSet.add(el);
  if (!el.classList.contains("rb-exiting")) el.classList.add("rb-exiting");
  const prev = timers.get(el);
  if (prev) clearTimeout(prev);
  timers.set(el, setTimeout(() => {
    timers.delete(el);
    removeExitClass(el);
  }, EXIT_MS));
}

const observer = new MutationObserver((records) => {
  const targets = new Set();
  for (const r of records) {
    const t = r.target;
    if (t instanceof HTMLElement && t.matches(MODAL_SELECTOR)) targets.add(t);
    if (r.type === "childList") {
      for (const n of r.addedNodes) {
        if (!(n instanceof HTMLElement)) continue;
        if (n.matches(MODAL_SELECTOR)) shownMap.set(n, !n.classList.contains("hidden"));
        for (const sub of n.querySelectorAll(MODAL_SELECTOR)) shownMap.set(sub, !sub.classList.contains("hidden"));
      }
    }
  }
  for (const el of targets) onClassChange(el);
});

observer.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });

document.querySelectorAll(MODAL_SELECTOR).forEach((el) => shownMap.set(el, !el.classList.contains("hidden")));
window.addEventListener("pagehide", () => { timers.forEach((t) => clearTimeout(t)); timers.clear(); observer.disconnect(); });
