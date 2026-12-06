import type { Result } from "@/bindings";
import type { Timestamp } from "./types";

/**
 * Une commande a échoué, ou le back ne l'a pas. `message` est le
 * message propre au back, déjà rédigé en français pour la personne.
 */
export class ApiError extends Error {
  readonly command: string;
  /** La commande n'est pas enregistrée dans ce build du back. */
  readonly missing: boolean;

  constructor(command: string, cause: unknown) {
    const detail = typeof cause === "string" ? cause : cause instanceof Error ? cause.message : "";
    super(detail);
    this.name = "ApiError";
    this.command = command;
    this.missing = isMissingCommand(detail);
  }
}

/** Tauri rejette une commande inconnue avec "Command <name> not found". */
export const isMissingCommand = (message: string): boolean =>
  /command\s+\S+\s+not found/i.test(message) || /not allowed|unknown command/i.test(message);

/**
 * Déballe une commande générée (`commands.x()` de src/bindings.ts) : ses données,
 * ou une ApiError qui porte le message du back.
 */
export const unwrap = async <T>(command: string, pending: Promise<Result<T, string>>): Promise<T> => {
  let result: Result<T, string>;
  try {
    result = await pending;
  } catch (error) {
    throw new ApiError(command, error);
  }
  if (result.status === "error") throw new ApiError(command, result.error);
  return result.data;
};

/**
 * Le message du back à afficher sous un titre générique, quand il y en a un
 * qui vaut d'être montré (pas pour une commande absente du build).
 */
export const errorDetail = (error: unknown): string | undefined =>
  error instanceof ApiError && !error.missing && error.message.trim() ? error.message : undefined;

/**
 * Une date du back convertie en Date. Les commandes envoient des millisecondes Unix ; les secondes et
 * les chaînes ISO restent lues. Une valeur illisible donne l'époque Unix.
 */
export const toDate = (value: Timestamp): Date => {
  if (typeof value === "number") {
    // Sous 1e12, ce ne peut être que des secondes (1e12 ms tombe en 2001).
    return new Date(value < 1e12 ? value * 1000 : value);
  }
  const parsed = Date.parse(value);
  if (!Number.isNaN(parsed)) return new Date(parsed);
  const numeric = Number(value);
  return Number.isFinite(numeric) ? toDate(numeric) : new Date(0);
};
