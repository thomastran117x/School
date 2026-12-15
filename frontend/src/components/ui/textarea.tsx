import { useId, type ComponentProps } from "react";

/** Props for {@link Textarea}. */
export interface TextareaProps extends Omit<ComponentProps<"textarea">, "id" | "value"> {
  /** Persistent visible label; never replaced by a placeholder. */
  label: string;
  value: string;
  /** Optional help text below the label. */
  hint?: string;
  /** Inline error; marks the field invalid and is announced with it. */
  error?: string | null;
  /** Shows "used / limit" characters; the API's limit, not enforced by the browser. */
  limit?: number;
  /** Explicit id; generated when omitted. */
  id?: string;
}

const count = new Intl.NumberFormat("en-CA");

/** Labelled multi-line input with help text, a character count and an inline error. */
export function Textarea({
  label,
  hint,
  error,
  limit,
  id,
  value,
  className = "",
  ...props
}: TextareaProps) {
  const generated = useId();
  const inputId = id ?? generated;
  const hintId = hint ? `${inputId}-hint` : undefined;
  const countId = limit ? `${inputId}-count` : undefined;
  const errorId = error ? `${inputId}-error` : undefined;
  const describedBy = [hintId, countId, errorId].filter(Boolean).join(" ") || undefined;
  const used = [...value].length;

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
      <textarea
        id={inputId}
        value={value}
        aria-invalid={error ? true : undefined}
        aria-describedby={describedBy}
        className={`min-h-32 w-full rounded-md border bg-surface px-3 py-2 text-base text-foreground transition-colors duration-150 focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus ${error ? "border-danger" : "border-border"} ${className}`}
        {...props}
      />
      {limit ? (
        <p
          id={countId}
          className={`text-sm tabular-nums ${used > limit ? "text-danger" : "text-foreground-muted"}`}
        >
          {count.format(used)} of {count.format(limit)} characters
        </p>
      ) : null}
      {error ? (
        <p id={errorId} className="text-sm text-danger">
          {error}
        </p>
      ) : null}
    </div>
  );
}
