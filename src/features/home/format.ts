/** La salutation selon l'heure : "Bonjour" jusqu'à 18 h, "Bonsoir" après. */
export const greetingKey = (hour: number): "morning" | "evening" =>
  hour >= 18 || hour < 4 ? "evening" : "morning";

const integer = new Intl.NumberFormat("fr-FR", { maximumFractionDigits: 0 });

export const formatCount = (value: number): string => integer.format(value);

/** Des minutes sous la forme "45 min", "2 h", "2 h 05". */
/** Les valeurs mixtes ("2 h 05") portent leur propre unité, donc `unit` vaut null. */
export const formatMinutes = (minutes: number): { value: string; unit: "min" | "h" | null } => {
  const total = Math.max(0, Math.round(minutes));
  if (total < 60) return { value: integer.format(total), unit: "min" };
  const hours = Math.floor(total / 60);
  const rest = total % 60;
  if (rest === 0) return { value: integer.format(hours), unit: "h" };
  return { value: `${integer.format(hours)} h ${String(rest).padStart(2, "0")}`, unit: null };
};
