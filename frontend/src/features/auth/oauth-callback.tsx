"use client";

import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { useEffect, useRef, useState } from "react";

import { Alert } from "@/components/ui/alert";
import { useSession } from "@/lib/auth/session";
import { roleHome } from "@/lib/auth/types";

import { LINK_CLASS } from "./form-errors";

/** Results that belong to the account settings page, which explains them. */
const ACCOUNT_RESULTS = new Set([
  "linked",
  "already_linked",
  "reauthenticated",
  "wrong_account",
  "fresh_login_required",
]);

interface Explanation {
  title: string;
  detail: string;
  /** Where to go next, if somewhere other than sign-in. */
  next?: { href: string; label: string };
}

/** Plain-language outcome of a provider sign-in that did not sign the user in. */
export function explain(result: string | null): Explanation {
  switch (result) {
    case "denied":
      return {
        title: "Sign-in was cancelled.",
        detail: "You didn't give School permission at the provider. You can try again.",
      };
    case "expired":
      return {
        title: "That sign-in has expired.",
        detail:
          "It took too long, was already used, or was started in another browser. Start again.",
      };
    case "conflict":
      return {
        title: "An account already uses this email address.",
        detail:
          "For your security we don't join accounts automatically. Sign in the way you did before, then add this provider from your account settings.",
      };
    case "email_required":
      return {
        title: "The provider didn't share an email address.",
        detail: "School needs an email address. Allow access to it, or sign up with email instead.",
        next: { href: "/signup", label: "Sign up with email" },
      };
    case "account_unavailable":
      return {
        title: "This account can't sign in.",
        detail: "It may be disabled or deleted. Contact support if you think this is a mistake.",
      };
    case "unsupported_tenant":
      return {
        title: "Your organization doesn't allow this sign-in.",
        detail:
          "Your Microsoft work or school account can't be used with School. Use another sign-in method, or ask your IT administrator.",
      };
    case "unavailable":
      return {
        title: "Sign-in is temporarily unavailable.",
        detail: "Try again in a few moments.",
      };
    default:
      return {
        title: "We couldn't complete the sign-in.",
        detail: "The provider's answer couldn't be verified. Try again.",
      };
  }
}

/**
 * Landing page after a provider sign-in (`/auth/callback?result=…`).
 *
 * The API already set the refresh cookie for a successful sign-in; this page
 * restores the session from it and moves on. Other results are explained in
 * plain language. The URL carries only the result code.
 */
export function OAuthCallback() {
  const router = useRouter();
  const result = useSearchParams().get("result");
  const { restore } = useSession();
  const [failed, setFailed] = useState(false);
  const started = useRef(false);

  useEffect(() => {
    if (started.current) return;
    started.current = true;
    if (result && ACCOUNT_RESULTS.has(result)) {
      router.replace(`/account?oauth=${encodeURIComponent(result)}`);
      return;
    }
    if (result !== "signed_in") return;
    restore()
      .then((user) => {
        if (user) router.replace(roleHome(user.role));
        else setFailed(true);
      })
      .catch(() => setFailed(true));
  }, [result, restore, router]);

  if ((result === "signed_in" && !failed) || (result && ACCOUNT_RESULTS.has(result))) {
    return (
      <p role="status" className="text-sm text-foreground-muted">
        Finishing sign-in…
      </p>
    );
  }

  const explanation = failed
    ? {
        title: "We couldn't finish signing you in.",
        detail: "Your session didn't start. Try signing in again.",
      }
    : explain(result);

  return (
    <div className="flex flex-col gap-4">
      <Alert tone="error" title={explanation.title}>
        <p>{explanation.detail}</p>
      </Alert>
      <div className="flex flex-col gap-2 text-sm">
        {"next" in explanation && explanation.next ? (
          <Link href={explanation.next.href} className={`w-fit ${LINK_CLASS}`}>
            {explanation.next.label}
          </Link>
        ) : null}
        <Link href="/login" className={`w-fit ${LINK_CLASS}`}>
          Back to sign in
        </Link>
      </div>
    </div>
  );
}
