"use client";

import Link from "next/link";
import { useLayoutEffect, useState } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { ApiError } from "@/lib/api/client";
import {
  FormErrorAlert,
  LINK_CLASS,
  apiFieldErrors,
  commonFailure,
  type FormError,
} from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { updateCourse, type Course, type UpdateCourseRequest } from "@/lib/courses/api";

import { CourseForm, type CourseFieldErrors, type CourseFormValues } from "./course-form";
import { useCourse } from "./course-workspace";
import { DUPLICATE_CODE } from "./new-course";

/** The form's view of a course. */
export function formValues(course: Course): CourseFormValues {
  return {
    title: course.title,
    code: course.code ?? "",
    term: course.term ?? "",
    description: course.description,
  };
}

/**
 * The PATCH body: only what changed, against the version the form was loaded
 * from. A cleared code or term is sent as `null`. `null` overall means no change.
 */
export function updateRequest(course: Course, values: CourseFormValues): UpdateCourseRequest | null {
  const request: UpdateCourseRequest = { version: course.version };
  const title = values.title.trim();
  if (title !== course.title) request.title = title;
  for (const field of ["code", "term"] as const) {
    const next = values[field].trim() || null;
    if (next !== course[field]) request[field] = next;
  }
  if (values.description !== course.description) request.description = values.description;
  return Object.keys(request).length > 1 ? request : null;
}

type Notice =
  | { kind: "saved" }
  | { kind: "unchanged" }
  | { kind: "stale" }
  | { kind: "error"; error: FormError };

/** Edits a course's details. Status changes live in the workspace header. */
export function EditCourse() {
  const { course, reload, replaceCourse } = useCourse();
  const authed = useAuthed();
  const [notice, setNotice] = useState<Notice | null>(null);
  // The router keeps this page mounted (hidden) between visits; an old
  // "Changes saved." must not greet the next one.
  useLayoutEffect(() => () => setNotice(null), []);
  const [reloading, setReloading] = useState(false);
  const overview = `/courses/${course.id}`;

  if (!course.can_manage) {
    return (
      <Alert title="Only the course's instructors can edit it.">
        <p>
          <Link href={overview} className={LINK_CLASS}>
            Back to the course
          </Link>
        </p>
      </Alert>
    );
  }

  const archived = course.status === "ARCHIVED";

  async function submit(values: CourseFormValues): Promise<CourseFieldErrors | void> {
    setNotice(null);
    const request = updateRequest(course, values);
    if (!request) {
      setNotice({ kind: "unchanged" });
      return;
    }
    try {
      replaceCourse(await authed((token) => updateCourse(token, course.id, request)));
      setNotice({ kind: "saved" });
    } catch (error) {
      if (error instanceof SessionEnded) return;
      if (error instanceof ApiError) {
        if (error.code === "stale_version") {
          setNotice({ kind: "stale" });
          return;
        }
        if (error.code === "duplicate_course_code") return { code: DUPLICATE_CODE };
        if (error.code === "course_archived" || error.status === 403 || error.status === 404) {
          // The course changed state or access; show what is true now.
          await reload();
          setNotice({
            kind: "error",
            error: { title: "Your changes weren't saved.", detail: "The course has changed. Check its current state." },
          });
          return;
        }
      }
      const fields = apiFieldErrors(error);
      if (Object.keys(fields).length) return fields;
      setNotice({
        kind: "error",
        error: commonFailure(error) ?? {
          title: "Your changes weren't saved.",
          detail: "Try again.",
          requestId: error instanceof ApiError ? error.requestId : null,
        },
      });
    }
  }

  async function loadLatest() {
    setReloading(true);
    await reload();
    setReloading(false);
    setNotice(null);
  }

  let message = null;
  if (archived) {
    message = (
      <Alert title="This course is archived, so it can't be edited.">
        <p>Restore it to make changes.</p>
      </Alert>
    );
  } else if (notice?.kind === "saved") {
    message = <Alert tone="success" title="Changes saved." />;
  } else if (notice?.kind === "unchanged") {
    message = <Alert title="There are no changes to save." />;
  } else if (notice?.kind === "stale") {
    message = (
      <Alert tone="error" title="Someone else changed this course since you opened it.">
        <p>Load the latest version, then make your changes again.</p>
        <div className="mt-3">
          <Button variant="secondary" onClick={loadLatest} pending={reloading} pendingLabel="Loading…">
            Load the latest version
          </Button>
        </div>
      </Alert>
    );
  } else if (notice?.kind === "error") {
    message = <FormErrorAlert error={notice.error} />;
  }

  return (
    <section aria-labelledby="edit-course" className="flex flex-col gap-6">
      <h2 id="edit-course" className="text-lg font-semibold text-foreground">
        Edit course
      </h2>
      {/* A new version (a save or a reload) starts the form from the server's values. */}
      <CourseForm
        key={course.version}
        initial={formValues(course)}
        submitLabel="Save changes"
        pendingLabel="Saving…"
        cancelHref={overview}
        readOnly={archived}
        notice={message}
        onSubmit={submit}
      />
    </section>
  );
}
