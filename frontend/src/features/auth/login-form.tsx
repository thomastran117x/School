"use client";

import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { useEffect, useRef, useState, type FormEvent } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { PasswordField } from "@/components/ui/password-field";
import { TextField } from "@/components/ui/text-field";
import { ApiError } from "@/lib/api/client";
import { FormErrorAlert, LINK_CLASS } from "@/lib/api/errors";
import { enabledProviders } from "@/lib/auth/providers";
import { useSession } from "@/lib/auth/session";
import { HOME_PATH } from "@/lib/auth/types";

import { EMAIL_PATTERN } from "./field-rules";
import { ProviderButtons } from "./provider-buttons";

interface FieldErrors {
  email?: string;
  password?: string;
}

interface FormError {
  title: string;
  detail?: string;
  requestId?: string | null;
}

function validate(email: string, password: string): FieldErrors {
  const errors: FieldErrors = {};
  if (!email.trim()) errors.email = "Enter your email address.";
  else if (!EMAIL_PATTERN.test(email.trim()))
    errors.email = "Enter an email address like name@example.com.";
  if (!password) errors.password = "Enter your password.";
  return errors;
}

/** Maps an API failure to a message that never reveals whether an account exists. */
function describe(error: unknown): FormError {
  if (!(error instanceof ApiError) || error.kind === "network") {
    return {
      title: "We couldn't reach the server.",
      detail: "Check your connection and try again.",
    };
  }
  switch (error.status) {
    case 401:
    case 422:
      return {
        title: "Email or password is incorrect.",
        detail: "Check both and try again.",
      };
    case 429:
      return {
        title: "Too many sign-in attempts.",
        detail: "Wait a minute, then try again.",
      };
    case 503:
      return {
        title: "Sign-in is temporarily unavailable.",
        detail: "Try again in a few moments.",
        requestId: error.requestId,
      };
    default:
      return {
        title: "Something went wrong on our side.",
        detail: "Try again. If it keeps happening, contact support.",
        requestId: error.requestId,
      };
  }
}

/** Notice for `?reason=` set by flows that send the user here. */
function notice(reason: string | null): string | null {
  if (reason === "expired") return "Your session has expired. Sign in again to continue.";
  if (reason === "signed-out") return "You have signed out.";
  if (reason === "password-reset")
    return "Your password has been reset. Sign in with your new password.";
  if (reason === "account-deleted") return "Your account has been deleted.";
  return null;
}

/**
 * Email and password sign-in.
 *
 * On mount it tries once to resume an existing session from the refresh
 * cookie and, if that works, moves on to the user's home. It never redirects
 * to the login page itself, so it cannot loop.
 */
export function LoginForm() {
  const router = useRouter();
  const searchParams = useSearchParams();
  const { signInWithPassword, restore } = useSession();

  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [fieldErrors, setFieldErrors] = useState<FieldErrors>({});
  const [formError, setFormError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);
  const submitting = useRef(false);
  const emailInput = useRef<HTMLInputElement>(null);
  const passwordInput = useRef<HTMLInputElement>(null);

  useEffect(() => {
    let cancelled = false;
    restore()
      .then((user) => {
        if (user && !cancelled) router.replace(HOME_PATH);
      })
      .catch(() => {
        // Outage while resuming: stay on the form; signing in will report it.
      });
    return () => {
      cancelled = true;
    };
  }, [restore, router]);

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    // Guards against a second submit before React re-renders the disabled button.
    if (submitting.current) return;

    const errors = validate(email, password);
    setFieldErrors(errors);
    setFormError(null);
    if (errors.email || errors.password) {
      (errors.email ? emailInput : passwordInput).current?.focus();
      return;
    }

    submitting.current = true;
    setPending(true);
    try {
      // Waits for the mount-time session check, so it cannot undo this login.
      await signInWithPassword(email.trim(), password);
      router.replace(HOME_PATH);
    } catch (error) {
      setFormError(describe(error));
      setPassword("");
      submitting.current = false;
      setPending(false);
    }
  }

  const reason = notice(searchParams.get("reason"));
  const providers = enabledProviders();

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-5">
      {reason && !formError ? <Alert title={reason} /> : null}
      {formError ? <FormErrorAlert error={formError} /> : null}

      <TextField
        ref={emailInput}
        label="Email address"
        name="email"
        type="email"
        autoComplete="username"
        inputMode="email"
        spellCheck={false}
        required
        value={email}
        onChange={(event) => setEmail(event.target.value)}
        error={fieldErrors.email}
      />
      <PasswordField
        ref={passwordInput}
        label="Password"
        name="password"
        autoComplete="current-password"
        required
        value={password}
        onChange={(event) => setPassword(event.target.value)}
        error={fieldErrors.password}
      />

      <div className="flex flex-col gap-3">
        <Button type="submit" pending={pending} pendingLabel="Signing in…">
          Sign in
        </Button>
        <p aria-live="polite" className="sr-only">
          {pending ? "Signing in…" : ""}
        </p>
      </div>

      {providers.length > 0 ? (
        <div className="flex flex-col gap-3">
          <p className="text-center text-sm text-foreground-muted">or</p>
          <ProviderButtons providers={providers} />
        </div>
      ) : null}

      <div className="flex flex-col gap-2 text-sm">
        <Link href="/forgot-password" className={`w-fit ${LINK_CLASS}`}>
          Forgot your password?
        </Link>
        <p className="text-foreground-muted">
          New here?{" "}
          <Link href="/signup" className={LINK_CLASS}>
            Create an account
          </Link>
        </p>
      </div>
    </form>
  );
}
