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

import { Badge } from "@/components/ui/badge";
import { ErrorState, LoadingState, UnavailableState } from "@/components/ui/states";
import { ApiError } from "@/lib/api/client";
import { LINK_CLASS, loadFailure, type FormError } from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { getCourse, type Course, type CourseStatus } from "@/lib/courses/api";

/** What every page of a course can read and update. */
export interface CourseWorkspaceValue {
  course: Course;
  /** Fetches the course again, e.g. after a conflict. */
  reload: () => Promise<void>;
  /** Shows a course the API just returned from a mutation. */
  replaceCourse: (course: Course) => void;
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
export const COURSE_SECTIONS: CourseSection[] = [{ segment: "", label: "Overview" }];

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

  const replaceCourse = useCallback((course: Course) => setLoad({ kind: "ready", course }), []);
  const course = load.kind === "ready" ? load.course : null;
  const value = useMemo(
    () => (course ? { course, reload: fetchCourse, replaceCourse } : null),
    [course, fetchCourse, replaceCourse],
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
        <CourseHeader course={load.course} />
        {children}
      </div>
    </CourseContext>
  );
}

/** Who the viewer is in this course, in words. */
function roleLabel(course: Course): string {
  if (course.role === "INSTRUCTOR") return "You teach this course";
  if (course.role === "STUDENT") return "You're enrolled";
  return "Viewing as an administrator";
}

function CourseHeader({ course }: { course: Course }) {
  const pathname = usePathname();
  const base = `/courses/${course.id}`;
  const details = [course.code, course.term].filter(Boolean).join(" · ");
  const badge = statusBadge(course.status);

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
      <div className="flex flex-col gap-2">
        <h1 className="text-2xl font-semibold break-words text-foreground sm:text-3xl">
          {course.title}
        </h1>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-2 text-sm text-foreground-muted">
          {details ? <span className="tabular-nums">{details}</span> : null}
          <Badge tone={badge.tone}>{badge.label}</Badge>
          <span>{roleLabel(course)}</span>
        </div>
      </div>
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
