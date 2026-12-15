import { expect, test, type Page, type Route } from "@playwright/test";

/**
 * Smoke tests for signup, email links and provider sign-in, with the API mocked
 * at the network layer (CORS preflights included). No real provider is used:
 * the mocked start endpoint returns a URL that comes straight back to the
 * callback page, as the API's redirect would.
 */

const user = {
  id: "0190b6a4-0000-7000-8000-000000000001",
  email: "ada@example.com",
  display_name: "Ada",
  role: "STUDENT",
  email_verified: true,
};

function cors(route: Route) {
  const origin = route.request().headers()["origin"] ?? "*";
  return {
    "Access-Control-Allow-Origin": origin,
    "Access-Control-Allow-Credentials": "true",
    "Access-Control-Allow-Headers": "content-type, x-csrf-protection, authorization",
    "Access-Control-Allow-Methods": "GET, POST, PATCH, DELETE, OPTIONS",
  };
}

type Reply = { status: number; json?: unknown };

async function mockApi(page: Page, replies: Record<string, Reply | (() => Reply)>) {
  const seen: { path: string; body: string | null }[] = [];
  await page.route("**/api/**", async (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") {
      return route.fulfill({ status: 204, headers: cors(route) });
    }
    const path = new URL(request.url()).pathname;
    seen.push({ path, body: request.postData() });
    const configured = replies[path];
    const reply = (typeof configured === "function" ? configured() : configured) ?? {
      status: 401,
      json: { error: { code: "unauthorized", message: "authentication required" } },
    };
    return route.fulfill({ status: reply.status, headers: cors(route), json: reply.json });
  });
  return seen;
}

test("signup ends on the check-your-email panel", async ({ page }) => {
  const seen = await mockApi(page, {
    "/api/auth/signup": { status: 202, json: { status: "verification_pending" } },
  });
  await page.goto("/signup");
  await page.getByLabel("Name").fill("Ada Lovelace");
  await page.getByLabel("Email address").fill("ada@example.com");
  await page.getByLabel("Password", { exact: true }).fill("correct horse battery");
  await page.getByRole("button", { name: "Create account" }).click();

  await expect(page.getByText("Check your email")).toBeVisible();
  const signup = seen.find((call) => call.path === "/api/auth/signup");
  expect(JSON.parse(signup?.body ?? "{}")).toMatchObject({ display_name: "Ada Lovelace" });
});

test("a verification link is redeemed and its token leaves the address bar", async ({ page }) => {
  const token = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_abcde";
  const seen = await mockApi(page, { "/api/auth/verify-email": { status: 204 } });
  await page.goto(`/verify-email#token=${token}`);

  await expect(page.getByText("Your email address is confirmed.")).toBeVisible();
  expect(page.url()).not.toContain(token);
  expect(seen.filter((call) => call.path === "/api/auth/verify-email")).toHaveLength(1);
});

test("provider sign-in returns through the callback to My Courses", async ({
  page,
  baseURL,
}) => {
  // No session until the provider round trip has set the refresh cookie.
  let started = false;
  const seen = await mockApi(page, {
    "/api/auth/oauth/google/start": () => {
      started = true;
      return {
        status: 200,
        json: { authorization_url: `${baseURL}/auth/callback?result=signed_in` },
      };
    },
    "/api/auth/refresh": () =>
      started
        ? {
            status: 200,
            json: { access_token: "a.b.c", token_type: "Bearer", expires_in: 900, user },
          }
        : { status: 401, json: { error: { code: "unauthorized", message: "x" } } },
    "/api/courses/mine": { status: 200, json: { items: [], next_cursor: null } },
  });
  await page.goto("/login");
  await page.getByRole("button", { name: "Continue with Google" }).click();

  await expect(page).toHaveURL(/\/courses$/);
  await expect(page.getByRole("heading", { level: 1, name: "My Courses" })).toBeVisible();
  const start = seen.find((call) => call.path === "/api/auth/oauth/google/start");
  expect(JSON.parse(start?.body ?? "{}")).toEqual({ intent: "signin" });
  const stored = await page.evaluate(() => JSON.stringify(window.localStorage));
  expect(stored).not.toContain("a.b.c");
});

test("an email conflict is explained without signing in", async ({ page }) => {
  await mockApi(page, {});
  await page.goto("/auth/callback?result=conflict");
  await expect(
    page.getByRole("alert").filter({ hasText: "An account already uses this email address." }),
  ).toBeVisible();
  await expect(page.getByRole("link", { name: "Back to sign in" })).toBeVisible();
});

test("the signup page fits a 320 px screen", async ({ page }) => {
  await mockApi(page, {});
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("/signup");
  await expect(page.getByRole("button", { name: "Create account" })).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(overflow).toBeLessThanOrEqual(0);
});
