"use client";

import { useCallback, useEffect, useEffectEvent, useState, type ReactNode } from "react";

import { Button } from "@/components/ui/button";
import { EmptyState, ErrorState, LoadingState } from "@/components/ui/states";
import { FormErrorAlert, loadFailure, type FormError } from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { listMembers, type CourseRole, type Member, type Page } from "@/lib/courses/api";
import { formatDate } from "@/lib/format";

import { useCourse } from "./course-workspace";
import { JoinCodePanel } from "./join-code-panel";

type Load =
  | { kind: "loading" }
  | { kind: "failed"; error: FormError }
  | {
      kind: "ready";
      instructors: Page<Member>;
      students: Page<Member>;
      /** Bumped by every load, so the sections restart from the fresh first page. */
      generation: number;
    };

/**
 * The course roster, and the join code for its managers. It shows exactly what
 * the API returns: email addresses appear only when the API includes them.
 */
export function CoursePeople() {
  const { course, reload, preview } = useCourse();
  const authed = useAuthed();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [retrying, setRetrying] = useState(false);
  const managing = course.can_manage && !preview;

  const fetchRoster = useCallback(
    () =>
      Promise.all([
        authed((token) => listMembers(token, course.id, { role: "INSTRUCTOR" })),
        authed((token) => listMembers(token, course.id, { role: "STUDENT" })),
      ]).then(
        ([instructors, students]) =>
          setLoad((current) => ({
            kind: "ready",
            instructors,
            students,
            generation: current.kind === "ready" ? current.generation + 1 : 0,
          })),
        (error: unknown) => {
          if (error instanceof SessionEnded) return;
          setLoad({ kind: "failed", error: loadFailure(error) });
        },
      ),
    [authed, course.id],
  );

  // Runs on every showing: the router keeps visited pages mounted but hidden,
  // so someone who joined or left meanwhile is listed correctly.
  const onShow = useEffectEvent(() => {
    void fetchRoster();
  });
  useEffect(() => {
    onShow();
  }, []);

  let roster: ReactNode;
  if (load.kind === "loading") {
    roster = <LoadingState label="Loading the people in this course…" />;
  } else if (load.kind === "failed") {
    roster = (
      <ErrorState
        error={load.error}
        retrying={retrying}
        onRetry={async () => {
          setRetrying(true);
          await fetchRoster();
          setRetrying(false);
        }}
      />
    );
  } else {
    roster = (
      <>
        <MemberSection
          key={`instructors-${load.generation}`}
          courseId={course.id}
          title="Instructors"
          role="INSTRUCTOR"
          hideEmail={preview}
          initial={load.instructors}
          empty={<EmptyState title="No instructors are listed." />}
        />
        <MemberSection
          key={`students-${load.generation}`}
          courseId={course.id}
          title="Students"
          role="STUDENT"
          hideEmail={preview}
          initial={load.students}
          empty={
            <EmptyState title="No students have joined yet.">
              {managing ? <p>Share the join code so students can join.</p> : null}
            </EmptyState>
          }
        />
      </>
    );
  }

  return (
    <div className="flex flex-col gap-10">
      {managing ? <JoinCodePanel course={course} onCourseChanged={reload} /> : null}
      {roster}
    </div>
  );
}

/** One role's members, with "Show more" over the API's cursor. */
function MemberSection({
  courseId,
  title,
  role,
  initial,
  empty,
  hideEmail,
}: {
  courseId: string;
  title: string;
  role: CourseRole;
  initial: Page<Member>;
  empty: ReactNode;
  /** A preview shows what students see, so no email addresses. */
  hideEmail: boolean;
}) {
  const authed = useAuthed();
  const [items, setItems] = useState(initial.items);
  const [cursor, setCursor] = useState(initial.next_cursor);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<FormError | null>(null);
  const headingId = `people-${role.toLowerCase()}`;
  // Only managers receive email addresses.
  const showEmail = !hideEmail && items.some((member) => member.email !== undefined);

  async function showMore() {
    if (!cursor || pending) return;
    setPending(true);
    setError(null);
    try {
      const page = await authed((token) => listMembers(token, courseId, { role, cursor }));
      setItems((current) => [
        ...current,
        ...page.items.filter((next) => !current.some((seen) => seen.user_id === next.user_id)),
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
        <>
          {/* Wide screens: a table with real headers. */}
          <div className="hidden overflow-hidden rounded-lg border border-border bg-surface sm:block">
            <table className="w-full text-left text-sm">
              <caption className="sr-only">{title}</caption>
              <thead className="bg-surface-muted text-foreground-muted">
                <tr>
                  <th scope="col" className="px-4 py-2 font-medium">
                    Name
                  </th>
                  {showEmail ? (
                    <th scope="col" className="px-4 py-2 font-medium">
                      Email
                    </th>
                  ) : null}
                  <th scope="col" className="px-4 py-2 font-medium">
                    Joined
                  </th>
                </tr>
              </thead>
              <tbody>
                {items.map((member) => (
                  <tr key={member.user_id} className="border-t border-border">
                    <th scope="row" className="px-4 py-3 font-medium break-words text-foreground">
                      {member.display_name}
                    </th>
                    {showEmail ? (
                      <td className="px-4 py-3 break-all text-foreground">{member.email ?? ""}</td>
                    ) : null}
                    <td className="px-4 py-3 whitespace-nowrap text-foreground-muted tabular-nums">
                      {formatDate(member.joined_at)}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          {/* Narrow screens: one stacked row per person. */}
          <ul className="flex flex-col gap-2 sm:hidden">
            {items.map((member) => (
              <li
                key={member.user_id}
                className="flex flex-col gap-0.5 rounded-lg border border-border bg-surface px-4 py-3 text-sm"
              >
                <span className="font-medium break-words text-foreground">
                  {member.display_name}
                </span>
                {showEmail && member.email ? (
                  <span className="break-all text-foreground">{member.email}</span>
                ) : null}
                <span className="text-foreground-muted tabular-nums">
                  Joined {formatDate(member.joined_at)}
                </span>
              </li>
            ))}
          </ul>
        </>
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
