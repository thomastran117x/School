import { expect, test } from "@playwright/test";

import { failure, horizontalOverflow, mockApi, page as listPage, session } from "./support/api";

/** Instructors create, edit and publish courses; the API is mocked at the network layer. */

const COURSE_ID = "0190b6a4-0000-7000-8000-00000000c010";

/** A course as the API returns it to its instructor. */
function course(overrides: Record<string, unknown> = {}) {
  return {
    id: COURSE_ID,
    title: "Algebra",
    code: "MATH 101",
    term: null,
    description: "",
    status: "DRAFT",
    owner: { id: "0190b6a4-0000-7000-8000-000000000001", display_name: "Ada Lovelace" },
    role: "INSTRUCTOR",
    can_manage: true,
    published_at: null,
    archived_at: null,
    version: 0,
    created_at: "2026-12-13T10:00:00Z",
    updated_at: "2026-12-13T10:00:00Z",
    ...overrides,
  };
}

test("an instructor creates a course, lands on it and publishes it", async ({ page }) => {
  let current: Record<string, unknown> | null = null;
  const seen = await mockApi(page, {
    "/api/auth/refresh": session("INSTRUCTOR"),
    "/api/courses/mine": listPage([]),
    "POST /api/courses": (request) => {
      const body = request.postDataJSON() as Record<string, unknown>;
      current = course({ title: body.title, code: body.code ?? null });
      return { status: 201, json: current };
    },
    [`/api/courses/${COURSE_ID}`]: () => ({ status: 200, json: current }),
    [`POST /api/courses/${COURSE_ID}/publish`]: () => {
      current = course({ ...current, status: "PUBLISHED", published_at: "2026-12-13T11:00:00Z" });
      return { status: 200, json: current };
    },
  });

  await page.goto("/courses");
  await page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "New course" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "New course" })).toBeVisible();

  await page.getByRole("button", { name: "Create course" }).click();
  await expect(page.getByText("Enter a title.")).toBeVisible();

  await page.getByRole("textbox", { name: "Title" }).fill("Algebra");
  await page.getByLabel("Course code (optional)").fill("MATH 101");
  await page.getByRole("button", { name: "Create course" }).click();

  await expect(page).toHaveURL(new RegExp(`/courses/${COURSE_ID}$`));
  await expect(page.getByText("This course is a draft.")).toBeVisible();
  const created = seen.find((call) => call.method === "POST" && call.path === "/api/courses");
  expect(created?.body).toEqual({ title: "Algebra", code: "MATH 101", description: "" });

  await page.getByRole("button", { name: "Publish course" }).click();
  const dialog = page.getByRole("dialog", { name: "Publish this course?" });
  await expect(dialog.getByRole("button", { name: "Cancel" })).toBeFocused();
  await dialog.getByRole("button", { name: "Publish" }).click();

  await expect(page.getByText("The course is published.")).toBeVisible();
  await expect(page.getByText("This course is a draft.")).toHaveCount(0);
});

test("an instructor edits a course and is told about a concurrent change", async ({ page }) => {
  let version = 2;
  await mockApi(page, {
    "/api/auth/refresh": session("INSTRUCTOR"),
    [`GET /api/courses/${COURSE_ID}`]: () => ({
      status: 200,
      json: course({ status: "PUBLISHED", version, title: version > 2 ? "Algebra I" : "Algebra" }),
    }),
    [`PATCH /api/courses/${COURSE_ID}`]: () => {
      version = 3;
      return failure(409, "stale_version");
    },
  });
  await page.goto(`/courses/${COURSE_ID}`);
  await page.getByRole("link", { name: "Edit course" }).click();
  await expect(page).toHaveURL(new RegExp(`/courses/${COURSE_ID}/edit$`));

  await page.getByRole("textbox", { name: "Title" }).fill("Algebra II");
  await page.getByRole("button", { name: "Save changes" }).click();
  await expect(page.getByText("Someone else changed this course since you opened it.")).toBeVisible();

  await page.getByRole("button", { name: "Load the latest version" }).click();
  await expect(page.getByRole("textbox", { name: "Title" })).toHaveValue("Algebra I");
});

test("a student sees no way to create or edit courses", async ({ page }) => {
  await mockApi(page, {
    "/api/auth/refresh": session("STUDENT"),
    "/api/courses/mine": listPage([]),
    [`/api/courses/${COURSE_ID}`]: {
      status: 200,
      json: course({ status: "PUBLISHED", role: "STUDENT", can_manage: false }),
    },
  });
  await page.goto("/courses");
  await expect(page.getByRole("heading", { level: 1, name: "My Courses" })).toBeVisible();
  await expect(page.getByRole("link", { name: /New course|Create/ })).toHaveCount(0);

  await page.goto(`/courses/${COURSE_ID}`);
  await expect(page.getByRole("heading", { level: 1, name: "Algebra" })).toBeVisible();
  await expect(page.getByRole("link", { name: "Edit course" })).toHaveCount(0);
  await expect(page.getByRole("button", { name: /Publish|Archive|Preview/ })).toHaveCount(0);

  await page.goto("/courses/new");
  await expect(page.getByRole("heading", { level: 1, name: "You can't create courses" })).toBeVisible();
});

test("the course form fits a 320 px screen", async ({ page }) => {
  await mockApi(page, { "/api/auth/refresh": session("INSTRUCTOR") });
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("/courses/new");
  await expect(page.getByRole("textbox", { name: "Title" })).toBeVisible();
  expect(await horizontalOverflow(page)).toBeLessThanOrEqual(0);
});
