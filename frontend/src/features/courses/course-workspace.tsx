"use client";

/**
 * The course workspace: loads one course and frames every page of it with
 * the course header and section navigation.
 *
 * The API decides what the caller may see. A course that is missing, hidden
 * or not shared with them is one neutral "not available" state, so the page
 * reveals no more than the API's `404` did.
 */

import Link from "next/link";
import { useParams, usePathname } from "next/navigation";
import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useEffectEvent,
  useMemo,
  useState,
  type ReactNode,
} from "react";

import { Alert } from "@/components/ui/alert";
import { Badge } from "@/components/ui/badge";
import { Button, buttonClasses } from "@/components/ui/button";
import { ErrorState, LoadingState, UnavailableState } from "@/components/ui/states";
import { ApiError } from "@/lib/api/client";
import { LINK_CLASS, loadFailure, type FormError } from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { getCourse, type Course, type CourseStatus } from "@/lib/courses/api";

import { CourseStatusActions } from "./course-status-actions";

/** What every page of a course can read and update. */
export interface CourseWorkspaceValue {
  course: Course;
  /** Fetches the course again, e.g. after a conflict. */
  reload: () => Promise<void>;
  /** Shows a course the API just returned from a mutation. */
  replaceCourse: (course: Course) => void;
  /**
   * A manager is previewing the course as students see it: management
   * controls are hidden. Always `false` for anyone else.
   */
  preview: boolean;
  setPreview: (preview: boolean) => void;
}

const CourseContext = createContext<CourseWorkspaceValue | null>(null);

/** Reads the current course. Must be used inside {@link CourseWorkspace}. */
export function useCourse(): CourseWorkspaceValue {
  const value = useContext(CourseContext);
  if (!value) throw new Error("useCourse must be used inside <CourseWorkspace>");
  return value;
}

/** A section of the workspace, listed only once it is built. */
export interface CourseSection {
  /** Path below `/courses/{id}`; empty for the overview. */
  segment: string;
  label: string;
}

/** Built sections, in navigation order. */
export const COURSE_SECTIONS: CourseSection[] = [
  { segment: "", label: "Overview" },
  { segment: "people", label: "People" },
];

/** The text badge for a course status. */
export function statusBadge(status: CourseStatus): { label: string; tone: "warning" | "success" | "muted" } {
  switch (status) {
    case "DRAFT":
      return { label: "Draft", tone: "warning" };
    case "PUBLISHED":
      return { label: "Published", tone: "success" };
    case "ARCHIVED":
      return { label: "Archived", tone: "muted" };
  }
}

/** Loads the course named by the URL (again whenever it is shown) and provides it to the page. */
export function CourseWorkspace({ children }: { children: ReactNode }) {
  const { courseId } = useParams<{ courseId: string }>();
  // A different course starts from a clean slate.
  return (
    <CourseLoader key={courseId} courseId={courseId}>
      {children}
    </CourseLoader>
  );
}

type Load =
  | { kind: "loading" }
  | { kind: "unavailable" }
  | { kind: "failed"; error: FormError }
  | { kind: "ready"; course: Course };

function CourseLoader({ courseId, children }: { courseId: string; children: ReactNode }) {
  const authed = useAuthed();
  const [load, setLoad] = useState<Load>({ kind: "loading" });
  const [retrying, setRetrying] = useState(false);

  const fetchCourse = useCallback(
    () =>
      authed((token) => getCourse(token, courseId)).then(
        (course) => setLoad({ kind: "ready", course }),
        (error: unknown) => {
          if (error instanceof SessionEnded) return;
          // 404 covers missing and hidden courses alike; 400 is a malformed id.
          if (error instanceof ApiError && (error.status === 404 || error.status === 400)) {
            setLoad({ kind: "unavailable" });
          } else {
            setLoad({ kind: "failed", error: loadFailure(error) });
          }
        },
      ),
    [authed, courseId],
  );

  // Runs whenever the course is shown again (the router keeps visited pages
  // mounted but hidden), so a status changed elsewhere is not left stale.
  const onShow = useEffectEvent(() => {
    void fetchCourse();
  });
  useEffect(() => {
    onShow();
  }, []);

  const [previewing, setPreview] = useState(false);
  const replaceCourse = useCallback((course: Course) => setLoad({ kind: "ready", course }), []);
  const course = load.kind === "ready" ? load.course : null;
  // Only a manager has anything to hide, so only they can preview.
  const preview = previewing && Boolean(course?.can_manage);
  const value = useMemo(
    () =>
      course ? { course, reload: fetchCourse, replaceCourse, preview, setPreview } : null,
    [course, fetchCourse, replaceCourse, preview],
  );

  useEffect(() => {
    if (course) document.title = `${course.title} · School`;
  }, [course]);

  if (load.kind === "loading") return <LoadingState label="Loading the course…" />;
  if (load.kind === "unavailable") {
    return (
      <UnavailableState
        title="This course isn't available"
        link={{ href: "/courses", label: "Go to My Courses" }}
      >
        <p>It may not exist, or you may not be a member of it.</p>
      </UnavailableState>
    );
  }
  if (load.kind === "failed") {
    return (
      <ErrorState
        error={load.error}
        retrying={retrying}
        onRetry={async () => {
          setRetrying(true);
          await fetchCourse();
          setRetrying(false);
        }}
      />
    );
  }

  return (
    <CourseContext value={value}>
      <div className="flex flex-col gap-8">
        <CourseHeader />
        {children}
      </div>
    </CourseContext>
  );
}

