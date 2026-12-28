// Prüft die Übersetzungen: node check-i18n.mjs
import fs from "node:fs";
const read = (f) => fs.readFileSync(new URL(f, import.meta.url), "utf8");
const src = read("web/i18n.js");
const { T, LANGS } = new Function(src.slice(0, src.indexOf("const saved =")).replace('"use strict";', "") + "return { T, LANGS };")();
const problems = [];
const need = (key, where) => { if (!Object.hasOwn(T, key)) problems.push(`${where}: fehlt in i18n.js: ${key}`); };
for (const [key, row] of Object.entries(T)) {
  if (row.length !== Object.keys(LANGS).length - 1 || row.some((s) => !s)) problems.push(`Unvollständig: ${key}`);
  for (const s of row) if (s.split("{x}").length !== key.split("{x}").length) problems.push(`Platzhalter falsch: ${s}`);
}
for (const m of read("web/app.js").matchAll(/\bt\("((?:[^"\\]|\\.)*)"/g)) need(JSON.parse(`"${m[1]}"`), "app.js");
const html = read("web/index.html").replace(/<script[^]*?<\/script>|<head>[^]*?<\/head>|<!--[^]*?-->/g, "");
for (const m of html.matchAll(/>([^<>]*[A-Za-zÄÖÜäöü][^<>]*)</g)) need(m[1].trim(), "index.html");
// Servermeldungen: {name} im Rust-Text entspricht {x}
for (const f of ["actions", "audio", "autostart", "clip", "clipboard", "images", "main", "monitor", "nextcloud", "obs", "rakumic", "shot", "tools", "video"]) {
  const code = read(`src/${f}.rs`).split("#[cfg(test)]")[0];
  for (const m of code.matchAll(/(?:Err\(|ok_or(?:_else)?\(|errors\.send\(|unwrap_or\(|Failed\(|write!\(f, |\|\w*\| |=> )(?:Error::Failed\()?(?:format!\()?"((?:[^"\\]|\\.)*)"/g)) {
    const text = JSON.parse(`"${m[1]}"`).replace(/\{\w*\}/g, "{x}");
    if (/[A-Za-zäöü]{4,}.* /.test(text) && !/beschädigt|Port |^GetSound|^DoPlay/.test(text)) need(text, `${f}.rs`);
  }
}
for (const m of read("src/censor.rs").split("#[cfg(test)]")[0].matchAll(/"Piepser: ((?:[^"\\]|\\.)*)"/g)) if (m[1] !== "{e}") need(m[1].replace(/\{\w*\}/g, "{x}"), "censor.rs");
const names = (l) => [...read(`android/res/values${l === "en" ? "" : `-${l}`}/strings.xml`).matchAll(/name="(\w+)"/g)].map((m) => m[1]).sort().join();
for (const l of Object.keys(LANGS)) if (names(l) !== names("en")) problems.push(`Android-Texte unvollständig: ${l}`);
console.log(problems.length ? problems.join("\n") : `Übersetzungen vollständig: ${Object.keys(T).length} Texte, ${Object.keys(LANGS).length} Sprachen`);
process.exitCode = problems.length ? 1 : 0;
