import React from "react";

/** Ce qu'affiche un écran qui n'a encore rien : une icône, un titre, une phrase, des actions. */
export const EmptyState: React.FC<{
  icon: React.ReactNode;
  title: string;
  children?: React.ReactNode;
  actions?: React.ReactNode;
  className?: string;
}> = ({ icon, title, children, actions, className = "" }) => (
  <div
    className={`ubd-card flex flex-col items-center gap-u4 px-u7 py-[44px] text-center ${className}`}
  >
    <span className="flex h-[52px] w-[52px] items-center justify-center rounded-card border border-accent-line bg-accent-soft text-ink">
      {icon}
    </span>
    <div className="max-w-[420px]">
      <h2 className="ubd-card-title">{title}</h2>
      {children && <div className="mt-u2 text-muted">{children}</div>}
    </div>
    {actions && <div className="mt-u1 flex flex-wrap justify-center gap-u3">{actions}</div>}
  </div>
);
