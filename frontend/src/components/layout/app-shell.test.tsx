import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider, useSession } from "@/lib/auth/session";
import type { Role, TokenResponse } from "@/lib/auth/types";
import { navigation } from "@/lib/navigation";
import { apiError, json, mockApi, noContent, type Handler } from "@/test/api-mock";

import { AppShell, activeHref, isActive, navItems } from "./app-shell";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let pathname = "/courses";

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  usePathname: () => pathname,
}));

function tokens(role: Role): TokenResponse {
  return {
    access_token: "header.claims.signature",
    token_type: "Bearer",
    expires_in: 900,
    user: {
      id: "0190b6a4-0000-7000-8000-000000000001",
      email: "ada@example.com",
      display_name: "Ada Lovelace",
      role,
      email_verified: true,
    },
  };
}

/** A page that ends the session the way account deletion does. */
function EndSession() {
  const { forget } = useSession();
  return (
    <button type="button" onClick={forget}>
      End session
    </button>
  );
}

function setup(refresh: Handler, extra: Record<string, Handler> = {}) {
  const api = mockApi({ "/api/auth/refresh": refresh, ...extra });
  render(
    <SessionProvider>
      <AppShell>
        <p>Private page</p>
      </AppShell>
    </SessionProvider>,
  );
  return { api, user: userEvent.setup() };
}

