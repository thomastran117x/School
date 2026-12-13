"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useRef, useState, type FormEvent } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { PasswordField } from "@/components/ui/password-field";
import { ApiError } from "@/lib/api/client";
import {
  FormErrorAlert,
  LINK_CLASS,
  apiFieldErrors,
  commonFailure,
  type FormError,
} from "@/lib/api/errors";
import { resetPassword } from "@/lib/auth/api";

import { PASSWORD_MAX, PASSWORD_MIN, newPasswordError } from "./field-rules";
import { useFragmentToken } from "./use-fragment-token";

interface FieldErrors {
  password?: string;
  confirm?: string;
}

/** Sets a new password from a reset link, then sends the user to sign in. */
export function ResetPasswordForm() {
  const router = useRouter();
  const token = useFragmentToken();
  const [password, setPassword] = useState("");
  const [confirm, setConfirm] = useState("");
  const [fieldErrors, setFieldErrors] = useState<FieldErrors>({});
  const [formError, setFormError] = useState<FormError | null>(null);
  const [invalidLink, setInvalidLink] = useState(false);
  const [pending, setPending] = useState(false);
  const submitting = useRef(false);

  if (token === undefined) {
    return (
      <p role="status" className="text-sm text-foreground-muted">
        Loading…
      </p>
    );
  }

  if (token === null || invalidLink) {
    return (
      <div className="flex flex-col gap-4">
        <Alert tone="error" title="This link is invalid or has expired.">
          <p>Reset links work once and expire after 30 minutes.</p>
        </Alert>
        <Link href="/forgot-password" className={`w-fit text-sm ${LINK_CLASS}`}>
          Request a new link
        </Link>
      </div>
    );
  }

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting.current || !token) return;
    const errors: FieldErrors = {};
    const problem = newPasswordError(password);
    if (problem) errors.password = problem;
    if (!errors.password && confirm !== password) errors.confirm = "The passwords don't match.";
    setFieldErrors(errors);
    setFormError(null);
    if (errors.password || errors.confirm) return;
    submitting.current = true;
    setPending(true);
    try {
      await resetPassword(token, password);
      router.replace("/login?reason=password-reset");
    } catch (error) {
      submitting.current = false;
      setPending(false);
      if (error instanceof ApiError && error.code === "invalid_token") {
        setInvalidLink(true);
        return;
      }
      const fields = apiFieldErrors(error);
      if (fields.password) {
        setFieldErrors({ password: fields.password });
        return;
      }
      setFormError(
        commonFailure(error) ?? { title: "We couldn't reset your password.", detail: "Try again." },
      );
    }
  }

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-5">
      {formError ? <FormErrorAlert error={formError} /> : null}
      <PasswordField
        label="New password"
        name="password"
        autoComplete="new-password"
        required
        hint={`${PASSWORD_MIN} to ${PASSWORD_MAX} characters.`}
        value={password}
        onChange={(event) => setPassword(event.target.value)}
        error={fieldErrors.password}
      />
      <PasswordField
        label="Confirm new password"
        name="confirm"
        autoComplete="new-password"
        required
        value={confirm}
        onChange={(event) => setConfirm(event.target.value)}
        error={fieldErrors.confirm}
      />
      <p className="text-sm text-foreground-muted">
        Resetting your password signs you out on every device.
      </p>
      <Button type="submit" pending={pending} pendingLabel="Saving…">
        Set new password
      </Button>
    </form>
  );
}
