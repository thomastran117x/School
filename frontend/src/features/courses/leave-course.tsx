"use client";

import { useRouter } from "next/navigation";
import { useLayoutEffect, useState } from "react";

import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { ApiError } from "@/lib/api/client";
import { commonFailure, type FormError } from "@/lib/api/errors";
import { useSession } from "@/lib/auth/session";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { leaveCourse } from "@/lib/courses/api";

import { useCourse } from "./course-workspace";

/** Why the API refused, in words. */
function leaveFailure(error: unknown): FormError {
  if (error instanceof ApiError) {
    if (error.code === "owner_must_remain") return { title: "The course owner can't leave it." };
    if (error.code === "course_archived") {
      return { title: "You can't leave an archived course.", detail: "It's kept as it was." };
    }
    if (error.status === 404) return { title: "You're no longer a member of this course." };
  }
  return (
    commonFailure(error) ?? {
      title: "You weren't removed from the course.",
      detail: "Try again.",
      requestId: error instanceof ApiError ? error.requestId : null,
    }
  );
}

/**
 * Lets a member leave the course. Not offered to the owner, to an
 * administrator who is not a member, or for an archived course; the API
 * refuses those anyway.
 */
export function LeaveCourse() {
  const router = useRouter();
  const { user } = useSession();
  const { course } = useCourse();
  const authed = useAuthed();
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<FormError | null>(null);
  // Leaving opens My Courses while the router keeps this page hidden; a later
  // visit must not find the dialog still open.
  useLayoutEffect(
    () => () => {
      setOpen(false);
      setPending(false);
      setError(null);
    },
    [],
  );

  const isOwner = user?.id === course.owner.id;
  if (!course.role || isOwner || course.status === "ARCHIVED") return null;

  async function leave() {
    setPending(true);
    setError(null);
    try {
      await authed((token) => leaveCourse(token, course.id));
      router.push("/courses");
    } catch (failure) {
      if (failure instanceof SessionEnded) return;
      setError(leaveFailure(failure));
      setPending(false);
    }
  }

  return (
    <section aria-labelledby="course-membership" className="flex flex-col items-start gap-3">
      <h2 id="course-membership" className="text-lg font-semibold text-foreground">
        Your membership
      </h2>
      <p className="text-sm text-foreground-muted">
        Leave this course if you no longer take it. You&apos;ll need a new join code to come back.
      </p>
      <Button
        variant="secondary"
        onClick={() => {
          setError(null);
          setOpen(true);
        }}
      >
        Leave course
      </Button>
      <ConfirmDialog
        open={open}
        title="Leave this course?"
        description="You'll lose access to it. To rejoin, you'll need a valid join code from your instructor."
        confirmLabel="Leave course"
        pendingLabel="Leaving…"
        tone="destructive"
        pending={pending}
        error={error}
        onConfirm={leave}
        onCancel={() => setOpen(false)}
      />
    </section>
  );
}
