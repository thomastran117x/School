/**
 * Field rules for the authentication forms. Error translation shared with
 * other screens lives in `@/lib/api/errors`.
 */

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
