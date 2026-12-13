import type { ReactNode } from "react";

/** Props for {@link PageHeader}. */
export interface PageHeaderProps {
  title: string;
  /** One sentence of context under the title. */
  description?: ReactNode;
  /** Page-level actions; at most one should be primary. */
  actions?: ReactNode;
}

/** The page's `<h1>`, a short description and its actions. */
export function PageHeader({ title, description, actions }: PageHeaderProps) {
  return (
    <div className="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
      <div className="min-w-0">
        <h1 className="text-2xl font-semibold break-words text-foreground sm:text-3xl">{title}</h1>
        {description ? (
          <div className="mt-2 text-sm text-foreground-muted">{description}</div>
        ) : null}
      </div>
      {actions ? <div className="flex shrink-0 flex-wrap gap-2">{actions}</div> : null}
    </div>
  );
}
