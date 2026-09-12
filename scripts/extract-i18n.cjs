// Harvest every user-visible English string from src/**/*.{ts,tsx} that is not
// already in the zh dictionary. Keys in the dictionary ARE the English source,
// so this is the input the translator needs.
//
//   node scripts/extract-i18n.cjs
//
// Writes build-assets/i18n-strings.json: { total, known, missing }.
const fs = require("fs");
const path = require("path");
const ts = require("typescript");

const ROOT = path.resolve(__dirname, "..", "src");
const ZH = path.resolve(ROOT, "shared", "i18n", "zh.ts");
const OUT = path.resolve(__dirname, "..", "build-assets", "i18n-strings.json");

// Attributes that carry copy. Anything else on this list is machine-facing.
const ATTR_DENY = new Set([
  "className", "class", "style", "id", "key", "href", "src", "srcset", "type",
  "size", "variant", "color", "target", "rel", "role", "name", "value",
  "defaultValue", "htmlFor", "for", "accept", "download", "loading", "fill",
  "stroke", "strokeWidth", "strokeLinecap", "viewBox", "d", "xmlns", "cx",
  "cy", "r", "x", "y", "width", "height", "points", "transform", "autoComplete",
  "inputMode", "pattern", "max", "min", "step", "autoFocus", "tabIndex",
  "data-testid", "data-i18n-skip", "aria-hidden", "aria-describedby",
]);

const PROP_KEYS = new Set([
  "label", "title", "description", "text", "hint", "placeholder", "emptyText",
]);

// A string that reads like a person wrote it, not a class list or a path.
// Single words count (button labels), so length carries the filter instead.
const CSSLIKE =
  /^(?:[a-z0-9-]+:)?(?:bg|text|ring|px|py|pt|pb|pl|pr|mx|my|mt|mb|ml|mr|m|p|gap|size|rounded|cursor|border|hover|focus|disabled|transition|shrink|grow|min|max|w|h|flex|grid|inline|block|hidden|absolute|relative|fixed|sticky|items|justify|overflow|opacity|font|leading|whitespace|truncate|shadow|t-cols|spin-icon|shard-off|shard-on|pointer-events|select-none|align|col|row|order|top|left|right|bottom|inset|aspect|object|backdrop|filter|divide|space|list)\b/;

const usable = (s) => {
  if (s.length < 2) return false;
  const letters = (s.match(/[A-Za-z]/g) || []).length;
  if (letters / s.length < 0.6) return false;
  if (/^[\w.\-]+\/[^ ]*$/.test(s)) return false;
  if (CSSLIKE.test(s)) return false;
  return true;
};

function files(dir, out) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) {
      if (e.name !== "i18n") files(p, out);
    } else if (/\.(tsx|ts)$/.test(e.name) && !e.name.endsWith(".d.ts")) {
      out.push(p);
    }
  }
  return out;
}

const norm = (s) => s.replace(/\s+/g, " ").trim();

const zhSrc = fs.readFileSync(ZH, "utf8");
const known = new Set();
for (const m of zhSrc.matchAll(/^\s*"((?:[^"\\]|\\.)*)"\s*:/gm)) {
  known.add(m[1].replace(/\\(.)/g, "$1"));
}

const found = new Set();

for (const file of files(ROOT, [])) {
  const src = fs.readFileSync(file, "utf8");
  const sf = ts.createSourceFile(file, src, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);

  // A literal sits in JSX copy position when the nearest JSX ancestor is an
  // expression block ({...}) — a ternary branch, a `{"literal"}`, and so on —
  // rather than an attribute or a nested element.
  const inJsxExpression = (node) => {
    for (let p = node.parent; p; p = p.parent) {
      if (ts.isJsxAttribute(p)) return false;
      if (ts.isJsxExpression(p)) return true;
      if (ts.isJsxElement(p) || ts.isJsxFragment(p) || ts.isJsxSelfClosingElement(p)) return false;
    }
    return false;
  };

  const add = (raw) => {
    const t = norm(raw);
    if (t && usable(t)) found.add(t);
  };

  const visit = (node) => {
    if (ts.isJsxText(node)) add(node.getText(sf));

    if (ts.isJsxAttribute(node) && node.name) {
      const name = node.name.getText(sf);
      const init = node.initializer;
      if (!ATTR_DENY.has(name) && init && ts.isStringLiteral(init)) add(init.text);
    }

    if (ts.isPropertyAssignment(node) && ts.isStringLiteral(node.initializer)) {
      const key = node.name.getText(sf).replace(/["']/g, "");
      if (PROP_KEYS.has(key)) add(node.initializer.text);
    }

    if ((ts.isStringLiteral(node) || ts.isNoSubstitutionTemplateLiteral(node)) && inJsxExpression(node)) {
      add(node.text);
    }

    ts.forEachChild(node, visit);
  };
  visit(sf);
}

const missing = [...found].filter((s) => !known.has(s)).sort((a, b) => a.localeCompare(b));
fs.mkdirSync(path.dirname(OUT), { recursive: true });
fs.writeFileSync(OUT, JSON.stringify({ total: found.size, known: known.size, missing }, null, 2));
console.log(`found ${found.size} strings, ${missing.length} not yet translated -> ${OUT}`);
