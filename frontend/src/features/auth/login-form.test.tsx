import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import type { TokenResponse } from "@/lib/auth/types";

import { LoginForm } from "./login-form";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useSearchParams: () => searchParams,
}));

type Handler = (init: RequestInit) => Promise<Response>;

const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  Promise.resolve(
    new Response(JSON.stringify(body), {
      status,
      headers: { "Content-Type": "application/json", ...headers },
    }),
  );

const apiError = (status: number, code: string, requestId = "req-123") =>
  json(status, { error: { code, message: "x", request_id: requestId } });

const tokens = (role: "STUDENT" | "ADMIN"): TokenResponse => ({
  access_token: "header.claims.signature",
  token_type: "Bearer",
  expires_in: 900,
  user: {
    id: "0190b6a4-0000-7000-8000-000000000001",
    email: "ada@example.com",
    display_name: "Ada",
    role,
    email_verified: false,
  },
});

let handlers: Record<string, Handler>;
const fetchMock = vi.fn((input: RequestInfo | URL, init: RequestInit = {}) => {
  const path = new URL(String(input)).pathname;
  const handler = handlers[path];
  if (!handler) throw new Error(`unexpected request to ${path}`);
  return handler(init);
});

const callsTo = (path: string) =>
  fetchMock.mock.calls.filter(([input]) => new URL(String(input)).pathname === path);

function renderForm() {
  const user = userEvent.setup();
  render(
    <SessionProvider>
      <LoginForm />
    </SessionProvider>,
  );
  return user;
}

