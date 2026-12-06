import React from "react";

/** Un H1 qui nomme l'écran, une phrase d'introduction en muted, les actions à droite. */
export const PageHeader: React.FC<{
  title: string;
  lead?: React.ReactNode;
  actions?: React.ReactNode;
}> = ({ title, lead, actions }) => (
  <header className="flex flex-wrap items-end justify-between gap-u5">
    <div className="min-w-0 flex-1">
      <h1 className="ubd-page-title">{title}</h1>
      {lead && <div className="ubd-lead mt-u2">{lead}</div>}
    </div>
    {actions && <div className="flex shrink-0 flex-wrap items-center gap-u3">{actions}</div>}
  </header>
);