beforeEach(() => {
  pathname = "/courses";
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("navigation", () => {
  it.each<[Role, string[]]>([
    ["STUDENT", ["My Courses"]],
    ["INSTRUCTOR", ["My Courses", "New course"]],
    ["ADMIN", ["My Courses", "New course", "Administration"]],
  ])("shows a %s only the sections they can use", async (role, labels) => {
    setup(() => json(200, tokens(role)));
    const nav = await screen.findByRole("navigation", { name: "Main" });
    const links = within(nav)
      .getAllByRole("link")
      .map((link) => link.textContent);
    expect(links).toEqual(labels);
    expect(navItems(role).map((item) => item.label)).toEqual(labels);
  });

  it("marks the current section, including pages nested under it", async () => {
    pathname = "/courses/0190b6a4-0000-7000-8000-00000000c001";
    setup(() => json(200, tokens("ADMIN")));
    const nav = await screen.findByRole("navigation", { name: "Main" });
    expect(within(nav).getByRole("link", { name: "My Courses" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(within(nav).getByRole("link", { name: "Administration" })).not.toHaveAttribute(
      "aria-current",
    );
    expect(isActive("/coursework", "/courses")).toBe(false);
  });

  it("marks only the most specific section current", async () => {
    pathname = "/courses/new";
    setup(() => json(200, tokens("INSTRUCTOR")));
    const nav = await screen.findByRole("navigation", { name: "Main" });
    expect(within(nav).getByRole("link", { name: "New course" })).toHaveAttribute(
      "aria-current",
      "page",
    );
    expect(within(nav).getByRole("link", { name: "My Courses" })).not.toHaveAttribute(
      "aria-current",
    );
    expect(activeHref("/account", navItems("STUDENT"))).toBeNull();
  });

  it("opens the mobile menu and closes it with Escape, returning focus", async () => {
    const { user } = setup(() => json(200, tokens("STUDENT")));
    const toggle = await screen.findByRole("button", { name: "Menu" });
    expect(toggle).toHaveAttribute("aria-expanded", "false");

    await user.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(toggle).toHaveTextContent("Close menu");
    const panel = document.getElementById(toggle.getAttribute("aria-controls") ?? "");
    expect(panel).not.toBeNull();
    expect(within(panel!).getByRole("link", { name: "Account settings" })).toBeInTheDocument();
    expect(within(panel!).getByText("Ada Lovelace")).toBeInTheDocument();

    await user.keyboard("{Escape}");
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    expect(document.getElementById(toggle.getAttribute("aria-controls") ?? "")).toBeNull();
    expect(toggle).toHaveFocus();
  });

  it("closes the mobile menu when a link is followed", async () => {
    const { user } = setup(() => json(200, tokens("STUDENT")));
    const toggle = await screen.findByRole("button", { name: "Menu" });
    await user.click(toggle);
    const panel = document.getElementById(toggle.getAttribute("aria-controls") ?? "")!;
    const link = within(panel).getByRole("link", { name: "Account settings" });
    // jsdom cannot navigate; the router would handle the click in a browser.
    link.addEventListener("click", (event) => event.preventDefault());
    await user.click(link);
    expect(toggle).toHaveAttribute("aria-expanded", "false");
  });
});

describe("session", () => {
  it("shows nothing private until the session is restored", async () => {
    let release: (response: Response) => void = () => {};
    setup(() => new Promise<Response>((resolve) => (release = resolve)));

    expect(await screen.findByText("Checking your session…")).toBeInTheDocument();
    expect(screen.queryByText("Private page")).not.toBeInTheDocument();

    release(await json(200, tokens("STUDENT")));
    expect(await screen.findByText("Private page")).toBeInTheDocument();
  });

  it("sends a visitor without a session to sign in", async () => {
    setup(() => apiError(401, "unauthorized"));
    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/login"));
    expect(screen.queryByText("Private page")).not.toBeInTheDocument();
  });

  it("keeps the user here when the session check fails, and retries", async () => {
    let calls = 0;
    const { user } = setup(() => {
      calls += 1;
      return calls === 1 ? apiError(503, "service_unavailable", "req-9") : json(200, tokens("STUDENT"));
    });

    expect(await screen.findByText("This is temporarily unavailable.")).toBeInTheDocument();
    expect(screen.getByText("req-9")).toBeInTheDocument();
    expect(router.replace).not.toHaveBeenCalled();

    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByText("Private page")).toBeInTheDocument();
  });

  it("signs out from the account menu with a full page load", async () => {
    const assign = vi.spyOn(navigation, "assign").mockImplementation(() => {});
    const { api, user } = setup(() => json(200, tokens("STUDENT")), {
      "/api/auth/logout": () => noContent(),
    });
    const menu = await screen.findByRole("button", { name: /Ada Lovelace, account/ });
    await user.click(menu);
    expect(menu).toHaveAttribute("aria-expanded", "true");
    const panel = document.getElementById(menu.getAttribute("aria-controls") ?? "")!;

    await user.click(within(panel).getByRole("button", { name: "Sign out" }));

    await waitFor(() => expect(assign).toHaveBeenCalledWith("/login?reason=signed-out"));
    expect(api.callsTo("/api/auth/logout")).toHaveLength(1);
    expect(screen.queryByText("Private page")).not.toBeInTheDocument();
  });

  it("still leaves when the sign-out request fails", async () => {
    const assign = vi.spyOn(navigation, "assign").mockImplementation(() => {});
    const { user } = setup(() => json(200, tokens("STUDENT")), {
      "/api/auth/logout": () => apiError(503, "service_unavailable"),
    });
    await user.click(await screen.findByRole("button", { name: /Ada Lovelace, account/ }));
    await user.click(screen.getAllByRole("button", { name: "Sign out" })[0]);
    await waitFor(() => expect(assign).toHaveBeenCalledWith("/login?reason=signed-out"));
  });

  it("replaces the page when the session ends while it is open", async () => {
    mockApi({ "/api/auth/refresh": () => json(200, tokens("STUDENT")) });
    render(
      <SessionProvider>
        <AppShell>
          <EndSession />
        </AppShell>
      </SessionProvider>,
    );
    const user = userEvent.setup();
    await user.click(await screen.findByRole("button", { name: "End session" }));

    expect(await screen.findByText("You're signed out.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Sign in" })).toHaveAttribute("href", "/login");
    expect(screen.queryByRole("button", { name: "End session" })).not.toBeInTheDocument();
  });
});
