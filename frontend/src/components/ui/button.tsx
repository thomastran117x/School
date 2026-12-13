import type { ButtonHTMLAttributes } from "react";

export type Variant = "primary" | "secondary" | "destructive" | "ghost";

const variants: Record<Variant, string> = {
  primary:
    "bg-primary text-white hover:bg-primary-hover disabled:hover:bg-primary",
  secondary:
    "border border-border bg-surface text-foreground hover:bg-surface-muted disabled:hover:bg-surface",
  destructive: "bg-danger text-white hover:opacity-90 disabled:hover:opacity-70",
  ghost: "text-primary hover:bg-surface-muted disabled:hover:bg-transparent",
};

/** Props for {@link Button}. */
export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: Variant;
  /** Shows the pending label, disables the button and sets `aria-busy`. */
  pending?: boolean;
  /** Label shown while pending, e.g. "Signing in…". */
  pendingLabel?: string;
}

/**
 * The classes of a button `variant`, for a link that should look like a button
 * (navigation stays a link; actions stay buttons).
 */
export function buttonClasses(variant: Variant = "primary", className = ""): string {
  return `inline-flex min-h-11 items-center justify-center rounded-md px-4 text-sm font-semibold transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-70 ${variants[variant]} ${className}`;
}

/**
 * Button with the design system's variants: one `primary` action per context,
 * `secondary` and `ghost` for the rest, and `destructive` only for actions that
 * delete or cannot be undone.
 */
export function Button({
  variant = "primary",
  pending = false,
  pendingLabel,
  disabled,
  className = "",
  children,
  type = "button",
  ...props
}: ButtonProps) {
  return (
    <button
      type={type}
      disabled={disabled || pending}
      aria-busy={pending || undefined}
      className={buttonClasses(variant, className)}
      {...props}
    >
      {pending && pendingLabel ? pendingLabel : children}
    </button>
  );
}
