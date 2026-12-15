"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { useLayoutEffect, useRef, useState, type FormEvent } from "react";

import { Button, buttonClasses } from "@/components/ui/button";
import { PageHeader } from "@/components/ui/page-header";
import { TextField } from "@/components/ui/text-field";
import { ApiError } from "@/lib/api/client";
import { FormErrorAlert, apiFieldErrors, commonFailure, type FormError } from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { joinCourse } from "@/lib/courses/api";

/** Characters of a join code (Crockford base32: no I, L, O or U). */
const CODE = /^[0-9A-HJKMNP-TV-Z]{12}$/;

/**
 * Reads a code the way the API does: case and spaces or hyphens don't matter,
 * `O` is zero and `I` or `L` is one.
 */
export function normalizeJoinCode(input: string): string {
  return input
    .toUpperCase()
    .replace(/[\s-]+/g, "")
    .replace(/O/g, "0")
    .replace(/[IL]/g, "1");
}

/** An inline error for the code field, or `undefined` when it could be a code. */
export function joinCodeError(input: string): string | undefined {
  const code = normalizeJoinCode(input);
  if (!code) return "Enter the join code.";
  if (!CODE.test(code)) return "Join codes have 12 letters and numbers, like ABCD-EFGH-JKMN.";
  return undefined;
}

/** The one message for every code the API won't accept; it never says which reason. */
export const INVALID_CODE =
  "This code isn't valid. It may have expired or been replaced, or the course may no longer accept new members. Check the code with your instructor.";

/** Redeems a join code and opens the course. */
export function JoinCourse() {
  const router = useRouter();
  const authed = useAuthed();
  const [code, setCode] = useState("");
  const [fieldError, setFieldError] = useState<string | undefined>();
  const [formError, setFormError] = useState<FormError | null>(null);
  const [pending, setPending] = useState(false);
  const submitting = useRef(false);
  const input = useRef<HTMLInputElement>(null);
  // The router keeps this page mounted (hidden) after it opens the course; the
  // next visit starts with an empty field, not the last code or "Joining…".
  useLayoutEffect(
    () => () => {
      if (!submitting.current) return;
      submitting.current = false;
      setPending(false);
      setCode("");
    },
    [],
  );

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (submitting.current) return;
    const error = joinCodeError(code);
    setFieldError(error);
    setFormError(null);
    if (error) {
      input.current?.focus();
      return;
    }
    submitting.current = true;
    setPending(true);
    try {
      const result = await authed((token) => joinCourse(token, normalizeJoinCode(code)));
      router.push(`/courses/${result.course_id}?joined=${result.already_member ? "already" : "new"}`);
      // Stay pending while the course opens.
      return;
    } catch (failure) {
      if (failure instanceof SessionEnded) return;
      if (failure instanceof ApiError && failure.code === "invalid_join_code") {
        setFieldError(INVALID_CODE);
        input.current?.focus();
      } else if (apiFieldErrors(failure).code) {
        setFieldError(apiFieldErrors(failure).code);
        input.current?.focus();
      } else {
        setFormError(
          commonFailure(failure) ?? {
            title: "You weren't added to the course.",
            detail: "Try again.",
            requestId: failure instanceof ApiError ? failure.requestId : null,
          },
        );
      }
    }
    submitting.current = false;
    setPending(false);
  }

  return (
    <div className="flex flex-col gap-8">
      <PageHeader
        title="Join a course"
        description="Enter the join code your instructor gave you."
      />
      <form noValidate onSubmit={submit} className="flex max-w-md flex-col gap-5">
        {formError ? <FormErrorAlert error={formError} /> : null}
        <TextField
          ref={input}
          label="Join code"
          hint="12 letters and numbers, like ABCD-EFGH-JKMN. Capital letters and hyphens are optional."
          value={code}
          onChange={(event) => {
            setCode(event.target.value);
            setFieldError(undefined);
          }}
          error={fieldError}
          autoComplete="off"
          autoCapitalize="characters"
          spellCheck={false}
          className="font-mono tracking-wider"
        />
        <div className="flex flex-wrap gap-2">
          <Button type="submit" pending={pending} pendingLabel="Joining…">
            Join course
          </Button>
          <Link href="/courses" className={buttonClasses("secondary")}>
            Cancel
          </Link>
        </div>
      </form>
    </div>
  );
}
