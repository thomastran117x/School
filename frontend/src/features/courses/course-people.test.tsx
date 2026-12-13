import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import type { Course, JoinCode, Member } from "@/lib/courses/api";
import { apiError, json, noContent } from "@/test/api-mock";
import { COURSE_ID, courseFixture, tokensFor } from "@/test/courses";

import { CourseOverview } from "./course-overview";
import { CoursePeople } from "./course-people";
import { CourseWorkspace } from "./course-workspace";
import { expiresAt } from "./join-code-panel";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useParams: () => ({ courseId: COURSE_ID }),
  usePathname: () => `/courses/${COURSE_ID}/people`,
  useSearchParams: () => searchParams,
}));

const BASE = `/api/courses/${COURSE_ID}`;

const managed = (overrides: Partial<Course> = {}) =>
  courseFixture({ role: "INSTRUCTOR", can_manage: true, ...overrides });

const grace: Member = {
  user_id: "0190b6a4-0000-7000-8000-000000000002",
  display_name: "Grace Hopper",
  role: "INSTRUCTOR",
  joined_at: "2026-11-20T10:00:00Z",
};
const alan: Member = {
  user_id: "0190b6a4-0000-7000-8000-000000000003",
  display_name: "Alan Turing",
  role: "STUDENT",
  joined_at: "2026-12-02T10:00:00Z",
};

const activeCode: JoinCode = {
  code: "ABCD-EFGH-JKMN",
  state: "active",
  expires_at: null,
  created_at: "2026-12-01T10:00:00Z",
};

type Responder = (url: URL, init: RequestInit) => Promise<Response> | undefined;

/** Routes requests by path and method; anything unplanned fails the test. */
function setup(page: ReactNode, respond: Responder) {
  const fetchMock = vi.fn((input: RequestInfo | URL, init: RequestInit = {}) => {
    const url = new URL(String(input));
    if (url.pathname === "/api/auth/refresh") return json(200, tokensFor("STUDENT"));
    const response = respond(url, init);
    if (!response) throw new Error(`unexpected ${init.method ?? "GET"} ${url.pathname}${url.search}`);
    return response;
  });
  vi.stubGlobal("fetch", fetchMock);
  render(
    <SessionProvider>
      <CourseWorkspace>{page}</CourseWorkspace>
    </SessionProvider>,
  );
  const calls = (method: string, path: string) =>
    fetchMock.mock.calls.filter(
      ([input, init]) =>
        new URL(String(input)).pathname === path && (init?.method ?? "GET") === method,
    );
  return { calls, user: userEvent.setup() };
}

/** A roster where `students` answers the student filter. */
function roster(url: URL, students: Member[], withEmail: boolean, cursor: string | null = null) {
  const add = (member: Member) =>
    withEmail ? { ...member, email: `${member.display_name.split(" ")[0].toLowerCase()}@example.com` } : member;
  const role = url.searchParams.get("role");
  if (role === "INSTRUCTOR") return json(200, { items: [add(grace)], next_cursor: null });
  return json(200, { items: students.map(add), next_cursor: cursor });
}

