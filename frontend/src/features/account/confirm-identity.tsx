"use client";

import { useRef, useState, type FormEvent } from "react";

import { Button } from "@/components/ui/button";
import { PasswordField } from "@/components/ui/password-field";
import { reauthenticate } from "@/lib/account/api";
import { ApiError } from "@/lib/api/client";
import { startOAuth } from "@/lib/auth/api";
import { PROVIDER_NAMES } from "@/lib/auth/providers";
import type { OAuthProvider } from "@/lib/auth/types";
import { FormErrorAlert, commonFailure, type FormError } from "@/features/auth/form-errors";
import { ProviderButtons } from "@/features/auth/provider-buttons";

import { SessionEnded, useAuthed } from "./use-authed";

/** Props for {@link ConfirmIdentity}. */
export interface ConfirmIdentityProps {
  /** Whether the account has a password; otherwise a linked provider confirms. */
  hasPassword: boolean;
  /** Providers linked to the account, for password-less accounts. */
  linkedProviders: OAuthProvider[];
  /** Called once the password was confirmed. */
  onConfirmed: () => void;
  /** Called before leaving for a provider, to resume the action afterwards. */
  onLeave: () => void;
}

/**
 * Step-up before a sensitive action: the account's password, or a fresh sign-in
 * with a linked provider. A confirmation is good for one action within five
 * minutes.
 */
export function ConfirmIdentity({
  hasPassword,
  linkedProviders,
  onConfirmed,
  onLeave,
}: ConfirmIdentityProps) {
  const authed = useAuthed();
  const [password, setPassword] = useState("");
  const [fieldError, setFieldError] = useState<string | undefined>();
  const [formError, setFormError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);
  const submitting = useRef(false);

  async function startReauthentication(provider: OAuthProvider): Promise<string | null> {
    try {
      const { authorization_url } = await authed((token) =>
        startOAuth(provider, "reauthenticate", token),
      );
      return authorization_url;
    } catch (error) {
      // Already on the way to the sign-in page.
      if (error instanceof SessionEnded) return null;
      throw error;
    }
  }

  if (!hasPassword) {
    return (
      <div className="flex flex-col gap-3">
        <p className="text-sm">
          Confirm it&apos;s you by signing in again with{" "}
          {linkedProviders.map((provider) => PROVIDER_NAMES[provider]).join(" or ")}. You&apos;ll
          come back here afterwards.
        </p>
        <ProviderButtons
          providers={linkedProviders}
          start={startReauthentication}
          label={(name) => `Confirm with ${name}`}
          onStart={onLeave}
        />
      </div>
    );
  }

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting.current) return;
    if (!password) {
      setFieldError("Enter your password.");
      return;
    }
    setFieldError(undefined);
    setFormError(null);
    submitting.current = true;
    setPending(true);
    try {
      await authed((token) => reauthenticate(token, password));
      onConfirmed();
    } catch (error) {
      if (error instanceof SessionEnded) return;
      setPassword("");
      if (error instanceof ApiError && error.status === 401) {
        setFieldError("That password is incorrect.");
      } else {
        setFormError(
          commonFailure(error) ?? { title: "We couldn't confirm your identity.", detail: "Try again." },
        );
      }
    } finally {
      submitting.current = false;
      setPending(false);
    }
  }

  return (
    <form noValidate onSubmit={onSubmit} className="flex flex-col gap-4">
      {formError ? <FormErrorAlert error={formError} /> : null}
      <PasswordField
        label="Current password"
        name="current-password"
        autoComplete="current-password"
        value={password}
        onChange={(event) => setPassword(event.target.value)}
        error={fieldError}
      />
      <Button type="submit" pending={pending} pendingLabel="Checking…">
        Confirm
      </Button>
    </form>
  );
}
