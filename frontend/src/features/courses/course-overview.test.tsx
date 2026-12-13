import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import { apiError, json, mockApi, type Handler } from "@/test/api-mock";
import { COURSE_ID, courseFixture, tokensFor } from "@/test/courses";

import { CourseOverview } from "./course-overview";
import { CourseWorkspace } from "./course-workspace";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let params: { courseId: string } = { courseId: COURSE_ID };
let pathname = `/courses/${COURSE_ID}`;
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useParams: () => params,
  usePathname: () => pathname,
  useSearchParams: () => searchParams,
}));

function setup(handler: Handler) {
  const api = mockApi({
    "/api/auth/refresh": () => json(200, tokensFor("STUDENT")),
    [`/api/courses/${params.courseId}`]: handler,
  });
  render(
    <SessionProvider>
      <CourseWorkspace>
        <CourseOverview />
      </CourseWorkspace>
    </SessionProvider>,
  );
  return { api, user: userEvent.setup() };
}

beforeEach(() => {
  params = { courseId: COURSE_ID };
  pathname = `/courses/${COURSE_ID}`;
  searchParams = new URLSearchParams();
  router.replace.mockReset();
  document.title = "";
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("course overview", () => {
  it("shows a student the course, its instructor and its sections", async () => {
    const { api } = setup(() => json(200, courseFixture()));

    expect(await screen.findByRole("heading", { level: 1, name: "Algebra" })).toBeInTheDocument();
    expect(screen.getByText("MATH 101 · Fall 2026")).toBeInTheDocument();
    // The status badge and the "Published" date label.
    expect(screen.getAllByText("Published")).toHaveLength(2);
    expect(screen.getByText("You're enrolled")).toBeInTheDocument();
    expect(screen.getByText(/Linear equations\.\s+Quadratics\./)).toHaveClass("whitespace-pre-line");
    expect(screen.getByText("Grace Hopper")).toBeInTheDocument();
    expect(screen.getByText("Dec 1, 2026")).toBeInTheDocument();
    expect(screen.queryByText("This course is a draft.")).not.toBeInTheDocument();

    const sections = screen.getByRole("region", { name: "Course sections" });
    for (const label of ["Modules", "Assignments", "Announcements", "People"]) {
      expect(within(sections).getByText(label)).toBeInTheDocument();
    }
    // Only built sections are links.
    expect(within(sections).getAllByRole("link").map((link) => link.textContent)).toEqual([
      "People",
    ]);
    expect(within(sections).getAllByText("Not available yet.")).toHaveLength(3);

    const tabs = screen.getByRole("navigation", { name: "Course sections" });
    expect(within(tabs).getByRole("link", { name: "Overview" })).toHaveAttribute("aria-current", "page");
    expect(within(tabs).getByRole("link", { name: "People" })).toHaveAttribute(
      "href",
      `/courses/${COURSE_ID}/people`,
    );
    expect(screen.getByRole("navigation", { name: "Breadcrumb" })).toHaveTextContent("My Courses");
    await waitFor(() => expect(document.title).toBe("Algebra · School"));
    const [, init] = api.callsTo(`/api/courses/${COURSE_ID}`)[0];
    expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer header.claims.signature");
  });

  it("tells an instructor that a draft is visible only to instructors", async () => {
    setup(() =>
      json(200, courseFixture({ status: "DRAFT", role: "INSTRUCTOR", can_manage: true, published_at: null })),
    );
    expect(await screen.findByText("This course is a draft.")).toBeInTheDocument();
    expect(screen.getByText("You teach this course")).toBeInTheDocument();
    expect(screen.getByText("Draft")).toBeInTheDocument();
  });

  it("marks an archived course as read-only history", async () => {
    setup(() =>
      json(200, courseFixture({ status: "ARCHIVED", archived_at: "2026-12-10T10:00:00Z" })),
    );
    expect(await screen.findByText("This course is archived.")).toBeInTheDocument();
    expect(screen.getAllByText("Archived")).toHaveLength(2);
    expect(screen.getByText("Dec 10, 2026")).toBeInTheDocument();
  });

  it("names an administrator who is not a member", async () => {
    setup(() => json(200, courseFixture({ role: null, can_manage: true })));
    expect(await screen.findByText("Viewing as an administrator")).toBeInTheDocument();
  });

  it("says when a course has no description", async () => {
    setup(() => json(200, courseFixture({ description: "", code: null, term: null })));
    expect(await screen.findByText("No description yet.")).toBeInTheDocument();
    expect(screen.queryByText("Code")).not.toBeInTheDocument();
  });

  it.each([
    [404, "not_found"],
    [400, "validation_error"],
  ])("shows one neutral state for a %s", async (status, code) => {
    setup(() => apiError(status, code));
    expect(
      await screen.findByRole("heading", { level: 1, name: "This course isn't available" }),
    ).toBeInTheDocument();
    expect(screen.getByText("It may not exist, or you may not be a member of it.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Go to My Courses" })).toHaveAttribute("href", "/courses");
    expect(screen.queryByRole("navigation", { name: "Course sections" })).not.toBeInTheDocument();
  });

  it("offers a retry when the course cannot be loaded", async () => {
    let failing = true;
    const { user } = setup(() =>
      failing ? apiError(503, "service_unavailable", "req-5") : json(200, courseFixture()),
    );
    expect(await screen.findByText("This is temporarily unavailable.")).toBeInTheDocument();
    failing = false;
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("heading", { level: 1, name: "Algebra" })).toBeInTheDocument();
  });

  it("reloads the course when it is shown again", async () => {
    // The router hides visited pages with <Activity> instead of unmounting them.
    let archived = false;
    mockApi({
      "/api/auth/refresh": () => json(200, tokensFor("STUDENT")),
      [`/api/courses/${COURSE_ID}`]: () =>
        json(200, archived ? courseFixture({ status: "ARCHIVED", archived_at: "2026-12-10T10:00:00Z" }) : courseFixture()),
    });
    const view = (mode: "visible" | "hidden") => (
      <SessionProvider>
        <Activity mode={mode}>
          <CourseWorkspace>
            <CourseOverview />
          </CourseWorkspace>
        </Activity>
      </SessionProvider>
    );
    const { rerender } = render(view("visible"));
    await screen.findByRole("heading", { level: 1, name: "Algebra" });

    rerender(view("hidden"));
    archived = true;
    rerender(view("visible"));

    expect(await screen.findByText("This course is archived.")).toBeInTheDocument();
  });

  it("announces that the course is loading", async () => {
    setup(() => new Promise<Response>(() => {}));
    expect(await screen.findByRole("status")).toHaveTextContent("Loading the course…");
  });
});
