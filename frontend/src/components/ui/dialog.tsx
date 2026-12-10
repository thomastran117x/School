"use client";

import { useEffect, useId, useRef, type ReactNode } from "react";

/** Props for {@link Dialog}. */
export interface DialogProps {
  open: boolean;
  /** Called when the user dismisses the dialog (Escape or a close control). */
  onClose: () => void;
  title: string;
  /** Optional sentence under the title, linked as the dialog's description. */
  description?: ReactNode;
  children: ReactNode;
}

/**
 * Modal dialog on the native `<dialog>` element.
 *
 * `showModal()` makes the rest of the page inert, traps focus and closes on
 * Escape. Focus moves into the dialog on open and returns to the element that
 * opened it on close.
 */
export function Dialog({ open, onClose, title, description, children }: DialogProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const opener = useRef<Element | null>(null);
  const titleId = useId();
  const descriptionId = useId();

  useEffect(() => {
    const element = dialog.current;
    if (!element) return;
    if (open && !element.open) {
      opener.current = document.activeElement;
      element.showModal();
      const first = element.querySelector<HTMLElement>(
        "input, button:not([data-dialog-close]), [href], select, textarea",
      );
      first?.focus();
    } else if (!open && element.open) {
      element.close();
    }
  }, [open]);

  useEffect(() => {
    const element = dialog.current;
    if (!element) return;
    const returnFocus = () => {
      if (opener.current instanceof HTMLElement) opener.current.focus();
    };
    const cancel = (event: Event) => {
      event.preventDefault();
      onClose();
    };
    element.addEventListener("close", returnFocus);
    element.addEventListener("cancel", cancel);
    return () => {
      element.removeEventListener("close", returnFocus);
      element.removeEventListener("cancel", cancel);
    };
  }, [onClose]);

  return (
    <dialog
      ref={dialog}
      aria-labelledby={titleId}
      aria-describedby={description ? descriptionId : undefined}
      className="m-auto w-[min(100%-2rem,32rem)] rounded-lg border border-border bg-surface p-0 text-foreground shadow-lg backdrop:bg-black/40"
    >
      {open ? (
        <div className="flex flex-col gap-4 p-6">
          <div className="flex items-start justify-between gap-4">
            <h2 id={titleId} className="text-lg font-semibold">
              {title}
            </h2>
            <button
              type="button"
              data-dialog-close
              onClick={onClose}
              aria-label="Close"
              className="-m-2 inline-flex size-11 items-center justify-center rounded-md text-foreground-muted hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
            >
              <span aria-hidden="true">×</span>
            </button>
          </div>
          {description ? (
            <div id={descriptionId} className="text-sm text-foreground-muted">
              {description}
            </div>
          ) : null}
          {children}
        </div>
      ) : null}
    </dialog>
  );
}
