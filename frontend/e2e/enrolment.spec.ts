import { expect, test } from "@playwright/test";

import { failure, horizontalOverflow, mockApi, page as listPage, session } from "./support/api";

/** Joining by code, People and join-code management; the API is mocked at the network layer. */

const COURSE_ID = "0190b6a4-0000-7000-8000-00000000c020";
const owner = { id: "0190b6a4-0000-7000-8000-000000000002", display_name: "Grace Hopper" };

function course(overrides: Record<string, unknown> = {}) {
  return {
    id: COURSE_ID,
    title: "Algebra",
    code: "MATH 101",
    term: "Fall 2026",
    description: "Linear equations.",
    status: "PUBLISHED",
    owner,
    role: "STUDENT",
    can_manage: false,
    published_at: "2026-12-01T10:00:00Z",
    archived_at: null,
    version: 1,
    created_at: "2026-11-20T10:00:00Z",
    updated_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

const listed = {
  id: COURSE_ID,
  title: "Algebra",
  code: "MATH 101",
  term: "Fall 2026",
  status: "PUBLISHED",
  role: "STUDENT",
  joined_at: "2026-12-13T10:00:00Z",
};

const instructor = {
  user_id: owner.id,
  display_name: owner.display_name,
  role: "INSTRUCTOR",
  joined_at: "2026-11-20T10:00:00Z",
};

/** A student's API where the code `ABCD-EFGH-JKMN` joins Algebra. */
async function studentApi(page: import("@playwright/test").Page, alreadyMember = false) {
  let member = alreadyMember;
  return mockApi(page, {
    "/api/auth/refresh": session("STUDENT"),
    "/api/courses/mine": (_request, url) =>
      listPage(member && url.searchParams.get("role") === "STUDENT" ? [listed] : []),
    "POST /api/courses/join": (request) => {
      const { code } = request.postDataJSON() as { code: string };
      if (code !== "ABCDEFGHJKMN") return failure(404, "invalid_join_code");
      const already = member;
      member = true;
      return {
        status: already ? 200 : 201,
        json: { course_id: COURSE_ID, role: "STUDENT", already_member: already },
      };
    },
    [`/api/courses/${COURSE_ID}`]: () =>
      member ? { status: 200, json: course() } : failure(404, "not_found"),
    [`/api/courses/${COURSE_ID}/members`]: (_request, url) =>
      listPage(url.searchParams.get("role") === "INSTRUCTOR" ? [instructor] : []),
  });
}

test("a student joins with a code and finds the course in My Courses", async ({ page }) => {
  const seen = await studentApi(page);
  await page.goto("/courses");
  await expect(page.getByText("You haven't joined any courses yet.")).toBeVisible();
  await page.getByRole("link", { name: "Join a course" }).first().click();

  await expect(page.getByRole("heading", { level: 1, name: "Join a course" })).toBeVisible();
  await page.getByRole("textbox", { name: "Join code" }).fill("abcd efgh jkmn");
  await page.getByRole("button", { name: "Join course" }).click();

  await expect(page).toHaveURL(new RegExp(`/courses/${COURSE_ID}\\?joined=new$`));
  await expect(page.getByText("You've joined this course.")).toBeVisible();
  const join = seen.find((call) => call.path === "/api/courses/join");
  expect(join?.body).toEqual({ code: "ABCDEFGHJKMN" });
  expect(page.url()).not.toContain("ABCD");

  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "My Courses" }).click();
  await expect(
    page.getByRole("region", { name: "Enrolled" }).getByRole("link", { name: /Algebra/ }),
  ).toBeVisible();
});

test("joining a course again is not an error", async ({ page }) => {
  await studentApi(page, true);
  await page.goto("/courses/join");
  await page.getByRole("textbox", { name: "Join code" }).fill("ABCD-EFGH-JKMN");
  await page.getByRole("button", { name: "Join course" }).click();
  await expect(page.getByText("You're already a member of this course.")).toBeVisible();
});

