import { commands } from "@/bindings";
import { ApiError } from "./invoke";

const run = async (command: string, pending: Promise<void>): Promise<void> => {
  try {
    await pending;
  } catch (error) {
    throw new ApiError(command, error);
  }
};

/** Démarre une dictée (barre au repos, zone d'essai). Ne fait rien si une dictée est en cours. */
export const dictationStart = () => run("dictation_start", commands.dictationStart());

/** Arrête l'écoute et colle le texte, comme un second Ctrl+Win. */
export const dictationStop = () => run("dictation_stop", commands.dictationStop());

/** Annule sans coller (la croix de la barre). */
export const dictationCancel = () => run("dictation_cancel", commands.dictationCancel());
