import { Suspense, type ReactNode } from "react";

import { AppShell } from "@/components/layout/app-shell";

/** Frame for every signed-in page; the shell reads the URL, so it renders on the client. */
export default function SignedInLayout({ children }: { children: ReactNode }) {
  return (
    <Suspense
      fallback={
        <p role="status" className="px-4 py-8 text-sm text-foreground-muted">
          Loading…
        </p>
      }
    >
      <AppShell>{children}</AppShell>
    </Suspense>
  );
}
