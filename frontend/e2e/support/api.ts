import type { Page, Request, Route } from "@playwright/test";

/**
 * Mocks the Rust API at the network layer for course journeys.
 *
 * The browser calls the API origin directly with credentials, so replies carry
 * the CORS headers the real API sends and preflights are answered. Routes are
 * keyed `"METHOD /path"` (or `"/path"` for any method); unknown routes get the
 * API's `404 not_found`, so a test fails loudly on a request it did not plan.
 */

export type Role = "STUDENT" | "INSTRUCTOR" | "ADMIN";

/** A mocked response. */
export interface Reply {
  status: number;
  json?: unknown;
}

/** Answers one request; `url` carries the query string. */
export type Responder = (request: Request, url: URL) => Reply | Promise<Reply>;

/** The signed-in user the mocked refresh returns. */
export function userFor(role: Role) {
  return {
    id: "0190b6a4-0000-7000-8000-000000000001",
    email: "ada@example.com",
    display_name: "Ada Lovelace",
    role,
    email_verified: true,
  };
}

/** A successful refresh for `role`. */
export function session(role: Role): Reply {
  return {
    status: 200,
    json: { access_token: "a.b.c", token_type: "Bearer", expires_in: 900, user: userFor(role) },
  };
}

/** The API's error envelope. */
export function failure(status: number, code: string): Reply {
  return { status, json: { error: { code, message: "x", request_id: "req-e2e" } } };
}

/** A page of a cursor-paginated list. */
export function page<T>(items: T[], next_cursor: string | null = null): Reply {
  return { status: 200, json: { items, next_cursor } };
}

function cors(route: Route) {
  const origin = route.request().headers()["origin"] ?? "*";
  return {
    "Access-Control-Allow-Origin": origin,
    "Access-Control-Allow-Credentials": "true",
    "Access-Control-Allow-Headers": "content-type, x-csrf-protection, authorization",
    "Access-Control-Allow-Methods": "GET, POST, PATCH, DELETE, OPTIONS",
  };
}

/** Routes every `/api/**` request to `routes`; returns the requests seen. */
export async function mockApi(page: Page, routes: Record<string, Responder | Reply>) {
  const seen: { method: string; path: string; search: string; body: unknown }[] = [];
  await page.route("**/api/**", async (route) => {
    const request = route.request();
    if (request.method() === "OPTIONS") {
      return route.fulfill({ status: 204, headers: cors(route) });
    }
    const url = new URL(request.url());
    const raw = request.postData();
    seen.push({
      method: request.method(),
      path: url.pathname,
      search: url.search,
      body: raw ? JSON.parse(raw) : null,
    });
    const configured = routes[`${request.method()} ${url.pathname}`] ?? routes[url.pathname];
    const reply =
      configured === undefined
        ? failure(404, "not_found")
        : typeof configured === "function"
          ? await configured(request, url)
          : configured;
    return route.fulfill({
      status: reply.status,
      headers: cors(route),
      ...(reply.json === undefined ? {} : { json: reply.json }),
    });
  });
  return seen;
}

/** Fails when the page scrolls sideways, e.g. at 320 px. */
export async function horizontalOverflow(page: Page): Promise<number> {
  return page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  );
}
