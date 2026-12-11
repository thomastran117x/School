import type { Metadata } from "next";

import { AuthPage } from "@/features/auth/auth-page";
import { VerifyEmail } from "@/features/auth/verify-email";

export const metadata: Metadata = { title: "Confirm your email address" };

export default function VerifyEmailPage() {
  return (
    <AuthPage title="Confirm your email address">
      <VerifyEmail />
    </AuthPage>
  );
}
