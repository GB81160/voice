/**
 * L'historique stocke le nom du programme (`notepad`, `msedge`, `olk`) : la
 * liste affiche à la place le nom que les gens connaissent. Les écrans de Windows lui-même
 * (écran de verrouillage, barre des tâches, bureau) ne sont pas une application à nommer.
 */
const KNOWN: Record<string, string | null> = {
  notepad: "Bloc-notes",
  winword: "Word",
  excel: "Excel",
  powerpnt: "PowerPoint",
  onenote: "OneNote",
  outlook: "Outlook",
  olk: "Outlook",
  hxoutlook: "Courrier",
  thunderbird: "Thunderbird",
  msedge: "Edge",
  chrome: "Chrome",
  firefox: "Firefox",
  brave: "Brave",
  opera: "Opera",
  arc: "Arc",
  code: "VS Code",
  cursor: "Cursor",
  windowsterminal: "Terminal",
  powershell: "PowerShell",
  cmd: "Invite de commandes",
  slack: "Slack",
  discord: "Discord",
  "ms-teams": "Teams",
  teams: "Teams",
  whatsapp: "WhatsApp",
  signal: "Signal",
  telegram: "Telegram",
  notion: "Notion",
  obsidian: "Obsidian",
  soffice: "LibreOffice",
  onlyoffice: "ONLYOFFICE",
  desktopeditors: "ONLYOFFICE",
  voice: "Voice",
  lockapp: null,
  explorer: null,
  searchhost: null,
  shellexperiencehost: null,
  startmenuexperiencehost: null,
};

/** Le nom à afficher pour un nom de programme stocké, ou null pour n'en afficher aucun. */
export const displayAppName = (program: string | null | undefined): string | null => {
  const key = program?.trim().toLowerCase().replace(/\.exe$/, "");
  if (!key) return null;
  if (key in KNOWN) return KNOWN[key];
  return key.charAt(0).toUpperCase() + key.slice(1);
};
