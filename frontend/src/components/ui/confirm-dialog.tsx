"use client";

import type { ReactNode } from "react";

import { FormErrorAlert, type FormError } from "@/lib/api/errors";

import { Button } from "./button";
import { Dialog } from "./dialog";

/** Props for {@link ConfirmDialog}. */
export interface ConfirmDialogProps {
  open: boolean;
  title: string;
  /** The consequences, in plain words. */
  description: ReactNode;
  confirmLabel: string;
  /** Shown on the confirm button while the action runs, e.g. "Archiving…". */
  pendingLabel: string;
  /** `destructive` for actions that remove something or cannot be undone. */
  tone?: "primary" | "destructive";
  pending?: boolean;
  /** Why the last attempt failed; the dialog stays open to try again. */
  error?: FormError | null;
  onConfirm: () => void;
  onCancel: () => void;
}

/**
 * Asks before a consequential action. Focus starts on "Cancel", so pressing
 * Enter by habit never confirms.
 */
export function ConfirmDialog({
  open,
  title,
  description,
  confirmLabel,
  pendingLabel,
  tone = "primary",
  pending = false,
  error = null,
  onConfirm,
  onCancel,
}: ConfirmDialogProps) {
  return (
    <Dialog
      open={open}
      onClose={() => {
        if (!pending) onCancel();
      }}
      title={title}
      description={description}
    >
      {error ? <FormErrorAlert error={error} /> : null}
      <div className="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
        <Button variant="secondary" onClick={onCancel} disabled={pending}>
          Cancel
        </Button>
        <Button variant={tone} onClick={onConfirm} pending={pending} pendingLabel={pendingLabel}>
          {confirmLabel}
        </Button>
      </div>
    </Dialog>
  );
}
