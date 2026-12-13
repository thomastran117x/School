"use client";

import Link from "next/link";
import { useRef, useState, type FormEvent } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { PasswordField } from "@/components/ui/password-field";
import { TextField } from "@/components/ui/text-field";
import {
  FormErrorAlert,
  LINK_CLASS,
  apiFieldErrors,
  commonFailure,
  type FormError,
} from "@/lib/api/errors";
import { signup } from "@/lib/auth/api";
import { enabledProviders } from "@/lib/auth/providers";

import { PASSWORD_MAX, PASSWORD_MIN, emailError, newPasswordError } from "./field-rules";
import { ProviderButtons } from "./provider-buttons";
import { ResendVerification } from "./resend-verification";

/** Longest display name the API accepts. */
const NAME_MAX = 120;

interface FieldErrors {
  display_name?: string;
  email?: string;
  password?: string;
}

function validate(name: string, email: string, password: string): FieldErrors {
  const errors: FieldErrors = {};
  if (!name.trim()) errors.display_name = "Enter your name.";
  else if ([...name.trim()].length > NAME_MAX)
    errors.display_name = `Use at most ${NAME_MAX} characters.`;
  const emailProblem = emailError(email);
  if (emailProblem) errors.email = emailProblem;
  const passwordProblem = newPasswordError(password);
  if (passwordProblem) errors.password = passwordProblem;
  return errors;
}

/**
 * Student signup.
 *
 * A valid request always ends on the same "check your email" panel, whether or
 * not the address is already registered: the API answers both the same way and
 * emails the address's owner instead.
 */
export function SignupForm() {
  const [name, setName] = useState("");
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const [fieldErrors, setFieldErrors] = useState<FieldErrors>({});
  const [formError, setFormError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);
  const [submittedEmail, setSubmittedEmail] = useState<string | null>(null);
  const submitting = useRef(false);
  const nameInput = useRef<HTMLInputElement>(null);
  const emailInput = useRef<HTMLInputElement>(null);
  const passwordInput = useRef<HTMLInputElement>(null);

  function focusFirst(errors: FieldErrors) {
    if (errors.display_name) nameInput.current?.focus();
    else if (errors.email) emailInput.current?.focus();
    else if (errors.password) passwordInput.current?.focus();
  }

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting.current) return;
    const errors = validate(name, email, password);
    setFieldErrors(errors);
    setFormError(null);
    if (Object.keys(errors).length > 0) {
      focusFirst(errors);
      return;
    }
    submitting.current = true;
    setPending(true);
    try {
      await signup({ email: email.trim(), password, display_name: name.trim() });
      setSubmittedEmail(email.trim());
      setPassword("");
    } catch (error) {
      const fromApi = apiFieldErrors(error) as FieldErrors;
      if (Object.keys(fromApi).length > 0) {
        setFieldErrors(fromApi);
        focusFirst(fromApi);
      } else {
        setFormError(
          commonFailure(error) ?? {
            title: "We couldn't create your account.",
            detail: "Check your details and try again.",
          },
        );
      }
    } finally {
      submitting.current = false;
      setPending(false);
    }
  }

  if (submittedEmail) {
    return (
      <div className="flex flex-col gap-5">
        <Alert tone="success" title="Check your email">
          <p>
            We sent a message to <strong className="break-all">{submittedEmail}</strong>. Open the
            link in it to confirm your address. The link expires in 24 hours.
          </p>
          <p className="mt-2">
            You can sign in now; some features wait until your address is confirmed.
          </p>
        </Alert>
        <ResendVerification email={submittedEmail} />
        <Link href="/login" className={`w-fit text-sm ${LINK_CLASS}`}>
          Go to sign in
        </Link>
      </div>
    );
  }

  const providers = enabledProviders();

  return (
    <div className="flex flex-col gap-6">
      <form noValidate onSubmit={onSubmit} className="flex flex-col gap-5">
        {formError ? <FormErrorAlert error={formError} /> : null}
        <TextField
          ref={nameInput}
          label="Name"
          name="display_name"
          autoComplete="name"
          required
          maxLength={NAME_MAX}
          hint="Shown to your instructors and classmates."
          value={name}
          onChange={(event) => setName(event.target.value)}
          error={fieldErrors.display_name}
        />
        <TextField
          ref={emailInput}
          label="Email address"
          name="email"
          type="email"
          autoComplete="email"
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
          autoComplete="new-password"
          required
          hint={`${PASSWORD_MIN} to ${PASSWORD_MAX} characters. A short phrase is easier to remember.`}
          value={password}
          onChange={(event) => setPassword(event.target.value)}
          error={fieldErrors.password}
        />
        <div className="flex flex-col gap-3">
          <Button type="submit" pending={pending} pendingLabel="Creating account…">
            Create account
          </Button>
          <p aria-live="polite" className="sr-only">
            {pending ? "Creating account…" : ""}
          </p>
        </div>
      </form>

      {providers.length > 0 ? (
        <div className="flex flex-col gap-3">
          <p className="text-center text-sm text-foreground-muted">or</p>
          <ProviderButtons providers={providers} label={(provider) => `Sign up with ${provider}`} />
        </div>
      ) : null}

      <p className="text-sm text-foreground-muted">
        Already have an account?{" "}
        <Link href="/login" className={LINK_CLASS}>
          Sign in
        </Link>
      </p>
    </div>
  );
}
