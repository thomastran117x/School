"use client";

import {
  useCallback,
  useEffect,
  useEffectEvent,
  useId,
  useLayoutEffect,
  useState,
  type ReactNode,
} from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { ErrorState, LoadingState } from "@/components/ui/states";
import { ApiError } from "@/lib/api/client";
import { FormErrorAlert, commonFailure, loadFailure, type FormError } from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import {
  createJoinCode,
  deleteJoinCode,
  getJoinCode,
  type Course,
  type JoinCode,
} from "@/lib/courses/api";
import { formatDateTime } from "@/lib/format";

/** How long a new code lasts. `default` lets the API pick its 30 days. */
export const EXPIRY_CHOICES = [
  { value: "7", label: "7 days" },
  { value: "default", label: "30 days" },
  { value: "90", label: "90 days" },
  { value: "never", label: "Never expires" },
] as const;

type Expiry = (typeof EXPIRY_CHOICES)[number]["value"];

/** The `expires_at` to send: omitted (API default), `null` (never) or a time. */
export function expiresAt(choice: Expiry, now = Date.now()): string | null | undefined {
  if (choice === "default") return undefined;
  if (choice === "never") return null;
  return new Date(now + Number(choice) * 24 * 60 * 60 * 1000).toISOString();
}

type Load =
  | { kind: "loading" }
  | { kind: "failed"; error: FormError }
  | { kind: "ready"; joinCode: JoinCode | null };

type Confirm = "replace" | "disable";

/** Props for {@link JoinCodePanel}. */
export interface JoinCodePanelProps {
  course: Course;
  /** Fetches the course again when the API says its state changed. */
  onCourseChanged: () => Promise<void>;
}

/**
 * The course's join code, for its managers: show, copy, create, replace and
 * turn off. A new code replaces the old one at once; the API never makes one
 * on its own.
 */
export function JoinCodePanel({ course, onCourseChanged }: JoinCodePanelProps) {
  return (
    <section
      aria-labelledby="join-code-heading"
      className="flex flex-col gap-4 rounded-lg border border-border bg-surface p-4 sm:p-6"
    >
      <div>
        <h2 id="join-code-heading" className="text-lg font-semibold text-foreground">
          Join code
        </h2>
        <p className="mt-1 text-sm text-foreground-muted">
          Students join this course by entering its code. Only instructors see it.
        </p>
      </div>
      {course.status === "DRAFT" ? (
        <p className="text-sm text-foreground">Publish the course before creating a join code.</p>
      ) : course.status === "ARCHIVED" ? (
        <p className="text-sm text-foreground">
          Archived courses don&apos;t accept new members. Restore the course to create a new code.
        </p>
      ) : (
        <PublishedPanel course={course} onCourseChanged={onCourseChanged} />
      )}
    </section>
  );
}

