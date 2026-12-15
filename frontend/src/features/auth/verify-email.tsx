"use client";

import Link from "next/link";
import { useEffect, useRef, useState } from "react";

import { Alert } from "@/components/ui/alert";
import { ApiError } from "@/lib/api/client";
import { FormErrorAlert, LINK_CLASS, commonFailure, type FormError } from "@/lib/api/errors";
import { verifyEmail } from "@/lib/auth/api";

import { ResendVerification } from "./resend-verification";
import { useFragmentToken } from "./use-fragment-token";

type State =
  | { kind: "verifying" }
  | { kind: "verified" }
  | { kind: "invalid" }
  | { kind: "failed"; error: FormError };

/** Redeems the verification link that brought the user here. */
export function VerifyEmail() {
  const token = useFragmentToken();
  const [state, setState] = useState<State>({ kind: "verifying" });
  const started = useRef(false);

  useEffect(() => {
    if (token === undefined || started.current) return;
    started.current = true;
    if (token === null) {
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setState({ kind: "invalid" });
      return;
    }
    verifyEmail(token)
      .then(() => setState({ kind: "verified" }))
      .catch((error: unknown) => {
        if (error instanceof ApiError && (error.status === 400 || error.status === 422)) {
          setState({ kind: "invalid" });
        } else {
          setState({
            kind: "failed",
            error: commonFailure(error) ?? {
              title: "We couldn't confirm your email address.",
              detail: "Open the link from your email again.",
            },
          });
        }
      });
  }, [token]);

  switch (state.kind) {
    case "verifying":
      return (
        <p role="status" className="text-sm text-foreground-muted">
          Confirming your email address…
        </p>
      );
    case "verified":
      return (
        <div className="flex flex-col gap-4">
          <Alert tone="success" title="Your email address is confirmed." />
          <Link href="/login" className={`w-fit text-sm ${LINK_CLASS}`}>
            Continue to sign in
          </Link>
        </div>
      );
    case "invalid":
      return (
        <div className="flex flex-col gap-4">
          <Alert tone="error" title="This link is invalid or has expired.">
            <p>Links work once and expire after 24 hours. Request a new one below.</p>
          </Alert>
          <ResendVerification />
        </div>
      );
    case "failed":
      return <FormErrorAlert error={state.error} />;
  }
}
