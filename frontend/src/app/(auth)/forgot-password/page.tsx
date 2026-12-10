import type { Metadata } from "next";
import { Suspense } from "react";

import { AuthPage } from "@/features/auth/auth-page";
import { ForgotPasswordForm } from "@/features/auth/forgot-password-form";

export const metadata: Metadata = { title: "Reset your password" };

export default function ForgotPasswordPage() {
  return (
    <AuthPage
      title="Reset your password"
      intro="Enter the email address of your account and we'll send you a link to choose a new password."
    >
      {/* The form reads the query string, so it renders on the client. */}
      <Suspense fallback={<p className="text-sm text-foreground-muted">Loading…</p>}>
        <ForgotPasswordForm />
      </Suspense>
    </AuthPage>
  );
}
