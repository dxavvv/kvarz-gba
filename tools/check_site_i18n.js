#!/usr/bin/env node
// Consistency check for the website translations (run: node tools/check_site_i18n.js).
// - every language has exactly the keys used by index.html (data-i18n / data-i18n-alt) plus the extras,
// - no translation is empty,
// - the HTML tags inside each text match the English original (so markup never breaks).
const fs = require("fs");
const path = require("path");
const vm = require("vm");

const root = path.join(__dirname, "..", "site");
const html = fs.readFileSync(path.join(root, "index.html"), "utf8");
const ctx = { window: {} };
vm.runInNewContext(fs.readFileSync(path.join(root, "translations.js"), "utf8"), ctx);
const T = ctx.window.KVARZ_T;
const i18nSrc = fs.readFileSync(path.join(root, "i18n.js"), "utf8");

// English originals from the HTML.
const en = {};
for (const m of html.matchAll(/<([a-z0-9]+)\b[^>]*\bdata-i18n="([^"]+)"[^>]*>([\s\S]*?)<\/\1>/g)) en[m[2]] = m[3];
const alts = [...html.matchAll(/data-i18n-alt="([^"]+)"/g)].map((m) => m[1]);
const extras = ["title", "desc", "latest", "lb_label", "lb_close", "lang_label"];
const want = new Set([...Object.keys(en), ...alts, ...extras]);

const codes = [...i18nSrc.matchAll(/\["([a-z]{2})", "[^"]+"\]/g)].map((m) => m[1]).filter((c) => c !== "en");
let errors = 0;
const fail = (msg) => { console.error("FAIL: " + msg); errors++; };

if (codes.length !== 13) fail(`expected 13 non-English languages in i18n.js, found ${codes.length}`);
for (const code of codes) {
  const t = T[code];
  if (!t) { fail(`no translations for "${code}"`); continue; }
  for (const k of want) if (!(k in t)) fail(`${code}: missing key ${k}`);
  for (const k of Object.keys(t)) if (!want.has(k)) fail(`${code}: unknown key ${k}`);
  for (const [k, v] of Object.entries(t)) {
    if (!v || !v.trim()) { fail(`${code}.${k} is empty`); continue; }
    if (en[k] !== undefined) {
      const tags = (s) => (s.match(/<\/?[a-z]+[^>]*>/g) || []).join("");
      if (tags(v) !== tags(en[k])) fail(`${code}.${k}: HTML tags differ from English (${tags(v)} vs ${tags(en[k])})`);
    }
  }
}
for (const code of Object.keys(T)) if (!codes.includes(code)) fail(`translations for "${code}" are not listed in i18n.js`);
if (errors) { console.error(`${errors} problem(s)`); process.exit(1); }
console.log(`site translations OK: ${codes.length} languages x ${want.size} texts`);
