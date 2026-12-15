"use client";

import { useState } from "react";

import { Button } from "@/components/ui/button";
import { ConfirmDialog } from "@/components/ui/confirm-dialog";
import { ApiError } from "@/lib/api/client";
import { commonFailure, type FormError } from "@/lib/api/errors";
import { SessionEnded, useAuthed } from "@/lib/auth/use-authed";
import { archiveCourse, publishCourse, type Course } from "@/lib/courses/api";

type Action = "publish" | "archive" | "restore";

/** What each action does, said before it happens. */
const ACTIONS: Record<
  Action,
  {
    button: string;
    title: string;
    description: string;
    confirm: string;
    pending: string;
    done: string;
    tone: "primary" | "destructive";
  }
> = {
  publish: {
    button: "Publish course",
    title: "Publish this course?",
    description:
      "Students can see it and join it with a join code once it's published. Create a join code to share with them.",
    confirm: "Publish",
    pending: "Publishing…",
    done: "The course is published.",
    tone: "primary",
  },
  archive: {
    button: "Archive course",
    title: "Archive this course?",
    description:
      "The course becomes read-only. Its join code is removed and no one new can join. Members keep access to its history, and you can restore it later.",
    confirm: "Archive course",
    pending: "Archiving…",
    done: "The course is archived.",
    tone: "destructive",
  },
  restore: {
    button: "Restore course",
    title: "Restore this course?",
    description:
      "It's published again and members can work in it. The old join code isn't restored; create a new one if students need to join.",
    confirm: "Restore",
    pending: "Restoring…",
    done: "The course is restored and published.",
    tone: "primary",
  },
};

/** The actions available from a status, primary first. */
export function actionsFor(course: Course): Action[] {
  switch (course.status) {
    case "DRAFT":
      return ["publish", "archive"];
    case "PUBLISHED":
      return ["archive"];
    case "ARCHIVED":
      return ["restore"];
  }
}

/** Props for {@link CourseStatusActions}. */
export interface CourseStatusActionsProps {
  course: Course;
  onChanged: (course: Course) => void;
  /** Fetches the course again after a conflict. */
  onStale: () => Promise<void>;
  /** Reports the outcome to show under the header. */
  onNotice: (notice: { tone: "success" | "error"; title: string } | null) => void;
}

/** Publish, archive and restore, each confirmed first. Shown only to managers. */
export function CourseStatusActions({ course, onChanged, onStale, onNotice }: CourseStatusActionsProps) {
  const authed = useAuthed();
  const [open, setOpen] = useState<Action | null>(null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<FormError | null>(null);
  const available = actionsFor(course);

  function start(action: Action) {
    setError(null);
    setOpen(action);
  }

  async function confirm() {
    if (!open || pending) return;
    setPending(true);
    setError(null);
    try {
      const run = open === "archive" ? archiveCourse : publishCourse;
      const updated = await authed((token) => run(token, course.id));
      onChanged(updated);
      onNotice({ tone: "success", title: ACTIONS[open].done });
      setOpen(null);
    } catch (failure) {
      if (failure instanceof SessionEnded) return;
      if (
        failure instanceof ApiError &&
        (failure.code === "invalid_transition" || failure.status === 403 || failure.status === 404)
      ) {
        // Someone else changed the course, or this user's access; show what is true now.
        setOpen(null);
        await onStale();
        onNotice({
          tone: "error",
          title: "The course had already changed. It now shows its latest state.",
        });
        return;
      }
      setError(
        commonFailure(failure) ?? {
          title: "That didn't work.",
          detail: "Try again.",
          requestId: failure instanceof ApiError ? failure.requestId : null,
        },
      );
    } finally {
      setPending(false);
    }
  }

  const current = open ? ACTIONS[open] : null;
  return (
    <>
      {available.map((action, index) => (
        <Button
          key={action}
          // One primary action: publish or restore; archiving never is.
          variant={index === 0 && action !== "archive" ? "primary" : "secondary"}
          onClick={() => start(action)}
        >
          {ACTIONS[action].button}
        </Button>
      ))}
      <ConfirmDialog
        open={current !== null}
        title={current?.title ?? ""}
        description={current?.description}
        confirmLabel={current?.confirm ?? ""}
        pendingLabel={current?.pending ?? ""}
        tone={current?.tone}
        pending={pending}
        error={error}
        onConfirm={confirm}
        onCancel={() => setOpen(null)}
      />
    </>
  );
}