beforeEach(() => {
  router.replace.mockReset();
  searchParams = new URLSearchParams();
  handlers = {
    "/api/auth/refresh": () => apiError(401, "unauthorized"),
    "/api/auth/login": () => json(200, tokens("STUDENT")),
  };
  fetchMock.mockClear();
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("LoginForm", () => {
  it("tries once to resume a session and stays on the form when there is none", async () => {
    renderForm();

    await waitFor(() => expect(callsTo("/api/auth/refresh")).toHaveLength(1));
    const [, init] = callsTo("/api/auth/refresh")[0];
    expect(init?.credentials).toBe("include");
    expect((init?.headers as Record<string, string>)["X-CSRF-Protection"]).toBe("1");
    expect(router.replace).not.toHaveBeenCalled();
  });

  it("sends a resumed session to the role's home", async () => {
    handlers["/api/auth/refresh"] = () => json(200, tokens("ADMIN"));
    renderForm();
    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/admin"));
  });

  it("reports empty fields inline without calling the API", async () => {
    const user = renderForm();
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    const email = screen.getByLabelText("Email address");
    expect(screen.getByText("Enter your email address.")).toBeInTheDocument();
    expect(screen.getByText("Enter your password.")).toBeInTheDocument();
    expect(email).toHaveAttribute("aria-invalid", "true");
    expect(email).toHaveAccessibleDescription("Enter your email address.");
    expect(email).toHaveFocus();
    expect(callsTo("/api/auth/login")).toHaveLength(0);
  });

  it("rejects a malformed email address", async () => {
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "not-an-email");
    await user.type(screen.getByLabelText("Password"), "secret");
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    expect(
      screen.getByText("Enter an email address like name@example.com."),
    ).toBeInTheDocument();
    expect(callsTo("/api/auth/login")).toHaveLength(0);
  });

  it("toggles password visibility from the keyboard", async () => {
    const user = renderForm();
    const password = screen.getByLabelText("Password");
    expect(password).toHaveAttribute("type", "password");

    const toggle = screen.getByRole("button", { name: "Show password" });
    toggle.focus();
    await user.keyboard("{Enter}");
    expect(password).toHaveAttribute("type", "text");
    expect(screen.getByRole("button", { name: "Hide password" })).toHaveAttribute(
      "aria-pressed",
      "true",
    );

    await user.keyboard(" ");
    expect(password).toHaveAttribute("type", "password");
    expect(callsTo("/api/auth/login")).toHaveLength(0);
  });

  it("signs a student in and goes to the student home", async () => {
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "  ada@example.com ");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/student"));
    const [, init] = callsTo("/api/auth/login")[0];
    expect(init?.credentials).toBe("include");
    expect(JSON.parse(String(init?.body))).toEqual({
      email: "ada@example.com",
      password: "correct horse battery",
    });
  });

  it("goes to the admin home for administrators", async () => {
    handlers["/api/auth/login"] = () => json(200, tokens("ADMIN"));
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "admin@example.com");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/admin"));
  });

  it("sends one request when submitted repeatedly and shows progress", async () => {
    let release: (response: Response) => void = () => {};
    handlers["/api/auth/login"] = () =>
      new Promise<Response>((resolve) => {
        release = resolve;
      });
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");

    const submit = screen.getByRole("button", { name: "Sign in" });
    await user.click(submit);
    await user.click(submit);
    await user.keyboard("{Enter}");

    expect(callsTo("/api/auth/login")).toHaveLength(1);
    const pending = screen.getByRole("button", { name: "Signing in…" });
    expect(pending).toBeDisabled();
    expect(pending).toHaveAttribute("aria-busy", "true");

    release(await json(200, tokens("STUDENT")));
    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/student"));
  });

  it("waits for a slow session check before signing in", async () => {
    let releaseRefresh: (response: Response) => void = () => {};
    handlers["/api/auth/refresh"] = () =>
      new Promise<Response>((resolve) => {
        releaseRefresh = resolve;
      });
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    expect(callsTo("/api/auth/login")).toHaveLength(0);
    releaseRefresh(await apiError(401, "unauthorized"));

    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/student"));
    expect(callsTo("/api/auth/login")).toHaveLength(1);
    expect(router.replace).toHaveBeenCalledTimes(1);
  });

  it("shows one generic inline message for rejected credentials", async () => {
    handlers["/api/auth/login"] = () => apiError(401, "invalid_credentials");
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.type(screen.getByLabelText("Password"), "wrong password");
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("Email or password is incorrect.");
    expect(alert).not.toHaveTextContent(/account|exist|registered/i);
    expect(screen.getByLabelText("Password")).toHaveValue("");
    expect(screen.getByRole("button", { name: "Sign in" })).toBeEnabled();
    expect(router.replace).not.toHaveBeenCalled();
  });

  it.each([
    [429, "rate_limited", "Too many sign-in attempts.", false],
    [503, "service_unavailable", "Sign-in is temporarily unavailable.", true],
    [500, "internal_error", "Something went wrong on our side.", true],
  ])("explains a %i response", async (status, code, title, showsReference) => {
    handlers["/api/auth/login"] = () => apiError(status, code, "req-abc");
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent(title);
    if (showsReference) expect(alert).toHaveTextContent("req-abc");
    else expect(alert).not.toHaveTextContent("req-abc");
  });

  it("explains a network failure", async () => {
    handlers["/api/auth/login"] = () => Promise.reject(new TypeError("Failed to fetch"));
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Sign in" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "We couldn't reach the server.",
    );
  });

  it("explains an expired session", async () => {
    searchParams = new URLSearchParams("reason=expired");
    renderForm();
    expect(screen.getByRole("status")).toHaveTextContent(
      "Your session has expired. Sign in again to continue.",
    );
  });

  it("never stores tokens in web storage", async () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const user = renderForm();
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.type(screen.getByLabelText("Password"), "correct horse battery");
    await user.click(screen.getByRole("button", { name: "Sign in" }));
    await waitFor(() => expect(router.replace).toHaveBeenCalled());

    expect(setItem).not.toHaveBeenCalled();
    expect(document.cookie).not.toContain("header.claims.signature");
  });

  it("links to password recovery and signup", () => {
    renderForm();
    expect(screen.getByRole("link", { name: "Forgot your password?" })).toHaveAttribute(
      "href",
      "/forgot-password",
    );
    expect(screen.getByRole("link", { name: "Create an account" })).toHaveAttribute(
      "href",
      "/signup",
    );
  });
});
