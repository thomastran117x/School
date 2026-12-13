"use client";

import { useEffect, useRef, useState, type FormEvent } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { TextField } from "@/components/ui/text-field";
import { FormErrorAlert, commonFailure, type FormError } from "@/lib/api/errors";
import { resendVerification } from "@/lib/auth/api";

import { emailError } from "./field-rules";

/** Seconds before another link can be requested; matches the API's cooldown. */
export const RESEND_COOLDOWN_SECONDS = 60;

/** Props for {@link ResendVerification}. */
export interface ResendVerificationProps {
  /** The address to send to; when absent the user types it. */
  email?: string;
}

/**
 * "Send a new link" for email verification.
 *
 * The confirmation is the same for every address, because the API does not
 * say whether an account exists. The button rests for a minute after each send.
 */
export function ResendVerification({ email: knownEmail }: ResendVerificationProps) {
  const [email, setEmail] = useState(knownEmail ?? "");
  const [fieldError, setFieldError] = useState<string | undefined>();
  const [formError, setFormError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);
  const [sent, setSent] = useState(false);
  const [cooldown, setCooldown] = useState(0);
  const sending = useRef(false);

  useEffect(() => {
    if (cooldown <= 0) return;
    const timer = setTimeout(() => setCooldown((seconds) => seconds - 1), 1000);
    return () => clearTimeout(timer);
  }, [cooldown]);

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (sending.current || cooldown > 0) return;
    const problem = emailError(email);
    setFieldError(problem);
    setFormError(null);
    if (problem) return;
    sending.current = true;
    setPending(true);
    try {
      await resendVerification(email.trim());
      setSent(true);
      setCooldown(RESEND_COOLDOWN_SECONDS);
    } catch (error) {
      setFormError(
        commonFailure(error) ?? { title: "We couldn't send a new link.", detail: "Try again." },
      );
    } finally {
      sending.current = false;
      setPending(false);
    }
  }

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-3">
      {formError ? <FormErrorAlert error={formError} /> : null}
      {sent ? (
        <Alert tone="success" title="If that address needs confirming, a new link is on its way.">
          <p>It can take a few minutes to arrive. Check your spam folder too.</p>
        </Alert>
      ) : null}
      {knownEmail ? null : (
        <TextField
          label="Email address"
          name="email"
          type="email"
          autoComplete="email"
          inputMode="email"
          spellCheck={false}
          value={email}
          onChange={(event) => setEmail(event.target.value)}
          error={fieldError}
        />
      )}
      <Button
        type="submit"
        variant="secondary"
        pending={pending}
        pendingLabel="Sending…"
        disabled={cooldown > 0}
      >
        {cooldown > 0 ? `Send a new link (${cooldown}s)` : "Send a new link"}
      </Button>
    </form>
  );
}
