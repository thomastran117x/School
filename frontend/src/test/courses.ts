import type { Role, TokenResponse } from "@/lib/auth/types";
import type { Course } from "@/lib/courses/api";

/** The course most component tests open. */
export const COURSE_ID = "0190b6a4-0000-7000-8000-00000000c001";

/** A successful refresh for a user with the global `role`. */
export function tokensFor(role: Role): TokenResponse {
  return {
    access_token: "header.claims.signature",
    token_type: "Bearer",
    expires_in: 900,
    user: {
      id: "0190b6a4-0000-7000-8000-000000000001",
      email: "ada@example.com",
      display_name: "Ada",
      role,
      email_verified: true,
    },
  };
}

/** A published course as a student sees it; override what a test needs. */
export function courseFixture(overrides: Partial<Course> = {}): Course {
  return {
    id: COURSE_ID,
    title: "Algebra",
    code: "MATH 101",
    term: "Fall 2026",
    description: "Linear equations.\nQuadratics.",
    status: "PUBLISHED",
    owner: { id: "0190b6a4-0000-7000-8000-000000000002", display_name: "Grace Hopper" },
    role: "STUDENT",
    can_manage: false,
    published_at: "2026-12-01T10:00:00Z",
    archived_at: null,
    version: 3,
    created_at: "2026-11-20T10:00:00Z",
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}
