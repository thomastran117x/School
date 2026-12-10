import { act, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { apiError, json, mockApi } from "@/test/api-mock";

import { SignupForm } from "./signup-form";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
  vi.useRealTimers();
});

async function fill(
  user: ReturnType<typeof userEvent.setup>,
  { name = "Ada Lovelace", email = "ada@example.com", password = "correct horse battery" } = {},
) {
  if (name) await user.type(screen.getByLabelText("Name"), name);
  if (email) await user.type(screen.getByLabelText("Email address"), email);
  if (password) await user.type(screen.getByLabelText("Password", { exact: true }), password);
  await user.click(screen.getByRole("button", { name: "Create account" }));
}

describe("SignupForm", () => {
  it("validates every field before calling the API", async () => {
    const api = mockApi({});
    const user = userEvent.setup();
    render(<SignupForm />);

    await fill(user, { name: "", email: "not-an-email", password: "short" });

    expect(screen.getByText("Enter your name.")).toBeInTheDocument();
    expect(screen.getByText("Enter an email address like name@example.com.")).toBeInTheDocument();
    expect(screen.getByText("Use at least 12 characters.")).toBeInTheDocument();
    expect(screen.getByLabelText("Name")).toHaveFocus();
    expect(api.fetchMock).not.toHaveBeenCalled();
  });

  it("shows the same check-your-email panel for every accepted request", async () => {
    const api = mockApi({
      "/api/auth/signup": () => json(202, { status: "verification_pending" }),
    });
    const user = userEvent.setup();
    render(<SignupForm />);

    await fill(user, { email: " ada@example.com " });

    expect(await screen.findByText("Check your email")).toBeInTheDocument();
    expect(screen.getByText("ada@example.com")).toBeInTheDocument();
    expect(api.bodyOf("/api/auth/signup")).toEqual({
      email: "ada@example.com",
      password: "correct horse battery",
      display_name: "Ada Lovelace",
    });
    expect(screen.queryByLabelText("Password", { exact: true })).not.toBeInTheDocument();
  });

  it("maps the API's field errors onto the form", async () => {
    mockApi({
      "/api/auth/signup": () =>
        apiError(422, "validation_failed", "req-1", [
          { field: "password", code: "blank", message: "must not be only whitespace" },
        ]),
    });
    const user = userEvent.setup();
    render(<SignupForm />);

    await fill(user);

    expect(await screen.findByText("Must not be only whitespace.")).toBeInTheDocument();
    expect(screen.getByLabelText("Password", { exact: true })).toHaveFocus();
  });

  it("reports outages with a reference", async () => {
    mockApi({ "/api/auth/signup": () => apiError(503, "service_unavailable", "req-503") });
    const user = userEvent.setup();
    render(<SignupForm />);

    await fill(user);

    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("This is temporarily unavailable.");
    expect(alert).toHaveTextContent("req-503");
  });

  it("rests the resend button for a minute after each send", async () => {
    const api = mockApi({
      "/api/auth/signup": () => json(202, { status: "verification_pending" }),
      "/api/auth/resend-verification": () => json(202, { status: "accepted" }),
    });
    vi.useFakeTimers({ shouldAdvanceTime: true });
    const user = userEvent.setup({ advanceTimers: vi.advanceTimersByTime });
    render(<SignupForm />);
    await fill(user);

    await user.click(await screen.findByRole("button", { name: "Send a new link" }));

    expect(await screen.findByText(/a new link is on its way/)).toBeInTheDocument();
    expect(api.bodyOf("/api/auth/resend-verification")).toEqual({ email: "ada@example.com" });
    const resend = screen.getByRole("button", { name: /Send a new link \(\d+s\)/ });
    expect(resend).toBeDisabled();
    for (let second = 0; second < 61; second += 1) {
      await act(async () => {
        vi.advanceTimersByTime(1_000);
      });
    }
    expect(screen.getByRole("button", { name: "Send a new link" })).toBeEnabled();
  });

  it("offers provider sign-up only for configured providers", () => {
    vi.stubEnv("NEXT_PUBLIC_OAUTH_PROVIDERS", "microsoft");
    mockApi({});
    render(<SignupForm />);
    expect(screen.getByRole("button", { name: "Sign up with Microsoft" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Google/ })).not.toBeInTheDocument();
  });
});
