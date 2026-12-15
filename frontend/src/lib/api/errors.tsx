/**
 * Shared translation of {@link ApiError}s into what screens show.
 *
 * Forms map their own expected codes first and fall back to
 * {@link commonFailure} for everything every screen shares.
 */

import { Alert } from "@/components/ui/alert";
import { ApiError } from "@/lib/api/client";

/** A form-level failure shown above the fields. */
export interface FormError {
  title: string;
  detail?: string;
  requestId?: string | null;
}

/**
 * Maps failures every form shares (network, throttling, outages, server
 * errors). Returns `null` for statuses the caller handles itself.
 */
export function commonFailure(error: unknown): FormError | null {
  if (!(error instanceof ApiError) || error.kind === "network") {
    return {
      title: "We couldn't reach the server.",
      detail: "Check your connection and try again.",
    };
  }
  if (error.status === 429) {
    return { title: "Too many attempts.", detail: "Wait a minute, then try again." };
  }
  if (error.status === 503) {
    return {
      title: "This is temporarily unavailable.",
      detail: "Try again in a few moments.",
      requestId: error.requestId,
    };
  }
  if (error.status >= 500) {
    return {
      title: "Something went wrong on our side.",
      detail: "Try again. If it keeps happening, contact support.",
      requestId: error.requestId,
    };
  }
  return null;
}

/**
 * Describes a failed page load: {@link commonFailure}, or a generic message
 * for an unexpected status.
 */
export function loadFailure(error: unknown): FormError {
  return (
    commonFailure(error) ?? {
      title: "We couldn't load this page.",
      detail: "Try again.",
      requestId: error instanceof ApiError ? error.requestId : null,
    }
  );
}

/** Maps the API's 422 field errors onto the form's own field names. */
export function apiFieldErrors(error: unknown): Record<string, string> {
  if (!(error instanceof ApiError) || error.status !== 422) return {};
  const fields: Record<string, string> = {};
  for (const field of error.fields) {
    fields[field.field] ??= sentence(field.message);
  }
  return fields;
}

function sentence(message: string): string {
  const trimmed = message.trim();
  if (!trimmed) return "Check this field.";
  const capital = trimmed[0].toUpperCase() + trimmed.slice(1);
  return /[.!?]$/.test(capital) ? capital : `${capital}.`;
}

/** Renders a {@link FormError} with its reference number. */
export function FormErrorAlert({ error }: { error: FormError }) {
  return (
    <Alert tone="error" title={error.title}>
      {error.detail ? <p>{error.detail}</p> : null}
      {error.requestId ? (
        <p className="mt-1 text-foreground-muted">
          Reference: <span className="tabular-nums">{error.requestId}</span>
        </p>
      ) : null}
    </Alert>
  );
}

/** Inline link styling shared across screens. */
export const LINK_CLASS =
  "text-primary underline underline-offset-2 hover:text-primary-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";
