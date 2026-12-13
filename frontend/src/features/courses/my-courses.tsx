"use client";

import Link from "next/link";
import { useCallback, useEffect, useEffectEvent, useState, type ReactNode } from "react";

import { Badge } from "@/components/ui/badge";
import { Button, buttonClasses } from "@/components/ui/button";
import { PageHeader } from "@/components/ui/page-header";
import { EmptyState, ErrorState, LoadingState } from "@/components/ui/states";
import { FormErrorAlert, loadFailure, type FormError } from "@/lib/api/errors";
import { useSession } from "@/lib/auth/session";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import {
  listMyCourses,
  type CourseRole,
  type CourseStatus,
  type MyCourse,
  type Page,
} from "@/lib/courses/api";

type Load =
  | { kind: "loading" }
  | { kind: "failed"; error: FormError }
  | {
      kind: "ready";
      teaching: Page<MyCourse>;
      enrolled: Page<MyCourse>;
      /** Bumped by every load, so the sections restart from the fresh first page. */
      generation: number;
    };

/** Whether a global role may create courses. A hint only: the API decides. */
export function canCreateCourses(role: string | undefined): boolean {
  return role === "INSTRUCTOR" || role === "ADMIN";
}

/**
 * My Courses: the courses the user teaches and the ones they are enrolled in,
 * straight from the API. It reloads on every visit, so a course just joined or
 * created is listed without a manual refresh.
 */
export function MyCourses() {
  const { user } = useSession();
  const authed = useAuthed();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [retrying, setRetrying] = useState(false);
  const canCreate = canCreateCourses(user?.role);

  const fetchAll = useCallback(
    () =>
      Promise.all([
        authed((token) => listMyCourses(token, { role: "INSTRUCTOR" })),
        authed((token) => listMyCourses(token, { role: "STUDENT" })),
      ]).then(
        ([teaching, enrolled]) =>
          setLoad((current) => ({
            kind: "ready",
            teaching,
            enrolled,
            generation: current.kind === "ready" ? current.generation + 1 : 0,
          })),
        (error: unknown) => {
          if (error instanceof SessionEnded) return;
          setLoad({ kind: "failed", error: loadFailure(error) });
        },
      ),
    [authed],
  );

  // Runs on every visit: the router keeps this page mounted but hidden between
  // visits and re-runs its effects when it is shown again, so a course joined or
  // created meanwhile appears. Until the answer arrives, the last list stays.
  // An effect event, so a renewed session (new callbacks) doesn't reload the list.
  const onShow = useEffectEvent(() => {
    void fetchAll();
  });
  useEffect(() => {
    onShow();
  }, []);

  async function retry() {
    setRetrying(true);
    await fetchAll();
    setRetrying(false);
  }

  let body: ReactNode;
  if (load.kind === "loading") {
    body = <LoadingState label="Loading your courses…" />;
  } else if (load.kind === "failed") {
    body = <ErrorState error={load.error} onRetry={retry} retrying={retrying} />;
  } else {
    const hasTeaching = load.teaching.items.length > 0;
    const hasEnrolled = load.enrolled.items.length > 0;
    const showTeaching = hasTeaching || canCreate;
    // Someone who only teaches is not shown an empty "Enrolled" section.
    const showEnrolled = hasEnrolled || !hasTeaching;
    body = (
      <div className="flex flex-col gap-10">
        {showTeaching ? (
          <CourseSection
            key={`teaching-${load.generation}`}
            title="Teaching"
            role="INSTRUCTOR"
            initial={load.teaching}
            empty={
              <EmptyState
                title="You aren't teaching any courses yet."
                action={
                  canCreate ? (
                    <Link href="/courses/new" className={buttonClasses("secondary")}>
                      Create a course
                    </Link>
                  ) : undefined
                }
              >
                <p>Courses you create appear here.</p>
              </EmptyState>
            }
          />
        ) : null}
        {showEnrolled ? (
          <CourseSection
            key={`enrolled-${load.generation}`}
            title="Enrolled"
            role="STUDENT"
            initial={load.enrolled}
            empty={
              <EmptyState
                title="You haven't joined any courses yet."
                action={
                  <Link href="/courses/join" className={buttonClasses("secondary")}>
                    Join a course
                  </Link>
                }
              >
                <p>Ask your instructor for a join code to join their course.</p>
              </EmptyState>
            }
          />
        ) : null}
      </div>
    );
  }

  return (
    <div className="flex flex-col gap-8">
      <PageHeader
        title="My Courses"
        description="Courses you teach and courses you take."
        actions={
          <>
            {canCreate ? (
              <Link href="/courses/new" className={buttonClasses("primary")}>
                Create course
              </Link>
            ) : null}
            <Link
              href="/courses/join"
              className={buttonClasses(canCreate ? "secondary" : "primary")}
            >
              Join a course
            </Link>
          </>
        }
      />
      {body}
    </div>
  );
}

