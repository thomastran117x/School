import { expect, test } from "@playwright/test";

import { failure, horizontalOverflow, mockApi, page as listPage, session } from "./support/api";

/** The signed-in shell and My Courses, with the API mocked at the network layer. */

const algebra = {
  id: "0190b6a4-0000-7000-8000-00000000c001",
  title: "Algebra",
  code: "MATH 101",
  term: "Fall 2026",
  status: "PUBLISHED",
  role: "STUDENT",
  joined_at: "2026-12-01T10:00:00Z",
};

const physics = {
  ...algebra,
  id: "0190b6a4-0000-7000-8000-00000000c002",
  title: "Physics",
  code: "PHYS 110",
  status: "DRAFT",
  role: "INSTRUCTOR",
};

test("a visitor opening the home page is sent to sign in", async ({ page }) => {
  await mockApi(page, { "/api/auth/refresh": failure(401, "unauthorized") });
  await page.goto("/");
  await expect(page).toHaveURL(/\/login$/);
  await expect(page.getByRole("heading", { level: 1, name: "Sign in" })).toBeVisible();
});

test("a student lands on My Courses and sees the courses they take", async ({ page }) => {
  await mockApi(page, {
    "/api/auth/refresh": session("STUDENT"),
    "/api/courses/mine": (_request, url) =>
      listPage(url.searchParams.get("role") === "STUDENT" ? [algebra] : []),
  });
  await page.goto("/");

  await expect(page).toHaveURL(/\/courses$/);
  await expect(page.getByRole("heading", { level: 1, name: "My Courses" })).toBeVisible();
  const enrolled = page.getByRole("region", { name: "Enrolled" });
  await expect(enrolled.getByRole("link", { name: /Algebra/ })).toHaveAttribute(
    "href",
    `/courses/${algebra.id}`,
  );
  await expect(page.getByRole("region", { name: "Teaching" })).toHaveCount(0);
  const nav = page.getByRole("navigation", { name: "Main" });
  await expect(nav.getByRole("link", { name: "My Courses" })).toHaveAttribute("aria-current", "page");
  await expect(nav.getByRole("link", { name: "Administration" })).toHaveCount(0);
});

test("an instructor sees the drafts they teach", async ({ page }) => {
  await mockApi(page, {
    "/api/auth/refresh": session("INSTRUCTOR"),
    "/api/courses/mine": (_request, url) =>
      listPage(url.searchParams.get("role") === "INSTRUCTOR" ? [physics] : []),
  });
  await page.goto("/courses");

  const teaching = page.getByRole("region", { name: "Teaching" });
  await expect(teaching.getByRole("link", { name: /Physics/ })).toContainText("Draft");
  await expect(page.getByRole("region", { name: "Enrolled" })).toHaveCount(0);
});

test("signing out from the account menu returns to sign in", async ({ page }) => {
  let signedOut = false;
  const seen = await mockApi(page, {
    "/api/auth/refresh": () => (signedOut ? failure(401, "unauthorized") : session("ADMIN")),
    "/api/auth/logout": () => {
      signedOut = true;
      return { status: 204 };
    },
    "/api/courses/mine": listPage([]),
  });
  await page.goto("/courses");
  await expect(
    page.getByRole("navigation", { name: "Main" }).getByRole("link", { name: "Administration" }),
  ).toBeVisible();

  await page.getByRole("button", { name: /Ada Lovelace, account/ }).click();
  await page.getByRole("button", { name: "Sign out" }).click();

  await expect(page).toHaveURL(/\/login\?reason=signed-out$/);
  await expect(page.getByText("You have signed out.")).toBeVisible();
  expect(seen.some((call) => call.path === "/api/auth/logout")).toBe(true);
});

test("My Courses and its menu fit a 320 px screen", async ({ page }) => {
  await mockApi(page, {
    "/api/auth/refresh": session("STUDENT"),
    "/api/courses/mine": (_request, url) =>
      listPage(url.searchParams.get("role") === "STUDENT" ? [algebra] : []),
  });
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("/courses");
  await expect(page.getByRole("link", { name: /Algebra/ })).toBeVisible();
  expect(await horizontalOverflow(page)).toBeLessThanOrEqual(0);

  const toggle = page.getByRole("button", { name: "Menu" });
  await toggle.click();
  await expect(page.getByRole("link", { name: "Account settings" })).toBeVisible();
  expect(await horizontalOverflow(page)).toBeLessThanOrEqual(0);
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Menu" })).toBeFocused();
});
