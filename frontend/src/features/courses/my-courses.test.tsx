import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import type { Role, TokenResponse } from "@/lib/auth/types";
import type { MyCourse, Page } from "@/lib/courses/api";
import { apiError, json, mockApi } from "@/test/api-mock";

import { MyCourses } from "./my-courses";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };

vi.mock("next/navigation", () => ({
  useRouter: () => router,
}));

function tokens(role: Role): TokenResponse {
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

function course(id: string, overrides: Partial<MyCourse> = {}): MyCourse {
  return {
    id: `0190b6a4-0000-7000-8000-00000000c${id.padStart(3, "0")}`,
    title: `Course ${id}`,
    code: null,
    term: null,
    status: "PUBLISHED",
    role: "STUDENT",
    joined_at: "2026-12-01T10:00:00Z",
    ...overrides,
  };
}

const page = (items: MyCourse[], next_cursor: string | null = null): Page<MyCourse> => ({
  items,
  next_cursor,
});

function setup(role: Role, respond: (url: URL) => Promise<Response>) {
  const api = mockApi({ "/api/auth/refresh": () => json(200, tokens(role)) });
  // `mockApi` routes by path only; the role filter lives in the query string.
  const routed = api.fetchMock.getMockImplementation()!;
  api.fetchMock.mockImplementation((input, init) => {
    const url = new URL(String(input));
    if (url.pathname === "/api/courses/mine") return respond(url);
    return routed(input, init);
  });
  render(
    <SessionProvider>
      <MyCourses />
    </SessionProvider>,
  );
  return { api, user: userEvent.setup() };
}

const minePaths = (api: ReturnType<typeof setup>["api"]) =>
  api.fetchMock.mock.calls
    .map(([input]) => new URL(String(input)))
    .filter((url) => url.pathname === "/api/courses/mine")
    .map((url) => url.search);

beforeEach(() => {
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("My Courses", () => {
  it("lists a student's courses with code, term and status", async () => {
    const { api } = setup("STUDENT", (url) =>
      url.searchParams.get("role") === "STUDENT"
        ? json(200, page([
            course("1", { title: "Algebra", code: "MATH 101", term: "Fall 2026" }),
            course("2", { title: "History", status: "ARCHIVED" }),
          ]))
        : json(200, page([])),
    );

    const section = await screen.findByRole("region", { name: "Enrolled" });
    const links = within(section).getAllByRole("link");
    expect(links[0]).toHaveAccessibleName("Algebra MATH 101 · Fall 2026");
    expect(links[0]).toHaveAttribute("href", "/courses/0190b6a4-0000-7000-8000-00000000c001");
    expect(links[1]).toHaveAccessibleName("History Archived");
    expect(screen.queryByRole("region", { name: "Teaching" })).not.toBeInTheDocument();
    expect(minePaths(api).sort()).toEqual(["?role=INSTRUCTOR", "?role=STUDENT"]);
    expect(screen.getByRole("heading", { level: 1, name: "My Courses" })).toBeInTheDocument();
  });

  it("shows a student who has no courses how to join one", async () => {
    setup("STUDENT", () => json(200, page([])));
    expect(await screen.findByText("You haven't joined any courses yet.")).toBeInTheDocument();
    expect(screen.getByText(/Ask your instructor for a join code/)).toBeInTheDocument();
    const joins = screen.getAllByRole("link", { name: "Join a course" });
    expect(joins).toHaveLength(2);
    for (const link of joins) expect(link).toHaveAttribute("href", "/courses/join");
    expect(screen.queryByRole("region", { name: "Teaching" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: /Create/ })).not.toBeInTheDocument();
  });

  it("shows an instructor an empty Teaching section and how to create a course", async () => {
    setup("INSTRUCTOR", () => json(200, page([])));
    const teaching = await screen.findByRole("region", { name: "Teaching" });
    expect(within(teaching).getByText("You aren't teaching any courses yet.")).toBeInTheDocument();
    expect(within(teaching).getByRole("link", { name: "Create a course" })).toHaveAttribute(
      "href",
      "/courses/new",
    );
    expect(screen.getByRole("link", { name: "Create course" })).toHaveAttribute("href", "/courses/new");
    expect(screen.getByRole("region", { name: "Enrolled" })).toBeInTheDocument();
  });

  it("lists taught drafts first and hides an empty Enrolled section", async () => {
    setup("INSTRUCTOR", (url) =>
      url.searchParams.get("role") === "INSTRUCTOR"
        ? json(200, page([course("3", { title: "Physics", status: "DRAFT", role: "INSTRUCTOR" })]))
        : json(200, page([])),
    );
    const teaching = await screen.findByRole("region", { name: "Teaching" });
    expect(within(teaching).getByRole("link")).toHaveAccessibleName("Physics Draft");
    expect(screen.queryByRole("region", { name: "Enrolled" })).not.toBeInTheDocument();
  });

  it("shows a course someone teaches without holding the global role", async () => {
    // The global role was revoked, but they still teach this course.
    setup("STUDENT", (url) =>
      url.searchParams.get("role") === "INSTRUCTOR"
        ? json(200, page([course("4", { title: "Chemistry", role: "INSTRUCTOR" })]))
        : json(200, page([])),
    );
    const teaching = await screen.findByRole("region", { name: "Teaching" });
    expect(within(teaching).getByRole("link")).toHaveAccessibleName("Chemistry");
  });

  it("loads more courses with the cursor and never repeats one", async () => {
    const { api, user } = setup("STUDENT", (url) => {
      if (url.searchParams.get("role") !== "STUDENT") return json(200, page([]));
      return url.searchParams.get("cursor") === "next-1"
        ? json(200, page([course("2"), course("3")]))
        : json(200, page([course("1"), course("2")], "next-1"));
    });

    const section = await screen.findByRole("region", { name: "Enrolled" });
    await user.click(within(section).getByRole("button", { name: "Show more" }));

    expect(await within(section).findByText("Course 3")).toBeInTheDocument();
    expect(within(section).getAllByRole("link")).toHaveLength(3);
    expect(within(section).queryByRole("button", { name: "Show more" })).not.toBeInTheDocument();
    expect(minePaths(api)).toContain("?role=STUDENT&cursor=next-1");
  });

  it("keeps the list when loading more fails", async () => {
    const { user } = setup("STUDENT", (url) => {
      if (url.searchParams.get("role") !== "STUDENT") return json(200, page([]));
      return url.searchParams.get("cursor")
        ? apiError(500, "internal_error", "req-7")
        : json(200, page([course("1")], "next-1"));
    });
    const section = await screen.findByRole("region", { name: "Enrolled" });
    await user.click(within(section).getByRole("button", { name: "Show more" }));
    expect(await within(section).findByText("Something went wrong on our side.")).toBeInTheDocument();
    expect(within(section).getByText("Course 1")).toBeInTheDocument();
    expect(within(section).getByRole("button", { name: "Show more" })).toBeEnabled();
  });

  it("offers a retry when the courses cannot be loaded", async () => {
    let failing = true;
    const { user } = setup("STUDENT", (url) => {
      if (failing) return apiError(503, "service_unavailable", "req-1");
      return json(200, page(url.searchParams.get("role") === "STUDENT" ? [course("1")] : []));
    });

    expect(await screen.findByText("This is temporarily unavailable.")).toBeInTheDocument();
    expect(screen.getByText("req-1")).toBeInTheDocument();
    failing = false;
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Course 1")).toBeInTheDocument();
  });

  it("reloads when the page is shown again, as after joining a course", async () => {
    // The router hides visited pages with <Activity> instead of unmounting them.
    let joined = false;
    const api = mockApi({ "/api/auth/refresh": () => json(200, tokens("STUDENT")) });
    const routed = api.fetchMock.getMockImplementation()!;
    api.fetchMock.mockImplementation((input, init) => {
      const url = new URL(String(input));
      if (url.pathname !== "/api/courses/mine") return routed(input, init);
      return json(
        200,
        page(joined && url.searchParams.get("role") === "STUDENT" ? [course("1", { title: "Algebra" })] : []),
      );
    });
    const view = (mode: "visible" | "hidden") => (
      <SessionProvider>
        <Activity mode={mode}>
          <MyCourses />
        </Activity>
      </SessionProvider>
    );
    const { rerender } = render(view("visible"));
    expect(await screen.findByText("You haven't joined any courses yet.")).toBeInTheDocument();

    rerender(view("hidden"));
    joined = true;
    rerender(view("visible"));

    expect(await screen.findByRole("link", { name: "Algebra" })).toBeInTheDocument();
  });

  it("announces that the courses are loading", async () => {
    setup("STUDENT", () => new Promise<Response>(() => {}));
    expect(await screen.findByRole("status")).toHaveTextContent("Loading your courses…");
  });
});
