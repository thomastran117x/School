import type { Metadata } from "next";
import { Suspense } from "react";

import { PageHeader } from "@/components/ui/page-header";
import { AccountSettings } from "@/features/account/account-settings";

export const metadata: Metadata = { title: "Account settings" };

export default function AccountPage() {
  return (
    <div className="mx-auto w-full max-w-2xl">
      <PageHeader
        title="Account settings"
        description="Manage your profile, how you sign in, and your account."
      />
      <div className="mt-8">
        {/* Reads the session and the query string, so it renders on the client. */}
        <Suspense fallback={<p className="text-sm text-foreground-muted">Loading…</p>}>
          <AccountSettings />
        </Suspense>
      </div>
    </div>
  );
}
