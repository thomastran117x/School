import type { Metadata } from "next";

import { AuthPage } from "@/features/auth/auth-page";
import { ResetPasswordForm } from "@/features/auth/reset-password-form";

export const metadata: Metadata = { title: "Choose a new password" };

export default function ResetPasswordPage() {
  return (
    <AuthPage title="Choose a new password">
      <ResetPasswordForm />
    </AuthPage>
  );
}
