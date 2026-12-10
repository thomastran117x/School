import { useId, type ComponentProps, type ReactNode } from "react";

/** Props for {@link TextField}. */
export interface TextFieldProps extends Omit<ComponentProps<"input">, "id"> {
  /** Persistent visible label; never replaced by a placeholder. */
  label: string;
  /** Optional help text below the label. */
  hint?: string;
  /** Inline error; marks the input invalid and is announced with it. */
  error?: string | null;
  /** Content rendered inside the field row, after the input (e.g. a toggle). */
  trailing?: ReactNode;
  /** Explicit id; generated when omitted. */
  id?: string;
}

/** Labelled text input with help text and an accessible inline error. */
export function TextField({
  label,
  hint,
  error,
  trailing,
  id,
  className = "",
  ...props
}: TextFieldProps) {
  const generated = useId();
  const inputId = id ?? generated;
  const hintId = hint ? `${inputId}-hint` : undefined;
  const errorId = error ? `${inputId}-error` : undefined;
  const describedBy = [hintId, errorId].filter(Boolean).join(" ") || undefined;

  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={inputId} className="text-sm font-medium text-foreground">
        {label}
      </label>
      {hint ? (
        <p id={hintId} className="text-sm text-foreground-muted">
          {hint}
        </p>
      ) : null}
      <div className="flex items-stretch gap-2">
        <input
          id={inputId}
          aria-invalid={error ? true : undefined}
          aria-describedby={describedBy}
          className={`min-h-11 w-full min-w-0 rounded-md border bg-surface px-3 text-base text-foreground transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus ${error ? "border-danger" : "border-border"} ${className}`}
          {...props}
        />
        {trailing}
      </div>
      {error ? (
        <p id={errorId} className="text-sm text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}