/** One list of courses with "Show more" over the API's cursor. */
function CourseSection({
  title,
  role,
  initial,
  empty,
}: {
  title: string;
  role: CourseRole;
  initial: Page<MyCourse>;
  empty: ReactNode;
}) {
  const authed = useAuthed();
  const [items, setItems] = useState(initial.items);
  const [cursor, setCursor] = useState(initial.next_cursor);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<FormError | null>(null);
  const headingId = `courses-${role.toLowerCase()}`;

  async function showMore() {
    if (!cursor || pending) return;
    setPending(true);
    setError(null);
    try {
      const page = await authed((token) => listMyCourses(token, { role, cursor }));
      // A course joined meanwhile can shift the pages; never list one twice.
      setItems((current) => [
        ...current,
        ...page.items.filter((next) => !current.some((seen) => seen.id === next.id)),
      ]);
      setCursor(page.next_cursor);
    } catch (failure) {
      if (failure instanceof SessionEnded) return;
      setError(loadFailure(failure));
    } finally {
      setPending(false);
    }
  }

  return (
    <section aria-labelledby={headingId} className="flex flex-col gap-4">
      <h2 id={headingId} className="text-lg font-semibold text-foreground">
        {title}
      </h2>
      {items.length === 0 ? (
        empty
      ) : (
        <ul className="flex flex-col gap-3">
          {items.map((course) => (
            <li key={course.id}>
              <CourseRow course={course} />
            </li>
          ))}
        </ul>
      )}
      {error ? <FormErrorAlert error={error} /> : null}
      {cursor ? (
        <div>
          <Button variant="secondary" onClick={showMore} pending={pending} pendingLabel="Loading…">
            Show more
          </Button>
        </div>
      ) : null}
    </section>
  );
}

const STATUS_BADGE: Partial<Record<CourseStatus, { label: string; tone: "warning" | "muted" }>> = {
  DRAFT: { label: "Draft", tone: "warning" },
  ARCHIVED: { label: "Archived", tone: "muted" },
};

/** A course's title, code and term, with a badge unless it is published. */
function CourseRow({ course }: { course: MyCourse }) {
  const badge = STATUS_BADGE[course.status];
  const details = [course.code, course.term].filter(Boolean).join(" · ");
  return (
    <Link
      href={`/courses/${course.id}`}
      className="flex flex-col gap-1 rounded-lg border border-border bg-surface px-4 py-3 hover:bg-surface-muted focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus sm:flex-row sm:items-center sm:justify-between sm:gap-4"
    >
      <span className="flex min-w-0 flex-col gap-0.5">
        <span className="font-semibold break-words text-primary">{course.title}</span>{" "}
        {details ? (
          <span className="text-sm break-words text-foreground-muted tabular-nums">{details}</span>
        ) : null}
      </span>{" "}
      {badge ? (
        <span className="shrink-0">
          <Badge tone={badge.tone}>{badge.label}</Badge>
        </span>
      ) : null}
    </Link>
  );
}
