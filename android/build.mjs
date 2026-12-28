// Baut android/raku-deck.apk ohne Android Studio und ohne Gradle:  node android/build.mjs
//
// Die Werkzeuge (JDK, aapt2, r8, apksig, Android-Klassen, ZXing) sind frei lizenziert und
// landen einmalig in ~/.cache/raku-deck-build. Danach dauert ein Bau Sekunden.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Readable } from "node:stream";
import { pipeline } from "node:stream/promises";

const HERE = import.meta.dirname;
const CACHE = process.env.XDG_CACHE_HOME && path.isAbsolute(process.env.XDG_CACHE_HOME) ? process.env.XDG_CACHE_HOME : path.join(os.homedir(), ".cache");
const TOOLS = path.join(CACHE, "raku-deck-build");
const OUT = path.join(TOOLS, "out");
const VERSION = { code: "13", name: "1.12" }; // code bei jedem Update erhöhen

const GOOGLE = "https://dl.google.com/dl/android/maven2/com/android/tools";
const CENTRAL = "https://repo1.maven.org/maven2";
const FILES = {
  "jdk.tar.gz": ["https://aka.ms/download-jdk/microsoft-jdk-21.0.13.1-1-linux-x64.tar.gz", "db216ae5c3a06bbaa0753a3ee538398da41ff6b44037f71c27a20bc4521733b7"],
  "aapt2.jar": [`${GOOGLE}/build/aapt2/9.5.3-16666295/aapt2-9.5.3-16666295-linux.jar`, "fa1014cb1431622d292ef55ba870e75882ea19987bec541698b912f446a2d08f"],
  "r8.jar": [`${GOOGLE}/r8/9.6.3/r8-9.6.3.jar`, "1b6a1ae2e088c7821256c71e1e5df7b0d0b1e4ed397bede779bfe116754895ac"],
  "apksig.jar": [`${GOOGLE}/build/apksig/9.5.3/apksig-9.5.3.jar`, "7ae2e5980c77d853e3513074ee7c822bbdcdcde1668889d17faa7fe8bc8aa821"],
  "zxing.jar": [`${CENTRAL}/com/google/zxing/core/3.6.0/core-3.6.0.jar`, "79f35eddfe9d72b3a0c84324a712d6fd4c14263e34cff15cb2ab1f3fad6e5392"],
  "android.jar": [`${CENTRAL}/org/robolectric/android-all/15-robolectric-14663667/android-all-15-robolectric-14663667.jar`, "90aaed3b1f3cbbb75ead24d2a5841f32ddb97e84b7135f8dfe4ea495d06a26bb"],
};

const tool = (...p) => path.join(TOOLS, ...p);
const out = (...p) => path.join(OUT, ...p);
const run = (cmd, ...args) => execFileSync(cmd, args, { stdio: "inherit" });
const runIn = (cwd, cmd, ...args) => execFileSync(cmd, args, { stdio: "inherit", cwd });
const files = (dir, ext) => fs.readdirSync(dir, { recursive: true }).filter((f) => f.endsWith(ext)).map((f) => path.join(dir, f));

async function fetchTool([name, [url, want]]) {
  const dest = tool(name);
  if (!fs.existsSync(dest)) {
    const res = await fetch(url);
    if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
    await pipeline(Readable.fromWeb(res.body), fs.createWriteStream(`${dest}.part`));
    fs.renameSync(`${dest}.part`, dest);
  }
  const hash = createHash("sha256");
  await pipeline(fs.createReadStream(dest), hash);
  const got = hash.digest("hex");
  if (!want) console.log(name, got);
  else if (got !== want) {
    fs.rmSync(dest);
    throw new Error(`Prüfsumme von ${name} stimmt nicht, Datei gelöscht. Bitte erneut starten.`);
  }
}

