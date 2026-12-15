"use client";

import Link from "next/link";
import { useSearchParams } from "next/navigation";
import { useRef, useState, type FormEvent } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { TextField } from "@/components/ui/text-field";
import { FormErrorAlert, LINK_CLASS, commonFailure, type FormError } from "@/lib/api/errors";
import { forgotPassword } from "@/lib/auth/api";

import { emailError } from "./field-rules";

/**
 * Requests a password-reset email. The confirmation is the same whether or not
 * the address has an account.
 */
export function ForgotPasswordForm() {
  const searchParams = useSearchParams();
  const [email, setEmail] = useState(searchParams.get("email") ?? "");
  const [fieldError, setFieldError] = useState<string | undefined>();
  const [formError, setFormError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);
  const [sentTo, setSentTo] = useState<string | null>(null);
  const submitting = useRef(false);
  const input = useRef<HTMLInputElement>(null);

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting.current) return;
    const problem = emailError(email);
    setFieldError(problem);
    setFormError(null);
    if (problem) {
      input.current?.focus();
      return;
    }
    submitting.current = true;
    setPending(true);
    try {
      await forgotPassword(email.trim());
      setSentTo(email.trim());
    } catch (error) {
      setFormError(
        commonFailure(error) ?? { title: "We couldn't send the email.", detail: "Try again." },
      );
    } finally {
      submitting.current = false;
      setPending(false);
    }
  }

  if (sentTo) {
    return (
      <div className="flex flex-col gap-4">
        <Alert tone="success" title="Check your email">
          <p>
            If an account uses <strong className="break-all">{sentTo}</strong>, we sent
            instructions to reset its password. The link expires in 30 minutes.
          </p>
          <p className="mt-2">
            If you sign in with Google or Microsoft, the email explains how instead.
          </p>
        </Alert>
        <Link href="/login" className={`w-fit text-sm ${LINK_CLASS}`}>
          Back to sign in
        </Link>
      </div>
    );
  }

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-5">
      {formError ? <FormErrorAlert error={formError} /> : null}
      <TextField
        ref={input}
        label="Email address"
        name="email"
        type="email"
        autoComplete="email"
        inputMode="email"
        spellCheck={false}
        required
        value={email}
        onChange={(event) => setEmail(event.target.value)}
        error={fieldError}
      />
      <Button type="submit" pending={pending} pendingLabel="Sending…">
        Send reset link
      </Button>
      <Link href="/login" className={`w-fit text-sm ${LINK_CLASS}`}>
        Back to sign in
      </Link>
    </form>
  );
}
