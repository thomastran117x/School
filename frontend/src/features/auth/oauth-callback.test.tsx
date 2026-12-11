import { render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SessionProvider } from "@/lib/auth/session";
import type { TokenResponse } from "@/lib/auth/types";
import { apiError, json, mockApi } from "@/test/api-mock";

import { OAuthCallback, explain } from "./oauth-callback";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useSearchParams: () => searchParams,
}));

const tokens = (role: "STUDENT" | "ADMIN"): TokenResponse => ({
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
});

function renderAt(result: string) {
  searchParams = new URLSearchParams({ result });
  render(
    <SessionProvider>
      <OAuthCallback />
    </SessionProvider>,
  );
}

beforeEach(() => router.replace.mockReset());
afterEach(() => vi.unstubAllGlobals());

describe("OAuthCallback", () => {
  it("restores the session the API started and goes to the role's home", async () => {
    const api = mockApi({ "/api/auth/refresh": () => json(200, tokens("ADMIN")) });
    renderAt("signed_in");
    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/admin"));
    expect(api.callsTo("/api/auth/refresh")).toHaveLength(1);
  });

  it("explains when the session could not be resumed", async () => {
    mockApi({ "/api/auth/refresh": () => apiError(401, "unauthorized") });
    renderAt("signed_in");
    expect(await screen.findByText("We couldn't finish signing you in.")).toBeInTheDocument();
    expect(router.replace).not.toHaveBeenCalled();
  });

  it("explains an email conflict without signing in", async () => {
    const api = mockApi({});
    renderAt("conflict");
    expect(screen.getByRole("alert")).toHaveTextContent(
      "An account already uses this email address.",
    );
    expect(screen.getByRole("alert")).toHaveTextContent("account settings");
    expect(api.fetchMock).not.toHaveBeenCalled();
  });

  it.each(["linked", "already_linked", "reauthenticated", "wrong_account", "fresh_login_required"])(
    "sends %s to account settings",
    async (result) => {
      mockApi({});
      renderAt(result);
      await waitFor(() => expect(router.replace).toHaveBeenCalledWith(`/account?oauth=${result}`));
    },
  );

  it("has a message for every documented result", () => {
    const results = [
      "denied",
      "expired",
      "failed",
      "conflict",
      "email_required",
      "account_unavailable",
      "unsupported_tenant",
      "unavailable",
      "something-new",
    ];
    const titles = new Set(results.map((result) => explain(result).title));
    expect(titles.size).toBe(results.length - 1);
    expect(explain("something-new")).toEqual(explain("failed"));
    expect(explain("unsupported_tenant").detail).toMatch(/IT administrator/);
  });
});
