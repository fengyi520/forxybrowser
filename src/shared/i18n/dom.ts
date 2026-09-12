import { zh } from "./zh";
import { useLang } from "./store";

/// Tags whose text is never UI copy: code, form values, media, and the inline
/// SVG the icon set renders. Descendants are skipped wholesale.
const SKIP_TAGS = new Set([
  "SCRIPT", "STYLE", "NOSCRIPT", "TEMPLATE",
  "CODE", "PRE", "KBD", "SAMP", "VAR",
  "TEXTAREA", "INPUT", "SELECT", "OPTION",
  "SVG", "PATH", "CIRCLE", "RECT", "LINE", "POLYGON", "POLYLINE",
  "G", "DEFS", "USE", "CANVAS", "IFRAME", "VIDEO", "AUDIO", "IMG",
]);

const ATTRS = ["placeholder", "title", "aria-label", "alt"];

/// True when this node (or an ancestor) must be left alone. `data-i18n-skip`
/// is the escape hatch for anything holding user data that must never be
/// rewritten — a profile named "Save" is not a button.
function blocked(el: Element | null): boolean {
  for (let n: Element | null = el; n; n = n.parentElement) {
    if (n.hasAttribute("data-i18n-skip")) return true;
    if (SKIP_TAGS.has(n.tagName.toUpperCase())) return true;
    if ((n as HTMLElement).isContentEditable) return true;
  }
  return false;
}

function textNode(node: Text): void {
  if (blocked(node.parentElement)) return;
  const raw = node.nodeValue;
  if (!raw) return;
  const key = raw.trim();
  if (!key) return;
  const hit = zh[key];
  if (!hit) return;
  const i = raw.indexOf(key);
  const next = raw.slice(0, i) + hit + raw.slice(i + key.length);
  if (next !== raw) node.nodeValue = next;
}

function attributes(el: Element): void {
  for (const a of ATTRS) {
    const v = el.getAttribute(a);
    if (!v) continue;
    const hit = zh[v.trim()];
    if (hit) el.setAttribute(a, hit);
  }
}

function walk(node: Node): void {
  if (node.nodeType === Node.TEXT_NODE) return textNode(node as Text);
  if (node.nodeType !== Node.ELEMENT_NODE) return;
  const el = node as Element;
  if (blocked(el)) return;
  attributes(el);
  for (let c = el.firstChild; c; c = c.nextSibling) walk(c);
}

let installed = false;

/// Retrofit the Chinese dictionary onto whatever the components render —
/// including copy that was never routed through `t()`, the right-click menus,
/// and the ui-kit internals. Components that do call `t()` are unaffected:
/// their output is already Chinese, and a dictionary miss is a no-op.
///
/// Switching back to English is handled by remounting the tree on a language
/// change (see `app/index.tsx`), so nothing is tracked here — a fresh render
/// simply produces the English source again.
export function installI18nDom(): void {
  if (installed) return;
  installed = true;

  const active = () => useLang.getState().lang === "zh";
  const kick = () => {
    if (active() && document.body) walk(document.body);
  };

  const obs = new MutationObserver((records) => {
    if (!active()) return;
    for (const r of records) {
      if (r.type === "characterData") {
        if (r.target.nodeType === Node.TEXT_NODE) textNode(r.target as Text);
      } else {
        r.addedNodes.forEach(walk);
      }
    }
  });
  obs.observe(document.documentElement, {
    childList: true,
    subtree: true,
    characterData: true,
  });

  // Seed from the settings once loaded, then cover the first commits.
  useLang.subscribe(kick);
  kick();
  requestAnimationFrame(kick);
  setTimeout(kick, 80);
}
