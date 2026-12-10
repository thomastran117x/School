import type { ReactNode } from "react";

type Tone = "error" | "info" | "success";

const tones: Record<Tone, string> = {
  error: "border-danger text-danger",
  info: "border-border text-foreground",
  success: "border-success text-foreground",
};

/** Props for {@link Alert}. */
export interface AlertProps {
  tone?: Tone;
  /** Short heading; the tone is conveyed in text, not only colour. */
  title: string;
  children?: ReactNode;
  id?: string;
}

/**
 * Inline message that stays in context (never toast-only).
 *
 * Errors use `role="alert"` so they are announced when they appear; other
 * messages use `role="status"`.
 */
export function Alert({ tone = "info", title, children, id }: AlertProps) {
  return (
    <div
      id={id}
      role={tone === "error" ? "alert" : "status"}
      className={`rounded-md border border-l-4 bg-surface px-4 py-3 text-sm ${tones[tone]}`}
    >
      <p className="font-semibold">{title}</p>
      {children ? <div className="mt-1 text-foreground">{children}</div> : null}
    </div>
  );
}
