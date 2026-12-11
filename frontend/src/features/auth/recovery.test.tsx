import { render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { apiError, json, mockApi, noContent } from "@/test/api-mock";

import { ForgotPasswordForm } from "./forgot-password-form";
import { ResetPasswordForm } from "./reset-password-form";
import { VerifyEmail } from "./verify-email";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useSearchParams: () => searchParams,
}));

const TOKEN = "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_abcde";

function visit(path: string) {
  window.history.replaceState(null, "", path);
}

beforeEach(() => {
  searchParams = new URLSearchParams();
  router.replace.mockReset();
});

afterEach(() => {
  vi.unstubAllGlobals();
  visit("/");
});

describe("VerifyEmail", () => {
  it("redeems the token from the fragment and removes it from the address bar", async () => {
    visit(`/verify-email#token=${TOKEN}`);
    const api = mockApi({ "/api/auth/verify-email": () => noContent() });
    render(<VerifyEmail />);

    expect(await screen.findByText("Your email address is confirmed.")).toBeInTheDocument();
    expect(api.bodyOf("/api/auth/verify-email")).toEqual({ token: TOKEN });
    expect(api.callsTo("/api/auth/verify-email")).toHaveLength(1);
    expect(window.location.hash).toBe("");
    expect(String(api.callsTo("/api/auth/verify-email")[0][0])).not.toContain(TOKEN);
  });

  it("redeems the token once when Strict Mode replays effects", async () => {
    visit(`/verify-email#token=${TOKEN}`);
    const api = mockApi({ "/api/auth/verify-email": () => noContent() });
    render(<VerifyEmail />, { wrapper: StrictMode });

    expect(await screen.findByText("Your email address is confirmed.")).toBeInTheDocument();
    expect(api.callsTo("/api/auth/verify-email")).toHaveLength(1);
    expect(api.bodyOf("/api/auth/verify-email")).toEqual({ token: TOKEN });
  });

  it("offers a new link when the token is invalid", async () => {
    visit(`/verify-email#token=${TOKEN}`);
    mockApi({ "/api/auth/verify-email": () => apiError(400, "invalid_token") });
    render(<VerifyEmail />);

    expect(await screen.findByText("This link is invalid or has expired.")).toBeInTheDocument();
    expect(screen.getByLabelText("Email address")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send a new link" })).toBeInTheDocument();
  });

  it("does not call the API without a token", async () => {
    visit("/verify-email");
    const api = mockApi({});
    render(<VerifyEmail />);
    expect(await screen.findByText("This link is invalid or has expired.")).toBeInTheDocument();
    expect(api.fetchMock).not.toHaveBeenCalled();
  });
});

describe("ResetPasswordForm", () => {
  it("sets the new password and sends the user to sign in", async () => {
    visit(`/reset-password#token=${TOKEN}`);
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const api = mockApi({ "/api/auth/reset-password": () => noContent() });
    const user = userEvent.setup();
    render(<ResetPasswordForm />);

    await user.type(await screen.findByLabelText("New password"), "a brand new passphrase");
    await user.type(screen.getByLabelText("Confirm new password"), "a brand new passphrase");
    await user.click(screen.getByRole("button", { name: "Set new password" }));

    await waitFor(() =>
      expect(router.replace).toHaveBeenCalledWith("/login?reason=password-reset"),
    );
    expect(api.bodyOf("/api/auth/reset-password")).toEqual({
      token: TOKEN,
      password: "a brand new passphrase",
    });
    expect(window.location.hash).toBe("");
    expect(setItem).not.toHaveBeenCalled();
  });

  it("keeps the token when Strict Mode replays effects", async () => {
    visit(`/reset-password#token=${TOKEN}`);
    const api = mockApi({ "/api/auth/reset-password": () => noContent() });
    const user = userEvent.setup();
    render(<ResetPasswordForm />, { wrapper: StrictMode });

    await user.type(await screen.findByLabelText("New password"), "a brand new passphrase");
    await user.type(screen.getByLabelText("Confirm new password"), "a brand new passphrase");
    await user.click(screen.getByRole("button", { name: "Set new password" }));

    await waitFor(() => expect(api.callsTo("/api/auth/reset-password")).toHaveLength(1));
    expect(api.bodyOf("/api/auth/reset-password")).toMatchObject({ token: TOKEN });
    expect(window.location.hash).toBe("");
  });

  it("checks the confirmation and the password rule locally", async () => {
    visit(`/reset-password#token=${TOKEN}`);
    const api = mockApi({});
    const user = userEvent.setup();
    render(<ResetPasswordForm />);

    await user.type(await screen.findByLabelText("New password"), "a brand new passphrase");
    await user.type(screen.getByLabelText("Confirm new password"), "something else entirely");
    await user.click(screen.getByRole("button", { name: "Set new password" }));
    expect(screen.getByText("The passwords don't match.")).toBeInTheDocument();
    expect(api.fetchMock).not.toHaveBeenCalled();
  });

  it("explains an expired link", async () => {
    visit(`/reset-password#token=${TOKEN}`);
    mockApi({ "/api/auth/reset-password": () => apiError(400, "invalid_token") });
    const user = userEvent.setup();
    render(<ResetPasswordForm />);

    await user.type(await screen.findByLabelText("New password"), "a brand new passphrase");
    await user.type(screen.getByLabelText("Confirm new password"), "a brand new passphrase");
    await user.click(screen.getByRole("button", { name: "Set new password" }));

    expect(await screen.findByText("This link is invalid or has expired.")).toBeInTheDocument();
    expect(screen.getByRole("link", { name: "Request a new link" })).toHaveAttribute(
      "href",
      "/forgot-password",
    );
  });
});

describe("ForgotPasswordForm", () => {
  it("prefills the address and confirms without revealing an account", async () => {
    searchParams = new URLSearchParams("email=ada%40example.com");
    const api = mockApi({ "/api/auth/forgot-password": () => json(202, { status: "accepted" }) });
    const user = userEvent.setup();
    render(<ForgotPasswordForm />);

    expect(screen.getByLabelText("Email address")).toHaveValue("ada@example.com");
    await user.click(screen.getByRole("button", { name: "Send reset link" }));

    expect(await screen.findByText(/If an account uses/)).toBeInTheDocument();
    expect(api.bodyOf("/api/auth/forgot-password")).toEqual({ email: "ada@example.com" });
  });

  it("reports throttling", async () => {
    mockApi({ "/api/auth/forgot-password": () => apiError(429, "rate_limited") });
    const user = userEvent.setup();
    render(<ForgotPasswordForm />);
    await user.type(screen.getByLabelText("Email address"), "ada@example.com");
    await user.click(screen.getByRole("button", { name: "Send reset link" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Too many attempts.");
  });
});
