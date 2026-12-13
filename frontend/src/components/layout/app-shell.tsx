"use client";

/**
 * The signed-in application frame: top bar, role-aware navigation, account
 * menu and the page's `<main>`.
 *
 * The shell only shows pages to a signed-in user, so private content never
 * flashes for a visitor. Navigation is a convenience: the API authorizes every
 * request, so a hidden link is never the only protection.
 */

import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useCallback, useEffect, useId, useRef, useState, type ReactNode } from "react";

import { Button } from "@/components/ui/button";
import { ErrorState, LoadingState } from "@/components/ui/states";
import { LINK_CLASS, loadFailure, type FormError } from "@/lib/api/errors";
import { useSession } from "@/lib/auth/session";
import type { Role, SessionUser } from "@/lib/auth/types";
import { navigation } from "@/lib/navigation";

/** One entry of the main navigation. */
export interface NavItem {
  href: string;
  label: string;
}

/** The main navigation a role may use. */
export function navItems(role: Role): NavItem[] {
  const items: NavItem[] = [{ href: "/courses", label: "My Courses" }];
  // A hint only: the API checks the current role when a course is created.
  if (role === "INSTRUCTOR" || role === "ADMIN") {
    items.push({ href: "/courses/new", label: "New course" });
  }
  if (role === "ADMIN") items.push({ href: "/admin", label: "Administration" });
  return items;
}

/** Whether `href` is the current section, so nested pages keep it active. */
export function isActive(pathname: string, href: string): boolean {
  return pathname === href || pathname.startsWith(`${href}/`);
}

/** The one item to mark current: the most specific match, so `/courses/new` is not also My Courses. */
export function activeHref(pathname: string, items: NavItem[]): string | null {
  const matches = items.filter((item) => isActive(pathname, item.href));
  matches.sort((a, b) => b.href.length - a.href.length);
  return matches[0]?.href ?? null;
}

const NAV_LINK =
  "inline-flex min-h-11 items-center rounded-md px-3 text-sm font-medium text-foreground hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-[current=page]:bg-surface-muted aria-[current=page]:font-semibold aria-[current=page]:text-primary";

type Gate = { kind: "checking" } | { kind: "failed"; error: FormError } | { kind: "leaving" };

/** Wraps every signed-in page. */
export function AppShell({ children }: { children: ReactNode }) {
  const router = useRouter();
  const { status, user, restore, signOut } = useSession();
  const [gate, setGate] = useState<Gate>({ kind: "checking" });
  const [retrying, setRetrying] = useState(false);
  const checked = useRef(false);

  /**
   * Resumes the session from the refresh cookie. No session means sign in; an
   * outage keeps the user here with a way to try again.
   */
  const check = useCallback(
    () =>
      restore().then(
        (restored) => {
          if (!restored) router.replace("/login");
        },
        (error: unknown) => setGate({ kind: "failed", error: loadFailure(error) }),
      ),
    [restore, router],
  );

  useEffect(() => {
    if (checked.current) return;
    checked.current = true;
    if (status === "authenticated") return;
    void check();
  }, [check, status]);

  async function retry() {
    setRetrying(true);
    await check();
    setRetrying(false);
  }

  async function leave() {
    setGate({ kind: "leaving" });
    try {
      await signOut();
    } catch {
      // The session is forgotten locally either way; the server ends it on expiry.
    }
    // A full page load: the router keeps visited pages (and their data) mounted
    // but hidden, and none of that may outlive the session.
    navigation.assign("/login?reason=signed-out");
  }

  if (status !== "authenticated" || !user) {
    // A session that ends while the page is open (sign-out, deletion, expiry) is
    // replaced by a neutral notice; whoever ended it navigates away.
    let body: ReactNode;
    if (status === "anonymous") {
      body = gate.kind === "leaving" ? <LoadingState label="Signing out…" rows={0} /> : <SignedOut />;
    } else if (gate.kind === "failed") {
      body = <ErrorState error={gate.error} onRetry={retry} retrying={retrying} />;
    } else {
      body = <LoadingState label="Checking your session…" rows={0} />;
    }
    return (
      <div className="flex flex-1 flex-col">
        <TopBar user={null} onSignOut={leave} />
        <main id="main" tabIndex={-1} className="mx-auto w-full max-w-6xl flex-1 px-4 py-8">
          {body}
        </main>
      </div>
    );
  }

  return (
    <div className="flex flex-1 flex-col">
      <TopBar user={user} onSignOut={leave} />
      <main
        id="main"
        tabIndex={-1}
        className="mx-auto w-full max-w-6xl flex-1 px-4 py-8 focus:outline-none sm:py-10"
      >
        {children}
      </main>
    </div>
  );
}

function SignedOut() {
  return (
    <div className="flex flex-col gap-2">
      <p className="font-semibold text-foreground">You&apos;re signed out.</p>
      <p className="text-sm">
        <Link href="/login" className={LINK_CLASS}>
          Sign in
        </Link>{" "}
        to continue.
      </p>
    </div>
  );
}