beforeEach(() => {
  searchParams = new URLSearchParams();
  router.push.mockReset();
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("roster", () => {
  it("shows a student names and join dates, without emails or the join code", async () => {
    const { calls } = setup(<CoursePeople />, (url) => {
      if (url.pathname === BASE) return json(200, courseFixture());
      if (url.pathname === `${BASE}/members`) return roster(url, [alan], false);
    });

    const students = await screen.findByRole("region", { name: "Students" });
    const table = within(students).getByRole("table", { name: "Students" });
    expect(within(table).getAllByRole("columnheader").map((cell) => cell.textContent)).toEqual([
      "Name",
      "Joined",
    ]);
    expect(within(table).getByRole("rowheader", { name: "Alan Turing" })).toBeInTheDocument();
    expect(within(table).getByText("Dec 2, 2026")).toBeInTheDocument();
    expect(screen.queryByText(/@example\.com/)).not.toBeInTheDocument();
    expect(screen.queryByRole("region", { name: "Join code" })).not.toBeInTheDocument();
    expect(calls("GET", `${BASE}/join-code`)).toHaveLength(0);
  });

  it("shows managers email addresses", async () => {
    setup(<CoursePeople />, (url) => {
      if (url.pathname === BASE) return json(200, managed());
      if (url.pathname === `${BASE}/members`) return roster(url, [alan], true);
      if (url.pathname === `${BASE}/join-code`) return json(200, { join_code: activeCode });
    });
    const instructors = await screen.findByRole("region", { name: "Instructors" });
    const table = within(instructors).getByRole("table");
    expect(within(table).getByRole("columnheader", { name: "Email" })).toBeInTheDocument();
    expect(within(table).getByText("grace@example.com")).toBeInTheDocument();
  });

  it("loads more students with the cursor", async () => {
    const { user } = setup(<CoursePeople />, (url) => {
      if (url.pathname === BASE) return json(200, courseFixture());
      if (url.pathname !== `${BASE}/members`) return undefined;
      if (url.searchParams.get("cursor") === "c2") {
        return json(200, {
          items: [{ ...alan, user_id: "0190b6a4-0000-7000-8000-000000000004", display_name: "Ada Byron" }],
          next_cursor: null,
        });
      }
      return roster(url, [alan], false, "c2");
    });
    const students = await screen.findByRole("region", { name: "Students" });
    await user.click(within(students).getByRole("button", { name: "Show more" }));
    expect(
      await within(students).findByRole("rowheader", { name: "Ada Byron" }),
    ).toBeInTheDocument();
    expect(within(students).queryByRole("button", { name: "Show more" })).not.toBeInTheDocument();
  });

  it("tells a manager how students join when there are none", async () => {
    setup(<CoursePeople />, (url) => {
      if (url.pathname === BASE) return json(200, managed());
      if (url.pathname === `${BASE}/members`) return roster(url, [], true);
      if (url.pathname === `${BASE}/join-code`) return json(200, { join_code: null });
    });
    expect(await screen.findByText("No students have joined yet.")).toBeInTheDocument();
    expect(screen.getByText("Share the join code so students can join.")).toBeInTheDocument();
  });

  it("offers a retry when the roster cannot be loaded", async () => {
    let failing = true;
    const { user } = setup(<CoursePeople />, (url) => {
      if (url.pathname === BASE) return json(200, courseFixture());
      if (url.pathname !== `${BASE}/members`) return undefined;
      return failing ? apiError(503, "service_unavailable") : roster(url, [alan], false);
    });
    expect(await screen.findByText("This is temporarily unavailable.")).toBeInTheDocument();
    failing = false;
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("region", { name: "Students" })).toBeInTheDocument();
  });
});

describe("join code", () => {
  /** A manager's People page with a stateful join code. */
  function manage(initial: JoinCode | null, course: Partial<Course> = {}) {
    let current = initial;
    let created = 0;
    const result = setup(<CoursePeople />, (url, init) => {
      if (url.pathname === BASE) return json(200, managed(course));
      if (url.pathname === `${BASE}/members`) return roster(url, [alan], true);
      if (url.pathname !== `${BASE}/join-code`) return undefined;
      if (init.method === "POST") {
        created += 1;
        current = { ...activeCode, code: `NEW${created}-AAAA-BBBB` };
        return json(201, { join_code: current });
      }
      if (init.method === "DELETE") {
        current = null;
        return noContent();
      }
      return json(200, { join_code: current });
    });
    return result;
  }

  it("creates a code when joining is off, with the default expiry", async () => {
    const { calls, user } = manage(null);
    const panel = await screen.findByRole("region", { name: "Join code" });
    expect(await within(panel).findByText(/Joining is turned off/)).toBeInTheDocument();

    await user.click(within(panel).getByRole("button", { name: "Create join code" }));
    expect(await within(panel).findByText("NEW1-AAAA-BBBB")).toBeInTheDocument();
    expect(within(panel).getByText("Join code created.")).toBeInTheDocument();
    expect(JSON.parse(String(calls("POST", `${BASE}/join-code`)[0][1]?.body))).toEqual({});
  });

  it("can create a code that never expires", async () => {
    const { calls, user } = manage(null);
    const panel = await screen.findByRole("region", { name: "Join code" });
    await user.selectOptions(await within(panel).findByLabelText("Code lasts"), "Never expires");
    await user.click(within(panel).getByRole("button", { name: "Create join code" }));
    await within(panel).findByText("NEW1-AAAA-BBBB");
    expect(JSON.parse(String(calls("POST", `${BASE}/join-code`)[0][1]?.body))).toEqual({
      expires_at: null,
    });
  });

  it("shows the active code and copies it", async () => {
    const { user } = manage({ ...activeCode, expires_at: "2027-01-12T15:00:00Z" });
    const panel = await screen.findByRole("region", { name: "Join code" });
    expect(await within(panel).findByText("ABCD-EFGH-JKMN")).toBeInTheDocument();
    expect(within(panel).getByText(/^Expires Jan 12, 2027/)).toBeInTheDocument();

    await user.click(within(panel).getByRole("button", { name: "Copy code" }));
    expect(await within(panel).findByText("Code copied.")).toBeInTheDocument();
    expect(await navigator.clipboard.readText()).toBe("ABCD-EFGH-JKMN");
  });

  it("replaces the code after confirmation", async () => {
    const { calls, user } = manage(activeCode);
    const panel = await screen.findByRole("region", { name: "Join code" });
    await within(panel).findByText("ABCD-EFGH-JKMN");
    expect(within(panel).getByText("Never expires", { selector: "p" })).toBeInTheDocument();

    await user.click(within(panel).getByRole("button", { name: "Replace code" }));
    const dialog = screen.getByRole("dialog", { name: "Replace the join code?" });
    expect(dialog).toHaveTextContent("The current code stops working at once.");
    await user.click(within(dialog).getByRole("button", { name: "Replace code" }));

    expect(await within(panel).findByText("NEW1-AAAA-BBBB")).toBeInTheDocument();
    expect(within(panel).getByText("A new join code replaced the old one.")).toBeInTheDocument();
    expect(calls("POST", `${BASE}/join-code`)).toHaveLength(1);
  });

  it("turns joining off after confirmation", async () => {
    const { calls, user } = manage(activeCode);
    const panel = await screen.findByRole("region", { name: "Join code" });
    await within(panel).findByText("ABCD-EFGH-JKMN");
    await user.click(within(panel).getByRole("button", { name: "Turn off joining" }));
    const dialog = screen.getByRole("dialog", { name: "Turn off joining?" });
    await user.click(within(dialog).getByRole("button", { name: "Turn off joining" }));

    expect(
      await within(panel).findByText("Joining is turned off. The old code no longer works."),
    ).toBeInTheDocument();
    expect(within(panel).queryByText("ABCD-EFGH-JKMN")).not.toBeInTheDocument();
    expect(calls("DELETE", `${BASE}/join-code`)).toHaveLength(1);
  });

  it("explains an expired code and offers a new one", async () => {
    manage({ ...activeCode, state: "expired", expires_at: "2026-12-05T10:00:00Z" });
    const panel = await screen.findByRole("region", { name: "Join code" });
    expect(await within(panel).findByText("This code has expired.")).toBeInTheDocument();
    expect(within(panel).queryByRole("button", { name: "Copy code" })).not.toBeInTheDocument();
    expect(within(panel).getByRole("button", { name: "Create a new code" })).toBeInTheDocument();
  });

  it("explains a code that can't be used", async () => {
    manage({ ...activeCode, code: null, state: "unusable" });
    const panel = await screen.findByRole("region", { name: "Join code" });
    expect(await within(panel).findByText("The current code can't be used.")).toBeInTheDocument();
  });

  it("asks for a draft to be published first, without fetching a code", async () => {
    const { calls } = manage(null, { status: "DRAFT", published_at: null });
    const panel = await screen.findByRole("region", { name: "Join code" });
    expect(within(panel).getByText("Publish the course before creating a join code.")).toBeInTheDocument();
    expect(within(panel).queryByRole("button")).not.toBeInTheDocument();
    expect(calls("GET", `${BASE}/join-code`)).toHaveLength(0);
  });

  it("says archived courses take no new members", async () => {
    manage(null, { status: "ARCHIVED", archived_at: "2026-12-10T10:00:00Z" });
    const panel = await screen.findByRole("region", { name: "Join code" });
    expect(within(panel).getByText(/Archived courses don't accept new members/)).toBeInTheDocument();
  });

  it("reloads the course when it no longer accepts codes", async () => {
    let gets = 0;
    setup(<CoursePeople />, (url, init) => {
      if (url.pathname === BASE) {
        gets += 1;
        return json(200, gets === 1 ? managed() : managed({ status: "ARCHIVED" }));
      }
      if (url.pathname === `${BASE}/members`) return roster(url, [alan], true);
      if (url.pathname !== `${BASE}/join-code`) return undefined;
      return init.method === "POST" ? apiError(409, "course_archived") : json(200, { join_code: null });
    });
    const user = userEvent.setup();
    const panel = await screen.findByRole("region", { name: "Join code" });
    await user.click(await within(panel).findByRole("button", { name: "Create join code" }));
    expect(
      await screen.findByText(/Archived courses don't accept new members/),
    ).toBeInTheDocument();
    expect(gets).toBe(2);
  });

  it("is hidden while previewing as a student", async () => {
    const { user } = manage(activeCode);
    await screen.findByRole("region", { name: "Join code" });
    await user.click(screen.getByRole("button", { name: "Preview as student" }));
    expect(screen.queryByRole("region", { name: "Join code" })).not.toBeInTheDocument();
    // Students never see email addresses, so neither does the preview.
    expect(screen.queryAllByText("grace@example.com")).toHaveLength(0);
    expect(screen.queryByRole("columnheader", { name: "Email" })).not.toBeInTheDocument();
  });
});

describe("expiresAt", () => {
  it("omits the default, sends null for never and a time otherwise", () => {
    const now = Date.parse("2026-12-13T00:00:00Z");
    expect(expiresAt("default", now)).toBeUndefined();
    expect(expiresAt("never", now)).toBeNull();
    expect(expiresAt("7", now)).toBe("2026-12-20T00:00:00.000Z");
  });
});

describe("membership on the overview", () => {
  it("confirms a new membership", async () => {
    searchParams = new URLSearchParams("joined=new");
    setup(<CourseOverview />, (url) => (url.pathname === BASE ? json(200, courseFixture()) : undefined));
    expect(await screen.findByText("You've joined this course.")).toBeInTheDocument();
  });

  it("says when the user was already a member", async () => {
    searchParams = new URLSearchParams("joined=already");
    setup(<CourseOverview />, (url) => (url.pathname === BASE ? json(200, courseFixture()) : undefined));
    expect(await screen.findByText("You're already a member of this course.")).toBeInTheDocument();
  });

  it("lets a student leave after confirmation", async () => {
    const { calls, user } = setup(<CourseOverview />, (url) => {
      if (url.pathname === BASE) return json(200, courseFixture());
      if (url.pathname === `${BASE}/leave`) return noContent();
    });
    await user.click(await screen.findByRole("button", { name: "Leave course" }));
    const dialog = screen.getByRole("dialog", { name: "Leave this course?" });
    await user.click(within(dialog).getByRole("button", { name: "Leave course" }));
    await waitFor(() => expect(router.push).toHaveBeenCalledWith("/courses"));
    expect(calls("POST", `${BASE}/leave`)).toHaveLength(1);
  });

  it("explains a refused leave in the dialog", async () => {
    const { user } = setup(<CourseOverview />, (url) => {
      if (url.pathname === BASE) return json(200, courseFixture());
      if (url.pathname === `${BASE}/leave`) return apiError(409, "owner_must_remain");
    });
    await user.click(await screen.findByRole("button", { name: "Leave course" }));
    const dialog = screen.getByRole("dialog");
    await user.click(within(dialog).getByRole("button", { name: "Leave course" }));
    expect(await within(dialog).findByText("The course owner can't leave it.")).toBeInTheDocument();
    expect(router.push).not.toHaveBeenCalled();
  });

  it("is not offered to the owner or for an archived course", async () => {
    setup(<CourseOverview />, (url) =>
      url.pathname === BASE
        ? json(
            200,
            managed({ owner: { id: "0190b6a4-0000-7000-8000-000000000001", display_name: "Ada" } }),
          )
        : undefined,
    );
    await screen.findByRole("heading", { level: 1, name: "Algebra" });
    expect(screen.queryByRole("button", { name: "Leave course" })).not.toBeInTheDocument();
  });
});
