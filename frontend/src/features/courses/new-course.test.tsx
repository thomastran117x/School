import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AppShell } from "@/components/layout/app-shell";
import { SessionProvider } from "@/lib/auth/session";
import type { Role } from "@/lib/auth/types";
import { apiError, json, mockApi, type Handler } from "@/test/api-mock";
import { courseFixture, tokensFor } from "@/test/courses";

import { createRequest, NewCourse } from "./new-course";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  usePathname: () => "/courses/new",
}));

function setup(role: Role, create: Handler = () => json(201, courseFixture({ status: "DRAFT" }))) {
  const api = mockApi({
    "/api/auth/refresh": () => json(200, tokensFor(role)),
    "/api/courses": create,
  });
  // The shell restores the session before the page renders, as in the app.
  render(
    <SessionProvider>
      <AppShell>
        <NewCourse />
      </AppShell>
    </SessionProvider>,
  );
  return { api, user: userEvent.setup() };
}

beforeEach(() => {
  router.push.mockReset();
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

/** Waits for the session, then returns the title field. */
async function titleField() {
  return screen.findByRole("textbox", { name: "Title" });
}

describe("new course", () => {
  it("creates a draft from trimmed values and opens it", async () => {
    const { api, user } = setup("INSTRUCTOR");
    await user.type(await titleField(), "  Algebra  ");
    await user.type(screen.getByLabelText("Course code (optional)"), " MATH 101 ");
    await user.type(screen.getByLabelText("Description (optional)"), "Line one{Enter}Line two");
    await user.click(screen.getByRole("button", { name: "Create course" }));

    await waitFor(() =>
      expect(router.push).toHaveBeenCalledWith("/courses/0190b6a4-0000-7000-8000-00000000c001"),
    );
    expect(api.bodyOf("/api/courses")).toEqual({
      title: "Algebra",
      code: "MATH 101",
      description: "Line one\nLine two",
    });
    expect(screen.getByText("New courses start as drafts.")).toBeInTheDocument();
  });

  it("starts empty on the next visit after a course was created", async () => {
    // The router hides the page with <Activity> when it opens the new course.
    mockApi({
      "/api/auth/refresh": () => json(200, tokensFor("INSTRUCTOR")),
      "/api/courses": () => json(201, courseFixture({ status: "DRAFT" })),
    });
    const view = (mode: "visible" | "hidden") => (
      <SessionProvider>
        <AppShell>
          <Activity mode={mode}>
            <NewCourse />
          </Activity>
        </AppShell>
      </SessionProvider>
    );
    const { rerender } = render(view("visible"));
    const user = userEvent.setup();
    await user.type(await titleField(), "Algebra");
    await user.click(screen.getByRole("button", { name: "Create course" }));
    await waitFor(() => expect(router.push).toHaveBeenCalled());

    rerender(view("hidden"));
    rerender(view("visible"));
    expect(screen.getByRole("textbox", { name: "Title" })).toHaveValue("");
  });

  it("checks the fields before sending anything", async () => {
    const { api, user } = setup("INSTRUCTOR");
    await titleField();
    await user.type(screen.getByLabelText("Course code (optional)"), "X".repeat(33));
    await user.click(screen.getByRole("button", { name: "Create course" }));

    expect(screen.getByText("Enter a title.")).toBeInTheDocument();
    expect(screen.getByText("Use at most 32 characters.")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Title" })).toHaveFocus();
    expect(screen.getByRole("textbox", { name: "Title" })).toHaveAttribute("aria-invalid", "true");
    expect(api.callsTo("/api/courses")).toHaveLength(0);

    await user.type(screen.getByRole("textbox", { name: "Title" }), "A");
    expect(screen.queryByText("Enter a title.")).not.toBeInTheDocument();
  });

  it("shows a duplicate course code on the code field", async () => {
    const { user } = setup("INSTRUCTOR", () => apiError(409, "duplicate_course_code"));
    await user.type(await titleField(), "Algebra");
    await user.type(screen.getByLabelText("Course code (optional)"), "MATH 101");
    await user.click(screen.getByRole("button", { name: "Create course" }));

    expect(
      await screen.findByText("You already have a course with this code in this term."),
    ).toBeInTheDocument();
    expect(screen.getByLabelText("Course code (optional)")).toHaveFocus();
    expect(router.push).not.toHaveBeenCalled();
  });

  it("maps the API's field errors onto the form", async () => {
    const { user } = setup("ADMIN", () =>
      apiError(422, "validation_failed", "req-1", [
        { field: "term", code: "invalid", message: "term contains invalid characters" },
      ]),
    );
    await user.type(await titleField(), "Algebra");
    await user.type(screen.getByLabelText("Term (optional)"), "Fall");
    await user.click(screen.getByRole("button", { name: "Create course" }));
    expect(await screen.findByText("Term contains invalid characters.")).toBeInTheDocument();
  });

  it("explains a server failure above the form and keeps the values", async () => {
    const { user } = setup("INSTRUCTOR", () => apiError(500, "internal_error", "req-42"));
    await user.type(await titleField(), "Algebra");
    await user.click(screen.getByRole("button", { name: "Create course" }));
    expect(await screen.findByText("Something went wrong on our side.")).toBeInTheDocument();
    expect(screen.getByText("req-42")).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Title" })).toHaveValue("Algebra");
  });

  it("tells a student they can't create courses", async () => {
    setup("STUDENT");
    expect(
      await screen.findByRole("heading", { level: 1, name: "You can't create courses" }),
    ).toBeInTheDocument();
    expect(screen.queryByRole("textbox", { name: "Title" })).not.toBeInTheDocument();
  });

  it("believes the API when it refuses a role the session still claims", async () => {
    const { user } = setup("INSTRUCTOR", () => apiError(403, "forbidden"));
    await user.type(await titleField(), "Algebra");
    await user.click(screen.getByRole("button", { name: "Create course" }));
    expect(
      await screen.findByRole("heading", { level: 1, name: "You can't create courses" }),
    ).toBeInTheDocument();
  });
});

describe("createRequest", () => {
  it("omits a blank code and term", () => {
    expect(createRequest({ title: " A ", code: "  ", term: "", description: "" })).toEqual({
      title: "A",
      description: "",
    });
  });
});
