import type { Metadata } from "next";
import { Suspense } from "react";

import { AccountSettings } from "@/features/account/account-settings";

export const metadata: Metadata = { title: "Account settings" };

export default function AccountPage() {
  return (
    <main className="flex flex-1 justify-center px-4 py-12 sm:py-16">
      <div className="w-full max-w-2xl">
        <h1 className="text-2xl font-semibold text-foreground">Account settings</h1>
        <p className="mt-2 text-sm text-foreground-muted">
          Manage your profile, how you sign in, and your account.
        </p>
        <div className="mt-8">
          {/* Reads the session and the query string, so it renders on the client. */}
          <Suspense fallback={<p className="text-sm text-foreground-muted">Loading…</p>}>
            <AccountSettings />
          </Suspense>
        </div>
      </div>
    </main>
  );
}