// Eigener Signaturschlüssel: Android nimmt Updates nur mit demselben Schlüssel an.
const ks = path.join(HERE, "signing", "raku.p12"), pw = path.join(HERE, "signing", "password.txt");
// Vor dem Bau prüfen: Ein neuer Schlüssel heißt, die App muss auf jedem Tablet neu installiert werden.
if (!fs.existsSync(ks) && !process.argv.includes("--neuer-schluessel")) {
  console.error(`Kein Signaturschlüssel in ${path.dirname(ks)}.
Kopiere den Ordner android/signing von dem PC, auf dem das APK bisher gebaut wurde, hierher.
Nur wenn es ihn nicht mehr gibt: node android/build.mjs --neuer-schluessel
(die App muss dann auf jedem Tablet neu installiert werden).`);
  process.exit(1);
}

fs.mkdirSync(TOOLS, { recursive: true });
await Promise.all(Object.entries(FILES).map(fetchTool));
if (!fs.existsSync(tool("jdk", "release"))) {
  fs.mkdirSync(tool("jdk"), { recursive: true });
  run("tar", "-xzf", tool("jdk.tar.gz"), "-C", tool("jdk"), "--strip-components", "1");
}
const jdk = (name) => tool("jdk", "bin", name);
// Das Jar ist ein Zip; jar aus dem JDK packt es aus, unzip braucht es nicht.
if (!fs.existsSync(tool("aapt2"))) {
  runIn(TOOLS, jdk("jar"), "xf", tool("aapt2.jar"), "aapt2");
  fs.chmodSync(tool("aapt2"), 0o755);
}

fs.rmSync(OUT, { recursive: true, force: true });
for (const d of ["classes", "sign", "dex", "gen", "assets"]) fs.mkdirSync(out(d), { recursive: true });
// Flach ablegen: So liegt index.html im Paket genau unter assets/, wo die App sie sucht.
fs.cpSync(path.join(HERE, "..", "web"), out("assets"), { recursive: true });

run(tool("aapt2"), "compile", "--dir", path.join(HERE, "res"), "-o", out("res.zip"));
run(tool("aapt2"), "link", "-I", tool("android.jar"), "--manifest", path.join(HERE, "AndroidManifest.xml"),
  "--min-sdk-version", "26", "--target-sdk-version", "35", "--version-code", VERSION.code, "--version-name", VERSION.name,
  "-A", out("assets"), "--java", out("gen"), "-o", out("app.apk"), out("res.zip"));
run(jdk("javac"), "-nowarn", "-Xlint:-options", "-encoding", "UTF-8", "-source", "11", "-target", "11",
  "-cp", [tool("android.jar"), tool("zxing.jar")].join(path.delimiter), "-d", out("classes"),
  ...files(path.join(HERE, "java"), ".java"), ...files(out("gen"), ".java"));
run(jdk("java"), "-cp", tool("r8.jar"), "com.android.tools.r8.R8", "--release", "--min-api", "26", "--lib", tool("jdk"), "--lib", tool("android.jar"),
  "--pg-conf", path.join(HERE, "proguard.txt"), "--output", out("dex"), ...files(out("classes"), ".class"), tool("zxing.jar"));
run(jdk("jar"), "--update", "--no-manifest", "--file", out("app.apk"), "-C", out("dex"), "classes.dex");

if (!fs.existsSync(ks)) {
  fs.mkdirSync(path.dirname(ks), { recursive: true });
  fs.writeFileSync(pw, randomBytes(16).toString("hex"));
  run(jdk("keytool"), "-genkeypair", "-keystore", ks, "-storetype", "PKCS12", "-storepass:file", pw, "-alias", "raku",
    "-keyalg", "RSA", "-keysize", "3072", "-validity", "20000", "-dname", "CN=Raku Deck");
}
const apk = path.join(HERE, "raku-deck.apk");
run(jdk("javac"), "-encoding", "UTF-8", "-cp", tool("apksig.jar"), "-d", out("sign"), path.join(HERE, "Sign.java"));
run(jdk("java"), "-cp", [tool("apksig.jar"), out("sign")].join(path.delimiter), "Sign", out("app.apk"), apk, ks, pw);
// Landet mit dem APK in der exe, damit die App weiß, ob es etwas Neues gibt.
fs.writeFileSync(path.join(HERE, "version.json"), JSON.stringify({ code: Number(VERSION.code), name: VERSION.name }));
console.log(`Fertig: ${apk} (${Math.round(fs.statSync(apk).size / 1024)} KB)`);
