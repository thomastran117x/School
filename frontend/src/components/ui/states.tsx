/**
 * The states every data screen shares (design.md §7): loading, empty, failed
 * to load, and not available to this user.
 */

import Link from "next/link";
import type { ReactNode } from "react";

import { FormErrorAlert, LINK_CLASS, type FormError } from "@/lib/api/errors";

import { Button } from "./button";

/** Props for {@link LoadingState}. */
export interface LoadingStateProps {
  /** Announced to screen readers, e.g. "Loading your courses…". */
  label: string;
  /** Placeholder rows to draw. */
  rows?: number;
}

/** A polite status message with skeleton rows in place of the content. */
export function LoadingState({ label, rows = 3 }: LoadingStateProps) {
  return (
    <div role="status" className="flex flex-col gap-3">
      <p className="text-sm text-foreground-muted">{label}</p>
      <div aria-hidden="true" className="flex flex-col gap-3">
        {Array.from({ length: rows }, (_, index) => (
          <div key={index} className="h-16 animate-pulse rounded-lg bg-surface-muted" />
        ))}
      </div>
    </div>
  );
}

/** Props for {@link EmptyState}. */
export interface EmptyStateProps {
  title: string;
  children?: ReactNode;
  /** The next step, e.g. a link to create or join something. */
  action?: ReactNode;
}

/** Explains why there is nothing to show and what to do next. */
export function EmptyState({ title, children, action }: EmptyStateProps) {
  return (
    <div className="rounded-lg border border-dashed border-border bg-surface px-4 py-6 sm:px-6">
      <p className="font-semibold text-foreground">{title}</p>
      {children ? <div className="mt-1 text-sm text-foreground-muted">{children}</div> : null}
      {action ? <div className="mt-4 flex flex-wrap gap-2">{action}</div> : null}
    </div>
  );
}

/** Props for {@link ErrorState}. */
export interface ErrorStateProps {
  error: FormError;
  onRetry: () => void;
  /** Disables the retry button while a retry runs. */
  retrying?: boolean;
}

/** A failed load with its reference number and a way to try again. */
export function ErrorState({ error, onRetry, retrying = false }: ErrorStateProps) {
  return (
    <div className="flex flex-col items-start gap-4">
      <FormErrorAlert error={error} />
      <Button variant="secondary" onClick={onRetry} pending={retrying} pendingLabel="Trying again…">
        Try again
      </Button>
    </div>
  );
}

/** Props for {@link UnavailableState}. */
export interface UnavailableStateProps {
  title: string;
  children?: ReactNode;
  /** Where to go instead. */
  link: { href: string; label: string };
}

/**
 * Replaces a page the user cannot open: missing, hidden or not permitted. The
 * wording must not reveal more than the API did.
 */
export function UnavailableState({ title, children, link }: UnavailableStateProps) {
  return (
    <div className="flex max-w-2xl flex-col gap-3">
      <h1 className="text-2xl font-semibold text-foreground">{title}</h1>
      {children ? <div className="text-sm text-foreground-muted">{children}</div> : null}
      <p className="text-sm">
        <Link href={link.href} className={LINK_CLASS}>
          {link.label}
        </Link>
      </p>
    </div>
  );
}
