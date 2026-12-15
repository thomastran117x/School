import { expect, test, type Page, type Route } from "@playwright/test";

/**
 * Smoke tests for the login page with the API mocked at the network layer.
 *
 * The browser calls the API origin directly with credentials, so mocked
 * responses carry the CORS headers the real API sends, and preflight requests
 * are answered too.
 */

const user = {
  id: "0190b6a4-0000-7000-8000-000000000001",
  email: "ada@example.com",
  display_name: "Ada",
  role: "STUDENT",
  email_verified: false,
};

function cors(route: Route) {
  const origin = route.request().headers()["origin"] ?? "*";
  return {
    "Access-Control-Allow-Origin": origin,
    "Access-Control-Allow-Credentials": "true",
    "Access-Control-Allow-Headers": "content-type, x-csrf-protection, authorization",
    "Access-Control-Allow-Methods": "POST, OPTIONS",
  };
}

async function mockApi(page: Page, login: { status: number; body: unknown }) {
  await page.route("**/api/auth/**", async (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") {
      return route.fulfill({ status: 204, headers: cors(route) });
    }
    const path = new URL(request.url()).pathname;
    if (path === "/api/auth/refresh") {
      return route.fulfill({
        status: 401,
        headers: cors(route),
        json: { error: { code: "unauthorized", message: "authentication required" } },
      });
    }
    if (path === "/api/auth/login") {
      return route.fulfill({ status: login.status, headers: cors(route), json: login.body });
    }
    return route.fulfill({ status: 404, headers: cors(route) });
  });
  // The page a successful sign-in lands on.
  await page.route("**/api/courses/**", (route) =>
    route.request().method() === "OPTIONS"
      ? route.fulfill({ status: 204, headers: cors(route) })
      : route.fulfill({ status: 200, headers: cors(route), json: { items: [], next_cursor: null } }),
  );
}

async function fillAndSubmit(page: Page, password: string) {
  await page.getByLabel("Email address").fill("ada@example.com");
  await page.getByLabel("Password", { exact: true }).fill(password);
  await page.getByRole("button", { name: "Sign in" }).click();
}

test("a successful local login lands on My Courses", async ({ page }) => {
  await mockApi(page, {
    status: 200,
    body: { access_token: "a.b.c", token_type: "Bearer", expires_in: 900, user },
  });
  await page.goto("/login");
  await expect(page.getByRole("heading", { level: 1, name: "Sign in" })).toBeVisible();

  await fillAndSubmit(page, "correct horse battery");

  await expect(page).toHaveURL(/\/courses$/);
  await expect(page.getByRole("heading", { level: 1, name: "My Courses" })).toBeVisible();
  const stored = await page.evaluate(() => ({
    local: JSON.stringify(window.localStorage),
    session: JSON.stringify(window.sessionStorage),
  }));
  expect(stored.local).not.toContain("a.b.c");
  expect(stored.session).not.toContain("a.b.c");
});

test("a rejected login shows a generic inline error and stays put", async ({ page }) => {
  await mockApi(page, {
    status: 401,
    body: {
      error: { code: "invalid_credentials", message: "invalid email or password" },
    },
  });
  await page.goto("/login");

  await fillAndSubmit(page, "wrong password");

  // Next.js also renders an (empty) route-announcer alert, so match by text.
  await expect(
    page.getByRole("alert").filter({ hasText: "Email or password is incorrect." }),
  ).toBeVisible();
  await expect(page).toHaveURL(/\/login$/);
  await expect(page.getByLabel("Password", { exact: true })).toHaveValue("");
});

test("the login page fits a 320 px wide screen", async ({ page }) => {
  await mockApi(page, { status: 401, body: {} });
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("/login");

  await expect(page.getByRole("button", { name: "Sign in" })).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(overflow).toBeLessThanOrEqual(0);
});
