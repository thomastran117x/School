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

/** The course owner as shown to members; no email address. */
export interface CourseOwner {
  id: string;
  display_name: string;
}

/** A course's detail (`GET /api/courses/{id}`), also returned by every course mutation. */
export interface Course {
  id: string;
  title: string;
  code: string | null;
  term: string | null;
  /** May be empty. */
  description: string;
  status: CourseStatus;
  owner: CourseOwner;
  /** The caller's membership, or `null` for an administrator who is not a member. */
  role: CourseRole | null;
  /** Display hint: the caller may edit and manage the course. The API decides. */
  can_manage: boolean;
  published_at: string | null;
  archived_at: string | null;
  /** Sent back on edit, so a concurrent change is detected. */
  version: number;
  created_at: string;
  updated_at: string;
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

/**
 * `GET /api/courses/{id}`. A missing course and one the caller may not see both
 * answer `404 not_found`; a malformed id answers `400`.
 */
export function getCourse(accessToken: string, courseId: string): Promise<Course> {
  return apiRequest<Course>(`/api/courses/${encodeURIComponent(courseId)}`, { accessToken });
}

/** Body of {@link createCourse}. Omit `code` and `term` rather than sending blanks. */
export interface CreateCourseRequest {
  /** 1–200 characters after trimming. */
  title: string;
  /** 1–32 characters after trimming. */
  code?: string;
  /** 1–64 characters after trimming. */
  term?: string;
  /** At most 10 000 characters, stored as written. */
  description: string;
}

/**
 * `POST /api/courses`: creates a draft owned by the caller, who becomes its
 * instructor. `403` unless the caller's current global role may create
 * courses; `409 duplicate_course_code` for a code they already use that term.
 */
export function createCourse(accessToken: string, request: CreateCourseRequest): Promise<Course> {
  return apiRequest<Course>("/api/courses", { method: "POST", accessToken, body: request });
}

/**
 * Body of {@link updateCourse}: only the fields that changed, plus the version
 * the edit is based on. `null` clears `code` or `term`.
 */
export interface UpdateCourseRequest {
  version: number;
  title?: string;
  code?: string | null;
  term?: string | null;
  description?: string;
}

/**
 * `PATCH /api/courses/{id}`. `409 stale_version` when someone else changed
 * the course first, `409 course_archived` for an archived course, and
 * `409 duplicate_course_code`.
 */
export function updateCourse(
  accessToken: string,
  courseId: string,
  request: UpdateCourseRequest,
): Promise<Course> {
  return apiRequest<Course>(`/api/courses/${encodeURIComponent(courseId)}`, {
    method: "PATCH",
    accessToken,
    body: request,
  });
}

/**
 * `POST /api/courses/{id}/publish`: publishes a draft, or restores an archived
 * course. `409 invalid_transition` when it is already published.
 */
export function publishCourse(accessToken: string, courseId: string): Promise<Course> {
  return apiRequest<Course>(`/api/courses/${encodeURIComponent(courseId)}/publish`, {
    method: "POST",
    accessToken,
  });
}

/**
 * `POST /api/courses/{id}/archive`: makes the course read-only and removes its
 * join code; members keep access. `409 invalid_transition` when already archived.
 */
export function archiveCourse(accessToken: string, courseId: string): Promise<Course> {
  return apiRequest<Course>(`/api/courses/${encodeURIComponent(courseId)}/archive`, {
    method: "POST",
    accessToken,
  });
}

/** The result of redeeming a join code. */
export interface JoinResult {
  course_id: string;
  /** `STUDENT` for a new member; an existing member keeps their role. */
  role: CourseRole;
  /** `true` when the caller was already a member (`200`), `false` when they just joined (`201`). */
  already_member: boolean;
}

/**
 * `POST /api/courses/join`. Every unusable code (unknown, malformed, replaced,
 * turned off, expired, or for a course not accepting members) is the same
 * `404 invalid_join_code`. Throttled per user: `429 rate_limited`.
 */
export function joinCourse(accessToken: string, code: string): Promise<JoinResult> {
  return apiRequest<JoinResult>("/api/courses/join", { method: "POST", accessToken, body: { code } });
}

/**
 * `POST /api/courses/{id}/leave`. `409 owner_must_remain` for the course
 * owner and `409 course_archived` for an archived course.
 */
export async function leaveCourse(accessToken: string, courseId: string): Promise<void> {
  await apiRequest<void>(`/api/courses/${encodeURIComponent(courseId)}/leave`, {
    method: "POST",
    accessToken,
  });
}

/** A course member in the roster. */
export interface Member {
  user_id: string;
  display_name: string;
  role: CourseRole;
  joined_at: string;
  /** Present only for course managers. */
  email?: string;
}

/** Filters for {@link listMembers}. */
export interface MembersQuery {
  role?: CourseRole;
  cursor?: string | null;
  limit?: number;
}

/** `GET /api/courses/{id}/members`: instructors first, then by join time. */
export function listMembers(
  accessToken: string,
  courseId: string,
  { role, cursor, limit }: MembersQuery = {},
): Promise<Page<Member>> {
  return apiRequest<Page<Member>>(
    `/api/courses/${encodeURIComponent(courseId)}/members${query({ role, cursor, limit })}`,
    { accessToken },
  );
}

/** Whether a join code can be used right now. */
export type JoinCodeState = "active" | "expired" | "unusable";

/** A course's join code, shown only to course managers. */
export interface JoinCode {
  /** `XXXX-XXXX-XXXX`; `null` when the state is `unusable`. */
  code: string | null;
  state: JoinCodeState;
  /** `null` when it never expires. */
  expires_at: string | null;
  created_at: string;
}

/** `GET /api/courses/{id}/join-code`: `null` when joining is turned off. */
export async function getJoinCode(accessToken: string, courseId: string): Promise<JoinCode | null> {
  const envelope = await apiRequest<{ join_code: JoinCode | null }>(
    `/api/courses/${encodeURIComponent(courseId)}/join-code`,
    { accessToken },
  );
  return envelope.join_code;
}

/**
 * `POST /api/courses/{id}/join-code`: creates a code, replacing any current
 * one at once. `expiresAt` omitted means 30 days; `null` means it never
 * expires. `409 course_not_published` for a draft, `409 course_archived`.
 */
export async function createJoinCode(
  accessToken: string,
  courseId: string,
  expiresAt?: string | null,
): Promise<JoinCode> {
  const envelope = await apiRequest<{ join_code: JoinCode }>(
    `/api/courses/${encodeURIComponent(courseId)}/join-code`,
    {
      method: "POST",
      accessToken,
      body: expiresAt === undefined ? {} : { expires_at: expiresAt },
    },
  );
  return envelope.join_code;
}

/** `DELETE /api/courses/{id}/join-code`: turns joining off; members stay. */
export async function deleteJoinCode(accessToken: string, courseId: string): Promise<void> {
  await apiRequest<void>(`/api/courses/${encodeURIComponent(courseId)}/join-code`, {
    method: "DELETE",
    accessToken,
  });
}
