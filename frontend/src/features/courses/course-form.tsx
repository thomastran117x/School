"use client";

import Link from "next/link";
import { useRef, useState, type FormEvent, type ReactNode } from "react";

import { Button, buttonClasses } from "@/components/ui/button";
import { TextField } from "@/components/ui/text-field";
import { Textarea } from "@/components/ui/textarea";

/** What the course form edits; blank `code` and `term` mean "none". */
export interface CourseFormValues {
  title: string;
  code: string;
  term: string;
  description: string;
}

/** Errors keyed by the API's field names. */
export type CourseFieldErrors = Partial<Record<keyof CourseFormValues, string>>;

/** The API's limits, in characters (after trimming, except the description). */
export const COURSE_LIMITS = { title: 200, code: 32, term: 64, description: 10_000 } as const;

const FIELD_ORDER: (keyof CourseFormValues)[] = ["title", "code", "term", "description"];
// Single-line fields refuse control characters, including line breaks.
const CONTROL = /[\u0000-\u001f\u007f]/;

const length = (value: string) => [...value].length;

/** Checks the same rules as the API, so most mistakes are caught before sending. */
export function validateCourse(values: CourseFormValues): CourseFieldErrors {
  const errors: CourseFieldErrors = {};
  const title = values.title.trim();
  if (!title) errors.title = "Enter a title.";
  else if (length(title) > COURSE_LIMITS.title)
    errors.title = `Use at most ${COURSE_LIMITS.title} characters.`;
  else if (CONTROL.test(title)) errors.title = "Remove line breaks and other control characters.";

  for (const field of ["code", "term"] as const) {
    const value = values[field].trim();
    if (length(value) > COURSE_LIMITS[field]) {
      errors[field] = `Use at most ${COURSE_LIMITS[field]} characters.`;
    } else if (CONTROL.test(value)) {
      errors[field] = "Remove line breaks and other control characters.";
    }
  }

  if (length(values.description) > COURSE_LIMITS.description) {
    errors.description = `Use at most ${COURSE_LIMITS.description.toLocaleString("en-CA")} characters.`;
  }
  return errors;
}

/** Props for {@link CourseForm}. */
export interface CourseFormProps {
  initial: CourseFormValues;
  submitLabel: string;
  pendingLabel: string;
  /** Where "Cancel" goes. */
  cancelHref: string;
  /** Shows the values without letting them change, e.g. for an archived course. */
  readOnly?: boolean;
  /** Form-level messages, shown above the fields. */
  notice?: ReactNode;
  /**
   * Sends valid values to the API. Returns field errors to show inline, or
   * nothing when the caller handled the outcome itself.
   */
  onSubmit: (values: CourseFormValues) => Promise<CourseFieldErrors | void>;
}

/** Title, code, term and description, with inline validation. */
export function CourseForm({
  initial,
  submitLabel,
  pendingLabel,
  cancelHref,
  readOnly = false,
  notice,
  onSubmit,
}: CourseFormProps) {
  const [values, setValues] = useState(initial);
  const [errors, setErrors] = useState<CourseFieldErrors>({});
  const [pending, setPending] = useState(false);
  const submitting = useRef(false);
  const fields = useRef<Partial<Record<keyof CourseFormValues, HTMLElement | null>>>({});

  function update(field: keyof CourseFormValues, value: string) {
    setValues((current) => ({ ...current, [field]: value }));
    // A corrected field drops its error; the rest stay until the next submit.
    setErrors((current) => (current[field] ? { ...current, [field]: undefined } : current));
  }

  function focusFirst(found: CourseFieldErrors) {
    const first = FIELD_ORDER.find((field) => found[field]);
    if (first) fields.current[first]?.focus();
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (readOnly || submitting.current) return;
    const found = validateCourse(values);
    setErrors(found);
    if (Object.values(found).some(Boolean)) {
      focusFirst(found);
      return;
    }
    submitting.current = true;
    setPending(true);
    try {
      const rejected = await onSubmit(values);
      if (rejected && Object.values(rejected).some(Boolean)) {
        setErrors(rejected);
        focusFirst(rejected);
      }
    } finally {
      submitting.current = false;
      setPending(false);
    }
  }

  return (
    <form noValidate onSubmit={submit} className="flex max-w-2xl flex-col gap-6">
      {notice}
      <fieldset disabled={readOnly} className="flex min-w-0 flex-col gap-5">
        <legend className="sr-only">Course details</legend>
        <TextField
          ref={(element) => {
            fields.current.title = element;
          }}
          label="Title"
          value={values.title}
          onChange={(event) => update("title", event.target.value)}
          error={errors.title}
          autoComplete="off"
          required
        />
        <div className="grid gap-5 sm:grid-cols-2">
          <TextField
            ref={(element) => {
              fields.current.code = element;
            }}
            label="Course code (optional)"
            hint="For example, MATH 101."
            value={values.code}
            onChange={(event) => update("code", event.target.value)}
            error={errors.code}
            autoComplete="off"
          />
          <TextField
            ref={(element) => {
              fields.current.term = element;
            }}
            label="Term (optional)"
            hint="For example, Fall 2026."
            value={values.term}
            onChange={(event) => update("term", event.target.value)}
            error={errors.term}
            autoComplete="off"
          />
        </div>
        <Textarea
          ref={(element) => {
            fields.current.description = element;
          }}
          label="Description (optional)"
          hint="What students will learn and how the course runs."
          value={values.description}
          onChange={(event) => update("description", event.target.value)}
          error={errors.description}
          limit={COURSE_LIMITS.description}
          rows={8}
        />
      </fieldset>
      {readOnly ? null : (
        <div className="flex flex-wrap gap-2">
          <Button type="submit" pending={pending} pendingLabel={pendingLabel}>
            {submitLabel}
          </Button>
          <Link href={cancelHref} className={buttonClasses("secondary")}>
            Cancel
          </Link>
        </div>
      )}
    </form>
  );
}
