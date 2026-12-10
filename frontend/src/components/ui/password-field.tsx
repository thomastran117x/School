"use client";

import { useId, useState } from "react";

import { TextField, type TextFieldProps } from "./text-field";

/** Props for {@link PasswordField}. */
export type PasswordFieldProps = Omit<TextFieldProps, "type" | "trailing">;

/**
 * Password input with a keyboard-operable show/hide toggle.
 *
 * The toggle is a real button with an accessible name and `aria-pressed`, and
 * it never submits the form.
 */
export function PasswordField({ id, ...props }: PasswordFieldProps) {
  const generated = useId();
  const inputId = id ?? generated;
  const [visible, setVisible] = useState(false);

  return (
    <TextField
      {...props}
      id={inputId}
      type={visible ? "text" : "password"}
      trailing={
        <button
          type="button"
          aria-controls={inputId}
          aria-pressed={visible}
          aria-label={visible ? "Hide password" : "Show password"}
          onClick={() => setVisible((shown) => !shown)}
          className="min-h-11 min-w-16 shrink-0 rounded-md border border-border bg-surface px-3 text-sm font-medium text-foreground transition-colors duration-150 hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
        >
          {visible ? "Hide" : "Show"}
        </button>
      }
    />
  );
}
