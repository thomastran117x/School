import type { Metadata } from "next";
import { Suspense } from "react";

import { LoginForm } from "@/features/auth/login-form";

export const metadata: Metadata = { title: "Sign in" };

export default function LoginPage() {
  return (
    <main className="flex flex-1 justify-center px-4 py-12 sm:py-16">
      <div className="w-full max-w-md">
        <h1 className="text-2xl font-semibold text-foreground">Sign in</h1>
        <p className="mt-2 text-sm text-foreground-muted">
          Use the email address and password for your School account.
        </p>
        <div className="mt-8 rounded-lg border border-border bg-surface p-6">
          {/* The form reads the query string, so it renders on the client. */}
          <Suspense fallback={<p className="text-sm text-foreground-muted">Loading…</p>}>
            <LoginForm />
          </Suspense>
        </div>
      </div>
    </main>
  );
}