function PublishedPanel({ course, onCourseChanged }: JoinCodePanelProps) {
  const authed = useAuthed();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [retrying, setRetrying] = useState(false);
  const [expiry, setExpiry] = useState<Expiry>("default");
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<FormError | null>(null);
  const [confirm, setConfirm] = useState<Confirm | null>(null);
  const [status, setStatus] = useState("");
  const expiryId = useId();

  const fetchCode = useCallback(
    () =>
      authed((token) => getJoinCode(token, course.id)).then(
        (joinCode) => setLoad({ kind: "ready", joinCode }),
        (failure: unknown) => {
          if (failure instanceof SessionEnded) return;
          setLoad({ kind: "failed", error: loadFailure(failure) });
        },
      ),
    [authed, course.id],
  );

  // Runs on every showing (the router keeps visited pages mounted but hidden),
  // so a code replaced or expired meanwhile is not shown as current.
  const onShow = useEffectEvent(() => {
    void fetchCode();
  });
  useEffect(() => {
    onShow();
  }, []);
  // A message about the last action doesn't belong to the next visit.
  useLayoutEffect(
    () => () => {
      setStatus("");
      setError(null);
      setConfirm(null);
    },
    [],
  );

  /** Runs a change; a course that stopped accepting codes is reloaded. */
  async function change(run: (token: string) => Promise<JoinCode | null>, done: string) {
    setPending(true);
    setError(null);
    setStatus("");
    try {
      const joinCode = await authed(run);
      setLoad({ kind: "ready", joinCode });
      setConfirm(null);
      setStatus(done);
    } catch (failure) {
      if (failure instanceof SessionEnded) return;
      if (
        failure instanceof ApiError &&
        (failure.code === "course_not_published" ||
          failure.code === "course_archived" ||
          failure.status === 403 ||
          failure.status === 404)
      ) {
        setConfirm(null);
        await onCourseChanged();
        return;
      }
      setError(
        commonFailure(failure) ?? {
          title: "That didn't work.",
          detail: "Try again.",
          requestId: failure instanceof ApiError ? failure.requestId : null,
        },
      );
    } finally {
      setPending(false);
    }
  }

  const create = (done: string) =>
    change((token) => createJoinCode(token, course.id, expiresAt(expiry)), done);
  const disable = () =>
    change(async (token) => {
      await deleteJoinCode(token, course.id);
      return null;
    }, "Joining is turned off. The old code no longer works.");

  async function copy(code: string) {
    try {
      await navigator.clipboard.writeText(code);
      setStatus("Code copied.");
    } catch {
      setStatus("The code couldn't be copied. Select it and copy it yourself.");
    }
  }

  if (load.kind === "loading") return <LoadingState label="Loading the join code…" rows={1} />;
  if (load.kind === "failed") {
    return (
      <ErrorState
        error={load.error}
        retrying={retrying}
        onRetry={async () => {
          setRetrying(true);
          await fetchCode();
          setRetrying(false);
        }}
      />
    );
  }

  const joinCode = load.joinCode;
  const expiryPicker = (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={expiryId} className="text-sm font-medium text-foreground">
        {joinCode ? "New code lasts" : "Code lasts"}
      </label>
      <select
        id={expiryId}
        value={expiry}
        onChange={(event) => setExpiry(event.target.value as Expiry)}
        className="min-h-11 rounded-md border border-border bg-surface px-3 text-base text-foreground focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-focus"
      >
        {EXPIRY_CHOICES.map((choice) => (
          <option key={choice.value} value={choice.value}>
            {choice.label}
          </option>
        ))}
      </select>
    </div>
  );

  let current: ReactNode;
  if (!joinCode) {
    current = (
      <p className="text-sm text-foreground">
        Joining is turned off. Create a code so students can join.
      </p>
    );
  } else if (joinCode.state === "active" && joinCode.code) {
    current = (
      <div className="flex flex-col gap-2">
        <p className="text-sm text-foreground-muted">Current code</p>
        <p className="font-mono text-2xl font-semibold tracking-wider break-all text-foreground select-all">
          {joinCode.code}
        </p>
        <p className="text-sm text-foreground-muted">
          {joinCode.expires_at
            ? `Expires ${formatDateTime(joinCode.expires_at)}`
            : "Never expires"}
        </p>
      </div>
    );
  } else if (joinCode.state === "expired") {
    current = (
      <Alert title="This code has expired.">
        <p>
          {joinCode.expires_at ? `It expired ${formatDateTime(joinCode.expires_at)}. ` : null}
          Students can&apos;t use it. Create a new code to let them join.
        </p>
      </Alert>
    );
  } else {
    current = (
      <Alert title="The current code can't be used.">
        <p>Create a new code to let students join.</p>
      </Alert>
    );
  }

  return (
    <div className="flex flex-col gap-4">
      {current}
      {/* While a dialog is open, it shows the error itself. */}
      {error && !confirm ? <FormErrorAlert error={error} /> : null}
      <div className="flex flex-col gap-4 sm:flex-row sm:flex-wrap sm:items-end">
        {joinCode?.state === "active" && joinCode.code ? (
          <Button variant="secondary" onClick={() => copy(joinCode.code!)}>
            Copy code
          </Button>
        ) : null}
        {expiryPicker}
        {joinCode ? (
          <Button
            variant={joinCode.state === "active" ? "secondary" : "primary"}
            onClick={() => {
              setError(null);
              setConfirm("replace");
            }}
          >
            {joinCode.state === "active" ? "Replace code" : "Create a new code"}
          </Button>
        ) : (
          <Button
            onClick={() => create("Join code created.")}
            pending={pending}
            pendingLabel="Creating…"
          >
            Create join code
          </Button>
        )}
        {joinCode ? (
          <Button
            variant="ghost"
            onClick={() => {
              setError(null);
              setConfirm("disable");
            }}
          >
            Turn off joining
          </Button>
        ) : null}
      </div>
      <p role="status" className="text-sm text-foreground">
        {status}
      </p>
      <ConfirmDialog
        open={confirm === "replace"}
        title="Replace the join code?"
        description="The current code stops working at once. Share the new code with anyone who still needs to join. Members stay in the course."
        confirmLabel="Replace code"
        pendingLabel="Replacing…"
        pending={pending}
        error={confirm === "replace" ? error : null}
        onConfirm={() => create("A new join code replaced the old one.")}
        onCancel={() => setConfirm(null)}
      />
      <ConfirmDialog
        open={confirm === "disable"}
        title="Turn off joining?"
        description="The current code stops working at once and no one new can join. Members stay in the course. You can create a new code later."
        confirmLabel="Turn off joining"
        pendingLabel="Turning off…"
        tone="destructive"
        pending={pending}
        error={confirm === "disable" ? error : null}
        onConfirm={disable}
        onCancel={() => setConfirm(null)}
      />
    </div>
  );
}
