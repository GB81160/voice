/**
 * Lance avec Bun chaque `*.test.ts` de src/. Les tests sont de simples modules
 * qui vérifient dès l'import (voir src/lib/testing.ts) ; le premier échec arrête
 * l'exécution avec un code de sortie non nul.
 *
 * Usage : bun run test:front
 */
import { readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { pathToFileURL } from "node:url";

const root = join(import.meta.dir, "..", "src");

const findTests = (dir: string): string[] =>
  readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return findTests(path);
    return name.endsWith(".test.ts") ? [path] : [];
  });

const files = findTests(root).sort();
for (const file of files) {
  console.log(relative(root, file));
  try {
    await import(pathToFileURL(file).href);
  } catch (error) {
    console.error(`ÉCHEC dans ${relative(root, file)} :`, error);
    process.exit(1);
  }
}
console.log(`${files.length} fichiers de test passés.`);
