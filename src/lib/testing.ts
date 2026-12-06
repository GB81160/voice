/**
 * Outil de test minimal pour la logique pure du front, lancé avec Bun
 * (`bun run test:front`). Chaque fichier de test appelle `test()` à l'import ; une
 * assertion en échec lève une exception, que scripts/test-front.ts signale avant de sortir avec un code non nul.
 */
export const test = (name: string, fn: () => void | Promise<void>) => {
  const done = () => console.log(`  ok  ${name}`);
  const result = fn();
  if (result instanceof Promise) return result.then(done);
  done();
};
