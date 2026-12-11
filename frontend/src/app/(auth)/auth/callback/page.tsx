import type { Metadata } from "next";
import { Suspense } from "react";

import { AuthPage } from "@/features/auth/auth-page";
import { OAuthCallback } from "@/features/auth/oauth-callback";

export const metadata: Metadata = { title: "Signing in" };

export default function OAuthCallbackPage() {
  return (
    <AuthPage title="Signing in">
      {/* The result is in the query string, so it renders on the client. */}
      <Suspense fallback={<p className="text-sm text-foreground-muted">Loading…</p>}>
        <OAuthCallback />
      </Suspense>
    </AuthPage>
  );
}
