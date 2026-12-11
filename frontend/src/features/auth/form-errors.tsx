import { Alert } from "@/components/ui/alert";
import { ApiError } from "@/lib/api/client";

/** Light client-side check; the API is authoritative. */
export const EMAIL_PATTERN = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

/** Password rule shared with the API: 12 to 128 characters, not only spaces. */
export const PASSWORD_MIN = 12;
export const PASSWORD_MAX = 128;

/** Returns an inline error for an email field, or `undefined` when it looks valid. */
export function emailError(value: string): string | undefined {
  if (!value.trim()) return "Enter your email address.";
  if (!EMAIL_PATTERN.test(value.trim())) return "Enter an email address like name@example.com.";
  return undefined;
}

/** Returns an inline error for a new password, or `undefined` when it meets the rule. */
export function newPasswordError(value: string): string | undefined {
  if (!value) return "Enter a password.";
  if (!value.trim()) return "Use characters other than spaces.";
  if ([...value].length < PASSWORD_MIN) return `Use at least ${PASSWORD_MIN} characters.`;
  if ([...value].length > PASSWORD_MAX) return `Use at most ${PASSWORD_MAX} characters.`;
  return undefined;
}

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

/** Link styling shared by the authentication screens. */
export const LINK_CLASS =
  "text-primary underline underline-offset-2 hover:text-primary-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus";
