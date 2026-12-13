import type { ReactNode } from "react";

type Tone = "neutral" | "warning" | "success" | "muted";

const tones: Record<Tone, string> = {
  neutral: "border-border text-foreground",
  warning: "border-warning text-warning",
  success: "border-success text-success",
  muted: "border-border bg-surface-muted text-foreground-muted",
};

/** Props for {@link Badge}. */
export interface BadgeProps {
  tone?: Tone;
  /** The status in words; colour only reinforces it. */
  children: ReactNode;
}

/** Short status label, e.g. "Draft" or "Archived". */
export function Badge({ tone = "neutral", children }: BadgeProps) {
  return (
    <span
      className={`inline-flex items-center rounded-md border px-2 py-0.5 text-xs font-semibold ${tones[tone]}`}
    >
      {children}
    </span>
  );
}
