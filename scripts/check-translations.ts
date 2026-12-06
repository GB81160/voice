/**
 * Voice n'embarque qu'une langue (fr). Ce contrôle vérifie que chaque clé de
 * traduction utilisée par l'interface existe dans src/i18n/locales/fr/translation.json :
 *   - clés statiques : t("a.b"), i18nKey="a.b", labelKey: "a.b", title: "errors.x" ;
 *   - clés dynamiques : t(`a.b.${x}`) exige que l'objet "a.b" existe ;
 *   - pluriels : "a.b" est trouvée sous "a.b", "a.b_one" ou "a.b_other".
 * Il vérifie aussi les sections que lit le build Rust (tray, errors.*Title).
 *
 * Usage : bun run check:translations
 */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";

type Json = string | { [key: string]: Json };

const root = join(import.meta.dir, "..");
const src = join(root, "src");
const fr = JSON.parse(
  readFileSync(join(src, "i18n/locales/fr/translation.json"), "utf-8"),
) as Record<string, Json>;

const lookup = (path: string): Json | undefined =>
  path.split(".").reduce<Json | undefined>((node, part) => {
    if (node === undefined || typeof node === "string") return undefined;
    return node[part];
  }, fr);

const hasKey = (key: string) =>
  typeof lookup(key) === "string" ||
  typeof lookup(`${key}_one`) === "string" ||
  typeof lookup(`${key}_other`) === "string";

const sources = (dir: string): string[] =>
  readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return sources(path);
    const isCode = /\.(ts|tsx)$/.test(name);
    return isCode && !name.endsWith(".test.ts") && name !== "bindings.ts" ? [path] : [];
  });

const STATIC = [
  /\bt\(\s*["']([a-zA-Z0-9_.]+)["']/g,
  /i18nKey=["']([a-zA-Z0-9_.]+)["']/g,
  /labelKey:\s*["']([a-zA-Z0-9_.]+)["']/g,
  /title:\s*["'](errors\.[a-zA-Z0-9_.]+)["']/g,
  /["'](models\.errors\.[a-zA-Z0-9_]+)["']/g,
  /["'](shortcut\.how\.[a-zA-Z0-9_]+)["']/g,
];
const DYNAMIC = /\bt\(\s*`([a-zA-Z0-9_.]+)\.\$\{/g;

const problems: string[] = [];
let checked = 0;

for (const file of sources(src)) {
  const code = readFileSync(file, "utf-8");
  const where = relative(root, file);
  for (const pattern of STATIC) {
    for (const match of code.matchAll(pattern)) {
      checked++;
      if (!hasKey(match[1])) problems.push(`${where} : clé absente « ${match[1]} »`);
    }
  }
  for (const match of code.matchAll(DYNAMIC)) {
    checked++;
    const node = lookup(match[1]);
    if (node === undefined || typeof node === "string") {
      problems.push(`${where} : groupe absent « ${match[1]}.* »`);
    }
  }
}

// Le build Rust (src-tauri/build.rs) compile le menu de la zone de notification et les
// titres des avis à partir de ces clés.
const TRAY_FIELDS = [
  "settings",
  "checkUpdates",
  "copyLastTranscript",
  "unloadModel",
  "model",
  "quit",
  "cancel",
  "language",
  "autoLanguage",
  "otherLanguages",
];
for (const field of TRAY_FIELDS) {
  checked++;
  if (!hasKey(`tray.${field}`)) problems.push(`tray.${field} manque (lu par build.rs)`);
}

if (problems.length > 0) {
  console.error(problems.join("\n"));
  console.error(`${problems.length} problème(s) de traduction.`);
  process.exit(1);
}
console.log(`Traductions : ${checked} références vérifiées, toutes présentes en français.`);