/** Who the viewer is in this course, in words. */
function roleLabel(course: Course, preview: boolean): string {
  if (preview) return "Previewing as a student";
  if (course.role === "INSTRUCTOR") return "You teach this course";
  if (course.role === "STUDENT") return "You're enrolled";
  return "Viewing as an administrator";
}

type HeaderNotice = { tone: "success" | "error"; title: string };

function CourseHeader() {
  const { course, reload, replaceCourse, preview, setPreview } = useCourse();
  const pathname = usePathname();
  const [notice, setNotice] = useState<HeaderNotice | null>(null);
  const base = `/courses/${course.id}`;
  const details = [course.code, course.term].filter(Boolean).join(" · ");
  const badge = statusBadge(course.status);
  const managing = course.can_manage && !preview;
  const editing = pathname === `${base}/edit`;

  return (
    <div className="flex flex-col gap-4">
      <nav aria-label="Breadcrumb">
        <ol className="flex flex-wrap items-center gap-1 text-sm text-foreground-muted">
          <li>
            <Link href="/courses" className={LINK_CLASS}>
              My Courses
            </Link>
          </li>
          <li aria-hidden="true">/</li>
          <li aria-current="page" className="min-w-0 truncate">
            {course.title}
          </li>
        </ol>
      </nav>
      <div className="flex flex-col gap-4 lg:flex-row lg:items-start lg:justify-between">
        <div className="flex min-w-0 flex-col gap-2">
          <h1 className="text-2xl font-semibold break-words text-foreground sm:text-3xl">
            {course.title}
          </h1>
          <div className="flex flex-wrap items-center gap-x-3 gap-y-2 text-sm text-foreground-muted">
            {details ? <span className="tabular-nums">{details}</span> : null}
            <Badge tone={badge.tone}>{badge.label}</Badge>
            <span>{roleLabel(course, preview)}</span>
          </div>
        </div>
        {managing ? (
          <div className="flex shrink-0 flex-wrap gap-2">
            <CourseStatusActions
              course={course}
              onChanged={replaceCourse}
              onStale={reload}
              onNotice={setNotice}
            />
            {course.status !== "ARCHIVED" && !editing ? (
              <Link href={`${base}/edit`} className={buttonClasses("secondary")}>
                Edit course
              </Link>
            ) : null}
            {!editing ? (
              <Button variant="ghost" onClick={() => setPreview(true)}>
                Preview as student
              </Button>
            ) : null}
          </div>
        ) : null}
      </div>
      {preview ? (
        <Alert title="You're previewing this course as a student would see it.">
          <p>Instructor controls are hidden.</p>
          <div className="mt-3">
            <Button variant="secondary" onClick={() => setPreview(false)}>
              Exit preview
            </Button>
          </div>
        </Alert>
      ) : null}
      {notice ? <Alert tone={notice.tone} title={notice.title} /> : null}
      <nav aria-label="Course sections" className="border-b border-border">
        <ul className="-mb-px flex gap-1 overflow-x-auto">
          {COURSE_SECTIONS.map((section) => {
            const href = section.segment ? `${base}/${section.segment}` : base;
            const current = pathname === href;
            return (
              <li key={section.label}>
                <Link
                  href={href}
                  aria-current={current ? "page" : undefined}
                  className="inline-flex min-h-11 items-center border-b-2 border-transparent px-3 text-sm font-medium whitespace-nowrap text-foreground-muted hover:text-foreground focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-focus aria-[current=page]:border-primary aria-[current=page]:text-primary"
                >
                  {section.label}
                </Link>
              </li>
            );
          })}
        </ul>
      </nav>
    </div>
  );
}
