"use client";

import { useState, type JSX } from "react";

import { GoogleMark, MicrosoftMark } from "@/components/ui/provider-marks";
import { ApiError } from "@/lib/api/client";
import { startOAuth } from "@/lib/auth/api";
import { PROVIDER_NAMES } from "@/lib/auth/providers";
import type { OAuthIntent, OAuthProvider } from "@/lib/auth/types";

import { FormErrorAlert, commonFailure, type FormError } from "./form-errors";

const MARKS: Record<OAuthProvider, () => JSX.Element> = {
  google: GoogleMark,
  microsoft: MicrosoftMark,
};

/** Sends the browser to `url`. A seam so tests can observe the navigation. */
export const navigation = {
  assign(url: string) {
    window.location.assign(url);
  },
};

/** Props for {@link ProviderButtons}. */
export interface ProviderButtonsProps {
  providers: OAuthProvider[];
  /** Defaults to `signin`. */
  intent?: OAuthIntent;
  /** Bearer token for `reauthenticate` and `link`. */
  accessToken?: string | null;
  /** Button text; defaults to "Continue with {provider}". */
  label?: (provider: string) => string;
  /** Called just before the browser leaves for the provider. */
  onStart?: (provider: OAuthProvider) => void;
}

function describe(error: unknown, provider: string): FormError {
  if (error instanceof ApiError && error.status === 404) {
    return { title: `${provider} sign-in isn't available right now.` };
  }
  if (error instanceof ApiError && error.code === "reauthentication_required") {
    return {
      title: "Confirm your identity first.",
      detail: "For your security, confirm it's you, then try again.",
    };
  }
  return (
    commonFailure(error) ?? {
      title: `We couldn't start ${provider} sign-in.`,
      detail: "Try again.",
    }
  );
}

/**
 * "Continue with Google / Microsoft" buttons.
 *
 * Clicking asks the API to start the sign-in (it stores the PKCE and state
 * server-side and sets a binding cookie), then navigates to the provider. No
 * token or code ever passes through JavaScript.
 */
export function ProviderButtons({
  providers,
  intent = "signin",
  accessToken,
  label = (provider) => `Continue with ${provider}`,
  onStart,
}: ProviderButtonsProps) {
  const [pending, setPending] = useState<OAuthProvider | null>(null);
  const [error, setError] = useState<FormError | null>(null);

  if (providers.length === 0) return null;

  async function begin(provider: OAuthProvider) {
    if (pending) return;
    setPending(provider);
    setError(null);
    try {
      const { authorization_url } = await startOAuth(provider, intent, accessToken);
      onStart?.(provider);
      navigation.assign(authorization_url);
    } catch (failure) {
      setError(describe(failure, PROVIDER_NAMES[provider]));
      setPending(null);
    }
  }

  return (
    <div className="flex flex-col gap-3">
      {error ? <FormErrorAlert error={error} /> : null}
      {providers.map((provider) => {
        const Mark = MARKS[provider];
        const name = PROVIDER_NAMES[provider];
        return (
          <button
            key={provider}
            type="button"
            onClick={() => begin(provider)}
            disabled={pending !== null}
            aria-busy={pending === provider || undefined}
            className="inline-flex min-h-11 items-center justify-center gap-3 rounded-md border border-border bg-surface px-4 text-sm font-semibold text-foreground transition-colors duration-150 hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus disabled:cursor-not-allowed disabled:opacity-70"
          >
            <Mark />
            <span>{pending === provider ? `Opening ${name}…` : label(name)}</span>
          </button>
        );
      })}
    </div>
  );
}
