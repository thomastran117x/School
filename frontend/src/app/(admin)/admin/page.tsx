import type { Metadata } from "next";

export const metadata: Metadata = { title: "Administration" };

/** Landing page after an administrator signs in; content arrives with later issues. */
export default function AdminHomePage() {
  return (
    <main className="mx-auto w-full max-w-5xl px-4 py-12">
      <h1 className="text-2xl font-semibold text-foreground">Administration</h1>
      <p className="mt-2 text-sm text-foreground-muted">You are signed in as an administrator.</p>
    </main>
  );
}
