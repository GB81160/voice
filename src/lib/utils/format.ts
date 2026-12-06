/** Le nombre d'octets dans un mégaoctet (Mio), comme le comptent les tailles de modèles et les vitesses de téléchargement. */
export const BYTES_PER_MB = 1024 * 1024;

const number = (value: number, digits: number) =>
  new Intl.NumberFormat("fr-FR", {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(value);

/** "2,5 Go", "850 Mo", ou null quand la taille est inconnue. */
export const formatModelSize = (
  sizeMb: number | null | undefined,
): string | null => {
  if (!sizeMb || !Number.isFinite(sizeMb) || sizeMb <= 0) return null;
  if (sizeMb >= 1024) {
    const sizeGb = sizeMb / 1024;
    return `${number(sizeGb, sizeGb >= 10 ? 0 : 1)} Go`;
  }
  return `${number(sizeMb, sizeMb >= 100 ? 0 : 1)} Mo`;
};

/** Un nombre d'octets sous la forme "1,2 Go" ou "340 Mo". */
export const formatBytes = (bytes: number): string =>
  formatModelSize(bytes / BYTES_PER_MB) ?? number(0, 0);
