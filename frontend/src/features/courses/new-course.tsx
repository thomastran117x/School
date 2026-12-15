"use client";

import { useRouter } from "next/navigation";
import { useLayoutEffect, useRef, useState } from "react";

import { Alert } from "@/components/ui/alert";
import { PageHeader } from "@/components/ui/page-header";
import { UnavailableState } from "@/components/ui/states";
import { ApiError } from "@/lib/api/client";
import { FormErrorAlert, apiFieldErrors, commonFailure, type FormError } from "@/lib/api/errors";
import { useSession } from "@/lib/auth/session";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { createCourse, type CreateCourseRequest } from "@/lib/courses/api";

import { CourseForm, type CourseFieldErrors, type CourseFormValues } from "./course-form";
import { canCreateCourses } from "./my-courses";

/** The duplicate-code conflict, worded for the code field. */
export const DUPLICATE_CODE = "You already have a course with this code in this term.";

/** Builds the create request: trimmed text, and no blank code or term. */
export function createRequest(values: CourseFormValues): CreateCourseRequest {
  const request: CreateCourseRequest = {
    title: values.title.trim(),
    description: values.description,
  };
  const code = values.code.trim();
  const term = values.term.trim();
  if (code) request.code = code;
  if (term) request.term = term;
  return request;
}

const EMPTY: CourseFormValues = { title: "", code: "", term: "", description: "" };

/** Creates a draft course and opens it. */
export function NewCourse() {
  const router = useRouter();
  const { user } = useSession();
  const authed = useAuthed();
  const [formError, setFormError] = useState<FormError | null>(null);
  // The API checks the current role; a stale session may still claim it.
  const [refused, setRefused] = useState(false);
  // The router keeps this page mounted (hidden) after it opens the new course;
  // a later visit must start from an empty form, not the course just created.
  const [formKey, setFormKey] = useState(0);
  const created = useRef(false);
  useLayoutEffect(
    () => () => {
      if (!created.current) return;
      created.current = false;
      setFormKey((key) => key + 1);
      setFormError(null);
    },
    [],
  );

  if (refused || !canCreateCourses(user?.role)) {
    return (
      <UnavailableState
        title="You can't create courses"
        link={{ href: "/courses", label: "Go to My Courses" }}
      >
        <p>
          Only instructors can create courses. If you teach, ask an administrator to give your
          account instructor access.
        </p>
      </UnavailableState>
    );
  }

  async function submit(values: CourseFormValues): Promise<CourseFieldErrors | void> {
    setFormError(null);
    try {
      const course = await authed((token) => createCourse(token, createRequest(values)));
      created.current = true;
      router.push(`/courses/${course.id}`);
    } catch (error) {
      if (error instanceof SessionEnded) return;
      if (error instanceof ApiError && error.status === 403) {
        setRefused(true);
        return;
      }
      if (error instanceof ApiError && error.code === "duplicate_course_code") {
        return { code: DUPLICATE_CODE };
      }
      const fields = apiFieldErrors(error);
      if (Object.keys(fields).length) return fields;
      setFormError(
        commonFailure(error) ?? {
          title: "The course wasn't created.",
          detail: "Check the details and try again.",
          requestId: error instanceof ApiError ? error.requestId : null,
        },
      );
    }
  }

  return (
    <div className="flex flex-col gap-8">
      <PageHeader title="New course" description="Set up the course students will join." />
      <CourseForm
        key={formKey}
        initial={EMPTY}
        submitLabel="Create course"
        pendingLabel="Creating…"
        cancelHref="/courses"
        onSubmit={submit}
        notice={
          <>
            <Alert title="New courses start as drafts.">
              <p>Only instructors can see a draft. Publish it when it&apos;s ready for students.</p>
            </Alert>
            {formError ? <FormErrorAlert error={formError} /> : null}
          </>
        }
      />
    </div>
  );
}
