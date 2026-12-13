"use client";

import { Alert } from "@/components/ui/alert";
import { formatDate } from "@/lib/format";

import { useCourse } from "./course-workspace";

/** Course areas, in the order students meet them; `segment` once a section is built. */
const SECTIONS: { label: string; description: string; segment?: string }[] = [
  { label: "Modules", description: "Course materials, organized by week or topic." },
  { label: "Assignments", description: "Work to submit, with due dates and feedback." },
  { label: "Announcements", description: "Updates from your instructors." },
  { label: "People", description: "Instructors and classmates in this course." },
];

/** The course's front page: what it is, who teaches it, and where to go next. */
export function CourseOverview() {
  const { course, preview } = useCourse();

  return (
    <div className="flex flex-col gap-8">
      {course.status === "ARCHIVED" ? (
        <Alert title="This course is archived.">
          <p>
            It&apos;s read-only and kept for its history. Members can still view it, and no one
            new can join.
          </p>
        </Alert>
      ) : null}
      {course.status === "DRAFT" && course.can_manage && !preview ? (
        <Alert title="This course is a draft.">
          <p>Only instructors can see it. Students can join once it&apos;s published.</p>
        </Alert>
      ) : null}

      <div className="grid gap-8 lg:grid-cols-[minmax(0,2fr)_minmax(0,1fr)]">
        <section aria-labelledby="course-about" className="flex flex-col gap-3">
          <h2 id="course-about" className="text-lg font-semibold text-foreground">
            About this course
          </h2>
          {course.description.trim() ? (
            <p className="max-w-prose text-base break-words whitespace-pre-line text-foreground">
              {course.description}
            </p>
          ) : (
            <p className="text-sm text-foreground-muted">No description yet.</p>
          )}
        </section>

        <section aria-labelledby="course-details" className="flex flex-col gap-3">
          <h2 id="course-details" className="text-lg font-semibold text-foreground">
            Details
          </h2>
          <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-4 gap-y-2 text-sm">
            <dt className="text-foreground-muted">Instructor</dt>
            <dd className="break-words text-foreground">{course.owner.display_name}</dd>
            {course.code ? (
              <>
                <dt className="text-foreground-muted">Code</dt>
                <dd className="break-words text-foreground tabular-nums">{course.code}</dd>
              </>
            ) : null}
            {course.term ? (
              <>
                <dt className="text-foreground-muted">Term</dt>
                <dd className="break-words text-foreground">{course.term}</dd>
              </>
            ) : null}
            {course.published_at && course.status === "PUBLISHED" ? (
              <>
                <dt className="text-foreground-muted">Published</dt>
                <dd className="text-foreground tabular-nums">{formatDate(course.published_at)}</dd>
              </>
            ) : null}
            {course.archived_at && course.status === "ARCHIVED" ? (
              <>
                <dt className="text-foreground-muted">Archived</dt>
                <dd className="text-foreground tabular-nums">{formatDate(course.archived_at)}</dd>
              </>
            ) : null}
          </dl>
        </section>
      </div>

      <section aria-labelledby="course-sections" className="flex flex-col gap-3">
        <h2 id="course-sections" className="text-lg font-semibold text-foreground">
          Course sections
        </h2>
        <ul className="grid gap-3 sm:grid-cols-2">
          {SECTIONS.map((section) => (
            <li
              key={section.label}
              className="flex flex-col gap-1 rounded-lg border border-border bg-surface px-4 py-3"
            >
              <span className="font-semibold text-foreground">{section.label}</span>
              <span className="text-sm text-foreground-muted">{section.description}</span>
              <span className="text-sm text-foreground-muted">Not available yet.</span>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}
