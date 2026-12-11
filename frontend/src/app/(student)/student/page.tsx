import type { Metadata } from "next";
import Link from "next/link";

export const metadata: Metadata = { title: "Student home" };

/** Landing page after a student signs in; content arrives with later issues. */
export default function StudentHomePage() {
  return (
    <main className="mx-auto w-full max-w-5xl px-4 py-12">
      <h1 className="text-2xl font-semibold text-foreground">Student home</h1>
      <p className="mt-2 text-sm text-foreground-muted">You are signed in.</p>
      <p className="mt-4 text-sm">
        <Link
          href="/account"
          className="text-primary underline underline-offset-2 hover:text-primary-hover focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          Account settings
        </Link>
      </p>
    </main>
  );
}