test("an unknown code gets the one refusal message", async ({ page }) => {
  await studentApi(page);
  await page.goto("/courses/join");
  await page.getByRole("textbox", { name: "Join code" }).fill("ZZZZ-ZZZZ-ZZZZ");
  await page.getByRole("button", { name: "Join course" }).click();
  await expect(page.getByText(/This code isn't valid\./)).toBeVisible();
  await expect(page).toHaveURL(/\/courses\/join$/);
});

test("a code for an archived course is refused the same way", async ({ page }) => {
  // The API answers every unusable code, archived courses included, with one 404.
  await mockApi(page, {
    "/api/auth/refresh": session("STUDENT"),
    "POST /api/courses/join": failure(404, "invalid_join_code"),
  });
  await page.goto("/courses/join");
  await page.getByRole("textbox", { name: "Join code" }).fill("ARCH-1VED-C0DE");
  await page.getByRole("button", { name: "Join course" }).click();
  await expect(page.getByText(/may no longer accept new members/)).toBeVisible();
});

test("a malformed code is caught before it is sent", async ({ page }) => {
  const seen = await studentApi(page);
  await page.goto("/courses/join");
  await page.getByRole("textbox", { name: "Join code" }).fill("ABC");
  await page.getByRole("button", { name: "Join course" }).click();
  await expect(page.getByText(/Join codes have 12 letters and numbers/)).toBeVisible();
  expect(seen.some((call) => call.path === "/api/courses/join")).toBe(false);
});

test("an instructor creates and replaces the join code on People", async ({ page }) => {
  let code: Record<string, unknown> | null = null;
  let made = 0;
  const seen = await mockApi(page, {
    "/api/auth/refresh": session("INSTRUCTOR"),
    [`/api/courses/${COURSE_ID}`]: {
      status: 200,
      json: course({ role: "INSTRUCTOR", can_manage: true, owner: { id: "0190b6a4-0000-7000-8000-000000000001", display_name: "Ada Lovelace" } }),
    },
    [`/api/courses/${COURSE_ID}/members`]: (_request, url) =>
      listPage(
        url.searchParams.get("role") === "INSTRUCTOR"
          ? [{ ...instructor, email: "grace@example.com" }]
          : [{ user_id: "s1", display_name: "Alan Turing", role: "STUDENT", joined_at: "2026-12-02T10:00:00Z", email: "alan@example.com" }],
      ),
    [`GET /api/courses/${COURSE_ID}/join-code`]: () => ({ status: 200, json: { join_code: code } }),
    [`POST /api/courses/${COURSE_ID}/join-code`]: () => {
      made += 1;
      code = {
        code: made === 1 ? "ABCD-EFGH-JKMN" : "WXYZ-2345-6789",
        state: "active",
        expires_at: null,
        created_at: "2026-12-13T10:00:00Z",
      };
      return { status: 201, json: { join_code: code } };
    },
  });

  await page.goto(`/courses/${COURSE_ID}`);
  await page.getByRole("navigation", { name: "Course sections" }).getByRole("link", { name: "People" }).click();
  await expect(page).toHaveURL(new RegExp(`/courses/${COURSE_ID}/people$`));
  await expect(page.getByRole("cell", { name: "alan@example.com" })).toBeVisible();

  const panel = page.getByRole("region", { name: "Join code" });
  await panel.getByLabel("Code lasts").selectOption({ label: "Never expires" });
  await panel.getByRole("button", { name: "Create join code" }).click();
  await expect(panel.getByText("ABCD-EFGH-JKMN")).toBeVisible();
  await expect(panel.locator("p", { hasText: "Never expires" })).toBeVisible();

  await panel.getByRole("button", { name: "Replace code" }).click();
  await page.getByRole("dialog", { name: "Replace the join code?" }).getByRole("button", { name: "Replace code" }).click();
  await expect(panel.getByText("WXYZ-2345-6789")).toBeVisible();
  await expect(panel.getByText("ABCD-EFGH-JKMN")).toHaveCount(0);

  const posts = seen.filter((call) => call.method === "POST" && call.path.endsWith("/join-code"));
  // The expiry choice is kept for the replacement.
  expect(posts.map((call) => call.body)).toEqual([{ expires_at: null }, { expires_at: null }]);
});

test("People fits a 320 px screen", async ({ page }) => {
  await studentApi(page, true);
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto(`/courses/${COURSE_ID}/people`);
  await expect(page.getByRole("region", { name: "Instructors" })).toBeVisible();
  await expect(page.getByText("Grace Hopper").last()).toBeVisible();
  expect(await horizontalOverflow(page)).toBeLessThanOrEqual(0);
});
