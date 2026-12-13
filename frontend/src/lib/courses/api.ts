/**
 * Typed contracts for the course API (`/api/courses`, see `backend/README.md`).
 *
 * Every route needs the bearer access token. Bodies are snake_case, times are
 * RFC 3339 strings, and lists are pages of `{ items, next_cursor }`.
 */

import { apiRequest } from "@/lib/api/client";

/** Lifecycle of a course: drafts are visible only to its instructors. */
export type CourseStatus = "DRAFT" | "PUBLISHED" | "ARCHIVED";

/** The caller's role within one course; unrelated to the global role. */
export type CourseRole = "INSTRUCTOR" | "STUDENT";

/** One page of a cursor-paginated list. */
export interface Page<T> {
  items: T[];
  /** Opaque cursor for the next page, or `null` on the last page. */
  next_cursor: string | null;
}

/** A course in My Courses (`GET /api/courses/mine`). */
export interface MyCourse {
  id: string;
  title: string;
  code: string | null;
  term: string | null;
  status: CourseStatus;
  role: CourseRole;
  joined_at: string;
}

/** Filters for {@link listMyCourses}. */
export interface MyCoursesQuery {
  role?: CourseRole;
  status?: CourseStatus;
  cursor?: string | null;
  /** 1 to 100; the API defaults to 20. */
  limit?: number;
}

/** Builds `?a=b&…` from the defined values, or `""` when there are none. */
export function query(params: Record<string, string | number | null | undefined>): string {
  const search = new URLSearchParams();
  for (const [key, value] of Object.entries(params)) {
    if (value !== undefined && value !== null && value !== "") search.set(key, String(value));
  }
  const text = search.toString();
  return text ? `?${text}` : "";
}

/**
 * `GET /api/courses/mine`: the caller's courses, most recently joined first.
 * Drafts are listed only for their instructors.
 */
export function listMyCourses(
  accessToken: string,
  { role, status, cursor, limit }: MyCoursesQuery = {},
): Promise<Page<MyCourse>> {
  return apiRequest<Page<MyCourse>>(
    `/api/courses/mine${query({ role, status, cursor, limit })}`,
    { accessToken },
  );
}
