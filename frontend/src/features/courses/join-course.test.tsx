import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { Activity } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import { apiError, json, mockApi, type Handler } from "@/test/api-mock";
import { COURSE_ID, tokensFor } from "@/test/courses";

import { INVALID_CODE, JoinCourse, joinCodeError, normalizeJoinCode } from "./join-course";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };

vi.mock("next/navigation", () => ({
  useRouter: () => router,
}));

function setup(join: Handler) {
  const api = mockApi({
    "/api/auth/refresh": () => json(200, tokensFor("STUDENT")),
    "/api/courses/join": join,
  });
  render(
    <SessionProvider>
      <JoinCourse />
    </SessionProvider>,
  );
  return { api, user: userEvent.setup() };
}

async function submit(user: ReturnType<typeof userEvent.setup>, code: string) {
  await user.type(screen.getByRole("textbox", { name: "Join code" }), code);
  await user.click(screen.getByRole("button", { name: "Join course" }));
}

beforeEach(() => {
  router.push.mockReset();
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("join codes", () => {
  it("are read the way the API reads them", () => {
    expect(normalizeJoinCode(" abcd-efgh jkmn ")).toBe("ABCDEFGHJKMN");
    expect(normalizeJoinCode("o1il-0000-1111")).toBe("011100001111");
    expect(joinCodeError("ABCD-EFGH-JKMN")).toBeUndefined();
    expect(joinCodeError("   ")).toBe("Enter the join code.");
    expect(joinCodeError("ABCD-EFGH")).toMatch(/12 letters and numbers/);
    // U is not part of the alphabet.
    expect(joinCodeError("UUUU-UUUU-UUUU")).toMatch(/12 letters and numbers/);
  });
});

describe("joining a course", () => {
  it("joins with a valid code and opens the course", async () => {
    const { api, user } = setup(() =>
      json(201, { course_id: COURSE_ID, role: "STUDENT", already_member: false }),
    );
    await submit(user, "abcd-efgh-jkmn");

    await waitFor(() =>
      expect(router.push).toHaveBeenCalledWith(`/courses/${COURSE_ID}?joined=new`),
    );
    expect(api.bodyOf("/api/courses/join")).toEqual({ code: "ABCDEFGHJKMN" });
    expect(screen.getByRole("button", { name: "Joining…" })).toBeDisabled();
  });

  it("starts empty on the next visit after joining", async () => {
    // The router hides the page with <Activity> when it opens the course.
    mockApi({
      "/api/auth/refresh": () => json(200, tokensFor("STUDENT")),
      "/api/courses/join": () =>
        json(201, { course_id: COURSE_ID, role: "STUDENT", already_member: false }),
    });
    const view = (mode: "visible" | "hidden") => (
      <SessionProvider>
        <Activity mode={mode}>
          <JoinCourse />
        </Activity>
      </SessionProvider>
    );
    const { rerender } = render(view("visible"));
    const user = userEvent.setup();
    await submit(user, "ABCD-EFGH-JKMN");
    await waitFor(() => expect(router.push).toHaveBeenCalled());

    rerender(view("hidden"));
    rerender(view("visible"));
    expect(screen.getByRole("textbox", { name: "Join code" })).toHaveValue("");
    expect(screen.getByRole("button", { name: "Join course" })).toBeEnabled();
  });

  it("treats a course the user already belongs to as success", async () => {
    const { user } = setup(() =>
      json(200, { course_id: COURSE_ID, role: "STUDENT", already_member: true }),
    );
    await submit(user, "ABCDEFGHJKMN");
    await waitFor(() =>
      expect(router.push).toHaveBeenCalledWith(`/courses/${COURSE_ID}?joined=already`),
    );
  });

  it("checks the format before sending anything", async () => {
    const { api, user } = setup(() => json(201, {}));
    await submit(user, "ABC");
    const field = screen.getByRole("textbox", { name: "Join code" });
    expect(screen.getByText(/Join codes have 12 letters and numbers/)).toBeInTheDocument();
    expect(field).toHaveAttribute("aria-invalid", "true");
    expect(field).toHaveFocus();
    expect(api.callsTo("/api/courses/join")).toHaveLength(0);
  });

  it("gives one message for every code the API refuses", async () => {
    const { user } = setup(() => apiError(404, "invalid_join_code"));
    await submit(user, "ABCD-EFGH-JKMN");
    expect(await screen.findByText(INVALID_CODE)).toBeInTheDocument();
    expect(screen.getByRole("textbox", { name: "Join code" })).toHaveFocus();
    expect(router.push).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Join course" })).toBeEnabled();
  });

  it("explains throttling", async () => {
    const { user } = setup(() => apiError(429, "rate_limited"));
    await submit(user, "ABCD-EFGH-JKMN");
    expect(await screen.findByText("Too many attempts.")).toBeInTheDocument();
    expect(screen.getByText("Wait a minute, then try again.")).toBeInTheDocument();
  });

  it("explains an outage of the rate limiter", async () => {
    const { user } = setup(() => apiError(503, "rate_limit_unavailable", "req-8"));
    await submit(user, "ABCD-EFGH-JKMN");
    expect(await screen.findByText("This is temporarily unavailable.")).toBeInTheDocument();
    expect(screen.getByText("req-8")).toBeInTheDocument();
  });

  it("sends one request when submitted repeatedly", async () => {
    let release: (response: Response) => void = () => {};
    const { api, user } = setup(() => new Promise<Response>((resolve) => (release = resolve)));
    await user.type(screen.getByRole("textbox", { name: "Join code" }), "ABCD-EFGH-JKMN");
    await user.click(screen.getByRole("button", { name: "Join course" }));
    await user.keyboard("{Enter}");
    await waitFor(() => expect(api.callsTo("/api/courses/join")).toHaveLength(1));
    release(await json(201, { course_id: COURSE_ID, role: "STUDENT", already_member: false }));
    await waitFor(() => expect(router.push).toHaveBeenCalledTimes(1));
  });
});
