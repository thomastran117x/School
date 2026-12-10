import type { Metadata } from "next";

import { AuthPage } from "@/features/auth/auth-page";
import { SignupForm } from "@/features/auth/signup-form";

export const metadata: Metadata = { title: "Create an account" };

export default function SignupPage() {
  return (
    <AuthPage
      title="Create an account"
      intro="Students can create an account with their email address, Google or Microsoft."
    >
      <SignupForm />
    </AuthPage>
  );
}