/** Top bar with the product name, the navigation and the account controls. */
function TopBar({ user, onSignOut }: { user: SessionUser | null; onSignOut: () => void }) {
  const pathname = usePathname();
  const [menuOpen, setMenuOpen] = useState(false);
  const menuId = useId();
  const toggle = useRef<HTMLButtonElement>(null);
  const items = user ? navItems(user.role) : [];
  const current = activeHref(pathname, items);

  const closeMenu = useCallback((returnFocus: boolean) => {
    setMenuOpen(false);
    if (returnFocus) toggle.current?.focus();
  }, []);

  useEffect(() => {
    if (!menuOpen) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") closeMenu(true);
    };
    document.addEventListener("keydown", onKey);
    return () => document.removeEventListener("keydown", onKey);
  }, [closeMenu, menuOpen]);

  return (
    <header className="border-b border-border bg-surface">
      <a
        href="#main"
        className="sr-only rounded-md bg-surface px-3 py-2 text-sm font-semibold text-primary focus:not-sr-only focus:absolute focus:top-2 focus:left-2 focus:z-10 focus-visible:outline-2 focus-visible:outline-focus"
      >
        Skip to main content
      </a>
      <div className="mx-auto flex min-h-14 w-full max-w-6xl items-center gap-2 px-4">
        <Link
          href="/courses"
          className="mr-2 inline-flex min-h-11 items-center rounded-md text-lg font-semibold text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
        >
          School
        </Link>
        {user ? (
          <>
            <nav aria-label="Main" className="hidden md:block">
              <ul className="flex items-center gap-1">
                {items.map((item) => (
                  <li key={item.href}>
                    <Link
                      href={item.href}
                      aria-current={current === item.href ? "page" : undefined}
                      className={NAV_LINK}
                    >
                      {item.label}
                    </Link>
                  </li>
                ))}
              </ul>
            </nav>
            <div className="ml-auto hidden md:block">
              <AccountMenu user={user} onSignOut={onSignOut} />
            </div>
            <button
              ref={toggle}
              type="button"
              aria-expanded={menuOpen}
              aria-controls={menuId}
              onClick={() => setMenuOpen((open) => !open)}
              className="ml-auto inline-flex min-h-11 items-center rounded-md border border-border px-3 text-sm font-semibold text-foreground hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus md:hidden"
            >
              {menuOpen ? "Close menu" : "Menu"}
            </button>
          </>
        ) : null}
      </div>
      {user && menuOpen ? (
        <div id={menuId} className="border-t border-border md:hidden">
          <nav aria-label="Main" className="mx-auto w-full max-w-6xl px-4 py-2">
            <ul className="flex flex-col gap-1">
              {items.map((item) => (
                <li key={item.href}>
                  <Link
                    href={item.href}
                    aria-current={current === item.href ? "page" : undefined}
                    onClick={() => closeMenu(false)}
                    className={`${NAV_LINK} w-full`}
                  >
                    {item.label}
                  </Link>
                </li>
              ))}
            </ul>
          </nav>
          <div className="mx-auto w-full max-w-6xl border-t border-border px-4 py-3">
            <p className="text-sm text-foreground-muted">
              Signed in as <span className="font-medium text-foreground">{user.display_name}</span>
            </p>
            <ul className="mt-2 flex flex-col gap-1">
              <li>
                <Link
                  href="/account"
                  aria-current={isActive(pathname, "/account") ? "page" : undefined}
                  onClick={() => closeMenu(false)}
                  className={`${NAV_LINK} w-full`}
                >
                  Account settings
                </Link>
              </li>
              <li>
                <Button variant="ghost" className="w-full justify-start" onClick={onSignOut}>
                  Sign out
                </Button>
              </li>
            </ul>
          </div>
        </div>
      ) : null}
    </header>
  );
}

/** Desktop account disclosure: who is signed in, settings and sign-out. */
function AccountMenu({ user, onSignOut }: { user: SessionUser; onSignOut: () => void }) {
  const pathname = usePathname();
  const [open, setOpen] = useState(false);
  const panelId = useId();
  const button = useRef<HTMLButtonElement>(null);
  const container = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
        button.current?.focus();
      }
    };
    const onPointer = (event: PointerEvent) => {
      if (!container.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("pointerdown", onPointer);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("pointerdown", onPointer);
    };
  }, [open]);

  return (
    <div ref={container} className="relative">
      <button
        ref={button}
        type="button"
        aria-expanded={open}
        aria-controls={panelId}
        // Starts with the visible name, so voice control can target it.
        aria-label={`${user.display_name}, account`}
        onClick={() => setOpen((value) => !value)}
        className="inline-flex min-h-11 max-w-56 items-center gap-1 rounded-md px-3 text-sm font-medium text-foreground hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus"
      >
        <span className="truncate">{user.display_name}</span>
        <span aria-hidden="true">▾</span>
      </button>
      {open ? (
        <div
          id={panelId}
          className="absolute right-0 z-10 mt-1 w-56 rounded-lg border border-border bg-surface p-1 shadow-md"
        >
          <ul className="flex flex-col">
            <li>
              <Link
                href="/account"
                aria-current={isActive(pathname, "/account") ? "page" : undefined}
                onClick={() => setOpen(false)}
                className={`${NAV_LINK} w-full`}
              >
                Account settings
              </Link>
            </li>
            <li>
              <Button variant="ghost" className="w-full justify-start" onClick={onSignOut}>
                Sign out
              </Button>
            </li>
          </ul>
        </div>
      ) : null}
    </div>
  );
}
