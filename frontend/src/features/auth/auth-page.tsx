import type { ReactNode } from "react";

/** Props for {@link AuthPage}. */
export interface AuthPageProps {
  title: string;
  intro?: ReactNode;
  children: ReactNode;
}

/** The compact, centred shell shared by the sign-in and account-recovery screens. */
export function AuthPage({ title, intro, children }: AuthPageProps) {
  return (
    <main className="flex flex-1 justify-center px-4 py-12 sm:py-16">
      <div className="w-full max-w-md">
        <h1 className="text-2xl font-semibold text-foreground">{title}</h1>
        {intro ? <p className="mt-2 text-sm text-foreground-muted">{intro}</p> : null}
        <div className="mt-8 rounded-lg border border-border bg-surface p-6">{children}</div>
      </div>
    </main>
  );
}
