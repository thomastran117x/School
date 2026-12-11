import { expect, test, type Page, type Route } from "@playwright/test";

/** Account settings with the API mocked at the network layer. */

const profile = {
  id: "0190b6a4-0000-7000-8000-000000000001",
  email: "ada@example.com",
  display_name: "Ada",
  role: "STUDENT",
  email_verified: true,
  created_at: "2026-12-01T10:00:00+00:00",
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

async function mockAccountApi(page: Page) {
  let deleted = false;
  await page.route("**/api/**", async (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") {
      return route.fulfill({ status: 204, headers: cors(route) });
    }
    const path = new URL(request.url()).pathname;
    const reply = (status: number, json?: unknown) =>
      route.fulfill({ status, headers: cors(route), json });
    if (path === "/api/auth/refresh") {
      return deleted
        ? reply(401, { error: { code: "unauthorized", message: "x" } })
        : reply(200, {
            access_token: "a.b.c",
            token_type: "Bearer",
            expires_in: 900,
            user: { ...profile, email_verified: true },
          });
    }
    if (path === "/api/users/me" && request.method() === "GET") return reply(200, profile);
    if (path === "/api/users/me/sign-in-methods") {
      return reply(200, { password: true, identities: [] });
    }
    if (path === "/api/auth/reauthenticate") return reply(204);
    if (path === "/api/users/me" && request.method() === "DELETE") {
      deleted = true;
      return reply(204);
    }
    return reply(404, { error: { code: "not_found", message: "x" } });
  });
}

test("the owner deletes their account and ends up signed out", async ({ page }) => {
  await mockAccountApi(page);
  await page.goto("/account");
  await expect(page.getByRole("heading", { name: "Delete account" })).toBeVisible();

  await page.getByRole("button", { name: "Delete account…" }).click();
  const dialog = page.getByRole("dialog");
  await dialog.getByLabel("Current password").fill("correct horse battery");
  await dialog.getByRole("button", { name: "Confirm" }).click();
  await dialog.getByRole("checkbox").check();
  await dialog.getByRole("button", { name: "Delete my account" }).click();

  await expect(page).toHaveURL(/\/login\?reason=account-deleted$/);
  await expect(page.getByText("Your account has been deleted.")).toBeVisible();
});

test("the account page fits a 320 px screen", async ({ page }) => {
  await mockAccountApi(page);
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("/account");
  await expect(page.getByRole("heading", { name: "Sign-in methods" })).toBeVisible();
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
  expect(overflow).toBeLessThanOrEqual(0);
});
