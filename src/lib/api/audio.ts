import { commands } from "@/bindings";
import { ApiError, unwrap } from "./invoke";

/**
 * Test du micro hors dictée : le back envoie `mic-level` en continu à la
 * fenêtre principale jusqu'à micTestStop, deux minutes au plus. Rien n'est enregistré.
 */
export const micTestStart = (device: string | null = null) => unwrap("mic_test_start", commands.micTestStart(device));

export const micTestStop = async (): Promise<void> => {
  try {
    await commands.micTestStop();
  } catch (error) {
    throw new ApiError("mic_test_stop", error);
  }
};
