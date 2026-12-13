import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import type { Course } from "@/lib/courses/api";
import { apiError, json, mockApi, type Handler } from "@/test/api-mock";
import { COURSE_ID, courseFixture, tokensFor } from "@/test/courses";

import { CourseOverview } from "./course-overview";
import { CourseWorkspace } from "./course-workspace";
import { EditCourse, updateRequest } from "./edit-course";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let pathname = `/courses/${COURSE_ID}`;
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useParams: () => ({ courseId: COURSE_ID }),
  usePathname: () => pathname,
  useSearchParams: () => searchParams,
}));

const BASE = `/api/courses/${COURSE_ID}`;

const managed = (overrides: Partial<Course> = {}) =>
  courseFixture({ role: "INSTRUCTOR", can_manage: true, ...overrides });

function setup(page: ReactNode, handlers: Record<string, Handler>) {
  const api = mockApi({ "/api/auth/refresh": () => json(200, tokensFor("INSTRUCTOR")), ...handlers });
  render(
    <SessionProvider>
      <CourseWorkspace>{page}</CourseWorkspace>
    </SessionProvider>,
  );
  return { api, user: userEvent.setup() };
}

beforeEach(() => {
  pathname = `/courses/${COURSE_ID}`;
  searchParams = new URLSearchParams();
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("editing a course", () => {
  beforeEach(() => {
    pathname = `/courses/${COURSE_ID}/edit`;
  });

  it("sends only what changed with the version, and shows the saved course", async () => {
    let course = managed();
    const { api, user } = setup(<EditCourse />, {
      [BASE]: (init) => {
        if (init.method === "PATCH") {
          course = { ...course, title: "Linear algebra", term: null, version: course.version + 1 };
        }
        return json(200, course);
      },
    });

    const title = await screen.findByRole("textbox", { name: "Title" });
    expect(title).toHaveValue("Algebra");
    await user.clear(title);
    await user.type(title, " Linear algebra ");
    await user.clear(screen.getByLabelText("Term (optional)"));
    await user.click(screen.getByRole("button", { name: "Save changes" }));

    expect(await screen.findByText("Changes saved.")).toBeInTheDocument();
    const patch = api.callsTo(BASE).find(([, init]) => init?.method === "PATCH");
    expect(JSON.parse(String(patch?.[1]?.body))).toEqual({
      version: 3,
      title: "Linear algebra",
      term: null,
    });
    expect(screen.getByRole("heading", { level: 1, name: "Linear algebra" })).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Title" })).toHaveValue("Linear algebra");
  });

  it("does not send an edit that changes nothing", async () => {
    const { api, user } = setup(<EditCourse />, { [BASE]: () => json(200, managed()) });
    await screen.findByRole("textbox", { name: "Title" });
    await user.click(screen.getByRole("button", { name: "Save changes" }));
    expect(await screen.findByText("There are no changes to save.")).toBeInTheDocument();
    expect(api.callsTo(BASE).filter(([, init]) => init?.method === "PATCH")).toHaveLength(0);
  });

  it("explains a concurrent change and loads the latest version", async () => {
    let gets = 0;
    const { user } = setup(<EditCourse />, {
      [BASE]: (init) => {
        if (init.method === "PATCH") return apiError(409, "stale_version");
        gets += 1;
        return json(200, gets === 1 ? managed() : managed({ title: "Renamed elsewhere", version: 4 }));
      },
    });
    const title = await screen.findByRole("textbox", { name: "Title" });
    await user.type(title, " II");
    await user.click(screen.getByRole("button", { name: "Save changes" }));

    expect(
      await screen.findByText("Someone else changed this course since you opened it."),
    ).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Load the latest version" }));

    await waitFor(() =>
      expect(screen.getByRole("textbox", { name: "Title" })).toHaveValue("Renamed elsewhere"),
    );
    expect(
      screen.queryByText("Someone else changed this course since you opened it."),
    ).not.toBeInTheDocument();
  });

  it("shows a duplicate code on the code field", async () => {
    const { user } = setup(<EditCourse />, {
      [BASE]: (init) =>
        init.method === "PATCH" ? apiError(409, "duplicate_course_code") : json(200, managed()),
    });
    const code = await screen.findByLabelText("Course code (optional)");
    await user.clear(code);
    await user.type(code, "MATH 102");
    await user.click(screen.getByRole("button", { name: "Save changes" }));
    expect(
      await screen.findByText("You already have a course with this code in this term."),
    ).toBeInTheDocument();
  });

  it("shows an archived course read-only", async () => {
    setup(<EditCourse />, {
      [BASE]: () => json(200, managed({ status: "ARCHIVED", archived_at: "2026-12-10T10:00:00Z" })),
    });
    expect(
      await screen.findByText("This course is archived, so it can't be edited."),
    ).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Title" })).toBeDisabled();
    expect(screen.queryByRole("button", { name: "Save changes" })).not.toBeInTheDocument();
  });

  it("tells a student that only instructors can edit", async () => {
    setup(<EditCourse />, { [BASE]: () => json(200, courseFixture()) });
    expect(await screen.findByText("Only the course's instructors can edit it.")).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Title" })).not.toBeInTheDocument();
  });
});

describe("updateRequest", () => {
  it("returns null when nothing changed and trims single-line fields", () => {
    const course = managed();
    expect(
      updateRequest(course, {
        title: " Algebra ",
        code: "MATH 101",
        term: "Fall 2026",
        description: course.description,
      }),
    ).toBeNull();
    expect(
      updateRequest(course, { title: "Algebra", code: " ", term: "Fall 2026", description: "x" }),
    ).toEqual({ version: 3, code: null, description: "x" });
  });
});

describe("status actions", () => {
  it("publishes a draft after confirmation", async () => {
    const { api, user } = setup(<CourseOverview />, {
      [BASE]: () => json(200, managed({ status: "DRAFT", published_at: null })),
      [`${BASE}/publish`]: () => json(200, managed()),
    });
    await user.click(await screen.findByRole("button", { name: "Publish course" }));

    const dialog = screen.getByRole("dialog", { name: "Publish this course?" });
    expect(within(dialog).getByRole("button", { name: "Cancel" })).toHaveFocus();
    await user.click(within(dialog).getByRole("button", { name: "Publish" }));

    expect(await screen.findByText("The course is published.")).toBeInTheDocument();
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.queryByText("This course is a draft.")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Archive course" })).toBeInTheDocument();
    expect(api.callsTo(`${BASE}/publish`)).toHaveLength(1);
  });

  it("asks before archiving and does nothing when cancelled", async () => {
    const { api, user } = setup(<CourseOverview />, {
      [BASE]: () => json(200, managed()),
      [`${BASE}/archive`]: () =>
        json(200, managed({ status: "ARCHIVED", archived_at: "2026-12-10T10:00:00Z" })),
    });
    await user.click(await screen.findByRole("button", { name: "Archive course" }));
    const dialog = screen.getByRole("dialog", { name: "Archive this course?" });
    expect(dialog).toHaveTextContent("Its join code is removed and no one new can join.");
    await user.click(within(dialog).getByRole("button", { name: "Cancel" }));
    expect(api.callsTo(`${BASE}/archive`)).toHaveLength(0);

    await user.click(screen.getByRole("button", { name: "Archive course" }));
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Archive course" }),
    );
    expect(await screen.findByText("The course is archived.")).toBeInTheDocument();
    expect(screen.getByText("This course is archived.")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Restore course" })).toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Edit course" })).not.toBeInTheDocument();
  });

  it("restores an archived course", async () => {
    const { user } = setup(<CourseOverview />, {
      [BASE]: () => json(200, managed({ status: "ARCHIVED", archived_at: "2026-12-10T10:00:00Z" })),
      [`${BASE}/publish`]: () => json(200, managed()),
    });
    await user.click(await screen.findByRole("button", { name: "Restore course" }));
    const dialog = screen.getByRole("dialog", { name: "Restore this course?" });
    expect(dialog).toHaveTextContent("The old join code isn't restored");
    await user.click(within(dialog).getByRole("button", { name: "Restore" }));
    expect(await screen.findByText("The course is restored and published.")).toBeInTheDocument();
  });

  it("reloads when the course had already changed", async () => {
    let gets = 0;
    const { user } = setup(<CourseOverview />, {
      [BASE]: () => {
        gets += 1;
        return json(200, gets === 1 ? managed({ status: "DRAFT", published_at: null }) : managed());
      },
      [`${BASE}/publish`]: () => apiError(409, "invalid_transition"),
    });
    await user.click(await screen.findByRole("button", { name: "Publish course" }));
    await user.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Publish" }));

    expect(
      await screen.findByText("The course had already changed. It now shows its latest state."),
    ).toBeInTheDocument();
    expect(gets).toBe(2);
    expect(screen.getAllByText("Published").length).toBeGreaterThan(0);
  });

  it("keeps the dialog open with the reason when an action fails", async () => {
    const { user } = setup(<CourseOverview />, {
      [BASE]: () => json(200, managed()),
      [`${BASE}/archive`]: () => apiError(503, "service_unavailable", "req-3"),
    });
    await user.click(await screen.findByRole("button", { name: "Archive course" }));
    const dialog = screen.getByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Archive course" }));
    expect(await within(dialog).findByText("This is temporarily unavailable.")).toBeInTheDocument();
    expect(within(dialog).getByRole("button", { name: "Archive course" })).toBeEnabled();
  });

  it("shows no management controls to a student", async () => {
    setup(<CourseOverview />, { [BASE]: () => json(200, courseFixture()) });
    await screen.findByRole("heading", { level: 1, name: "Algebra" });
    for (const name of ["Archive course", "Publish course", "Preview as student"]) {
      expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
    }
    expect(screen.queryByRole("link", { name: "Edit course" })).not.toBeInTheDocument();
  });
});

describe("preview", () => {
  it("hides instructor controls until the preview ends", async () => {
    const { user } = setup(<CourseOverview />, {
      [BASE]: () => json(200, managed({ status: "DRAFT", published_at: null })),
    });
    expect(await screen.findByText("This course is a draft.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Edit course" })).toHaveAttribute(
      "href",
      `/courses/${COURSE_ID}/edit`,
    );

    await user.click(screen.getByRole("button", { name: "Preview as student" }));
    expect(
      screen.getByText("You're previewing this course as a student would see it."),
    ).toBeInTheDocument();
    expect(screen.getByText("Previewing as a student")).toBeInTheDocument();
    expect(screen.queryByText("This course is a draft.")).not.toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Publish course" })).not.toBeInTheDocument();
    expect(screen.queryByRole("link", { name: "Edit course" })).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Exit preview" }));
    expect(screen.getByRole("button", { name: "Publish course" })).toBeInTheDocument();
    expect(screen.getByText("You teach this course")).toBeInTheDocument();
  });
});
