import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { Profile, SignInMethods } from "@/lib/account/api";
import { SessionProvider } from "@/lib/auth/session";
import type { TokenResponse } from "@/lib/auth/types";
import { apiError, json, mockApi, noContent, type Handler } from "@/test/api-mock";

import { navigation } from "../auth/provider-buttons";
import { AccountSettings } from "./account-settings";

const router = { replace: vi.fn(), push: vi.fn(), prefetch: vi.fn() };
let searchParams = new URLSearchParams();

vi.mock("next/navigation", () => ({
  useRouter: () => router,
  useSearchParams: () => searchParams,
}));

const profile: Profile = {
  id: "0190b6a4-0000-7000-8000-000000000001",
  email: "ada@example.com",
  display_name: "Ada",
  role: "STUDENT",
  email_verified: false,
  created_at: "2026-12-01T10:00:00+00:00",
};

const tokens: TokenResponse = {
  access_token: "header.claims.signature",
  token_type: "Bearer",
  expires_in: 900,
  user: {
    id: profile.id,
    email: profile.email,
    display_name: profile.display_name,
    role: "STUDENT",
    email_verified: false,
  },
};

const withPassword: SignInMethods = {
  password: true,
  identities: [{ provider: "google", linked_at: "2026-12-02T10:00:00+00:00" }],
};

const googleOnly: SignInMethods = {
  password: false,
  identities: [{ provider: "google", linked_at: "2026-12-02T10:00:00+00:00" }],
};

function setup(methods: SignInMethods, extra: Record<string, Handler> = {}) {
  const api = mockApi({
    "/api/auth/refresh": () => json(200, tokens),
    "/api/users/me": (init) =>
      init.method === "PATCH"
        ? json(200, { ...profile, ...JSON.parse(String(init.body)) })
        : json(200, profile),
    "/api/users/me/sign-in-methods": () => json(200, methods),
    ...extra,
  });
  const user = userEvent.setup();
  render(
    <SessionProvider>
      <AccountSettings />
    </SessionProvider>,
  );
  return { api, user };
}

beforeEach(() => {
  searchParams = new URLSearchParams();
  router.replace.mockReset();
  window.sessionStorage.clear();
});

afterEach(() => {
  vi.unstubAllGlobals();
  vi.unstubAllEnvs();
  vi.restoreAllMocks();
});

describe("AccountSettings", () => {
  it("shows the server's profile, verification status and sign-in methods", async () => {
    setup(withPassword);

    expect(await screen.findByRole("heading", { name: "Profile" })).toBeInTheDocument();
    expect(screen.getByText("ada@example.com")).toBeInTheDocument();
    expect(screen.getByText("Not confirmed yet")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Send a new link" })).toBeInTheDocument();
    expect(screen.getByLabelText("Name")).toHaveValue("Ada");
    expect(screen.getByRole("link", { name: "Reset password" })).toHaveAttribute(
      "href",
      "/forgot-password?email=ada%40example.com",
    );
    expect(screen.getByRole("button", { name: "Remove Google" })).toBeEnabled();
  });

  it("sends anonymous visitors to sign in", async () => {
    mockApi({ "/api/auth/refresh": () => apiError(401, "unauthorized") });
    render(
      <SessionProvider>
        <AccountSettings />
      </SessionProvider>,
    );
    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/login?reason=expired"));
  });

  it("keeps the user here when the session can't be checked, and recovers", async () => {
    let outage = true;
    searchParams = new URLSearchParams("oauth=reauthenticated");
    window.sessionStorage.setItem(
      "school.account.pending-action",
      JSON.stringify({ kind: "delete" }),
    );
    const { user } = setup(withPassword, {
      "/api/auth/refresh": () =>
        outage ? apiError(503, "rate_limit_unavailable") : json(200, tokens),
    });

    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(router.replace).not.toHaveBeenCalled();

    outage = false;
    await user.click(screen.getByRole("button", { name: "Try again" }));
    expect(await screen.findByRole("heading", { name: "Profile" })).toBeInTheDocument();
    expect(await screen.findByRole("button", { name: "Delete my account" })).toBeInTheDocument();
    expect(router.replace).not.toHaveBeenCalled();
  });

  it("does not treat an outage while renewing the token as a sign-out", async () => {
    let expired = false;
    const { user } = setup(withPassword, {
      "/api/auth/refresh": () =>
        expired ? Promise.reject(new TypeError("network")) : json(200, tokens),
      "/api/users/me": (init) =>
        init.method === "PATCH" ? apiError(401, "unauthorized") : json(200, profile),
    });
    const save = await screen.findByRole("button", { name: "Save profile" });
    expired = true;
    await user.click(save);

    expect(await screen.findByRole("alert")).toBeInTheDocument();
    expect(router.replace).not.toHaveBeenCalled();
  });

  it("saves the trimmed name and confirms only after the server answers", async () => {
    const { api, user } = setup(withPassword);
    const name = await screen.findByLabelText("Name");
    await user.clear(name);
    await user.type(name, "  Ada Lovelace  ");
    await user.click(screen.getByRole("button", { name: "Save profile" }));

    expect(await screen.findByText("Your profile was saved.")).toBeInTheDocument();
    const patch = api.callsTo("/api/users/me").find(([, init]) => init?.method === "PATCH");
    expect(JSON.parse(String(patch?.[1]?.body))).toEqual({ display_name: "Ada Lovelace" });
    expect(name).toHaveValue("Ada Lovelace");
  });

  it("shows the API's validation error for the name", async () => {
    const { api, user } = setup(withPassword, {
      "/api/users/me": (init) =>
        init.method === "PATCH"
          ? apiError(422, "validation_failed", "r", [
              { field: "display_name", code: "length", message: "must be 1 to 120 characters" },
            ])
          : json(200, profile),
    });
    await user.click(await screen.findByRole("button", { name: "Save profile" }));
    expect(await screen.findByText("Must be 1 to 120 characters.")).toBeInTheDocument();
    expect(api.callsTo("/api/users/me").some(([, init]) => init?.method === "PATCH")).toBe(true);
  });

  it("never offers to remove the only way to sign in", async () => {
    setup(googleOnly);
    const remove = await screen.findByRole("button", { name: "Remove Google" });
    expect(remove).toBeDisabled();
    expect(screen.getByText(/This is your only way to sign in/)).toBeInTheDocument();
  });

  it("deletes the account after the password and acknowledgement, then signs out", async () => {
    let finishDelete: (value: Response) => void = () => {};
    const { api, user } = setup(withPassword, {
      "/api/auth/reauthenticate": (init) =>
        JSON.parse(String(init.body)).password === "correct horse battery"
          ? noContent()
          : apiError(401, "invalid_credentials"),
    });
    const deletion = new Promise<Response>((resolve) => {
      finishDelete = resolve;
    });
    const original = api.fetchMock.getMockImplementation();
    api.fetchMock.mockImplementation((input, init = {}) => {
      if (new URL(String(input)).pathname === "/api/users/me" && init.method === "DELETE") {
        return deletion;
      }
      return original!(input, init);
    });

    await user.click(await screen.findByRole("button", { name: "Delete account…" }));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText("For your security, confirm it's you first.")).toBeVisible();

    await user.type(within(dialog).getByLabelText("Current password"), "wrong password");
    await user.click(within(dialog).getByRole("button", { name: "Confirm" }));
    expect(await within(dialog).findByText("That password is incorrect.")).toBeInTheDocument();
    expect(api.callsTo("/api/auth/refresh")).toHaveLength(1);

    await user.type(within(dialog).getByLabelText("Current password"), "correct horse battery");
    await user.click(within(dialog).getByRole("button", { name: "Confirm" }));
    const confirm = await within(dialog).findByRole("button", { name: "Delete my account" });
    expect(confirm).toBeDisabled();
    await user.click(within(dialog).getByRole("checkbox"));
    await user.click(confirm);

    expect(await within(dialog).findByRole("button", { name: "Deleting…" })).toBeDisabled();
    expect(router.replace).not.toHaveBeenCalled();

    finishDelete(new Response(null, { status: 204 }));
    await waitFor(() =>
      expect(router.replace).toHaveBeenCalledWith("/login?reason=account-deleted"),
    );
    const deleteCall = api.fetchMock.mock.calls.find(([, init]) => init?.method === "DELETE");
    expect(JSON.parse(String(deleteCall?.[1]?.body))).toEqual({ acknowledged: true });
  });

  it("asks for the identity again when the server wants a fresh confirmation", async () => {
    const { api, user } = setup(withPassword, {
      "/api/auth/reauthenticate": () => noContent(),
    });
    const original = api.fetchMock.getMockImplementation();
    api.fetchMock.mockImplementation((input, init = {}) =>
      new URL(String(input)).pathname === "/api/users/me" && init.method === "DELETE"
        ? apiError(403, "reauthentication_required")
        : original!(input, init),
    );

    await user.click(await screen.findByRole("button", { name: "Delete account…" }));
    const dialog = screen.getByRole("dialog");
    await user.type(within(dialog).getByLabelText("Current password"), "correct horse battery");
    await user.click(within(dialog).getByRole("button", { name: "Confirm" }));
    await user.click(await within(dialog).findByRole("checkbox"));
    await user.click(within(dialog).getByRole("button", { name: "Delete my account" }));

    expect(await within(dialog).findByLabelText("Current password")).toBeInTheDocument();
    expect(router.replace).not.toHaveBeenCalled();
  });

  it("confirms password-less accounts with a provider and resumes afterwards", async () => {
    const assign = vi.spyOn(navigation, "assign").mockImplementation(() => {});
    const { api, user } = setup(googleOnly, {
      "/api/auth/oauth/google/start": () => json(200, { authorization_url: "https://idp/x" }),
    });

    await user.click(await screen.findByRole("button", { name: "Delete account…" }));
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Confirm with Google" }),
    );

    expect(assign).toHaveBeenCalledWith("https://idp/x");
    expect(api.bodyOf("/api/auth/oauth/google/start")).toEqual({ intent: "reauthenticate" });
    expect(window.sessionStorage.getItem("school.account.pending-action")).toBe(
      JSON.stringify({ kind: "delete" }),
    );
  });

  it("renews an expired token before a provider confirmation", async () => {
    const assign = vi.spyOn(navigation, "assign").mockImplementation(() => {});
    let refreshes = 0;
    const { api, user } = setup(googleOnly, {
      "/api/auth/refresh": () =>
        json(200, { ...tokens, access_token: `token-${(refreshes += 1)}` }),
      "/api/auth/oauth/google/start": (init) =>
        (init.headers as Record<string, string>).Authorization === "Bearer token-2"
          ? json(200, { authorization_url: "https://idp/x" })
          : apiError(401, "unauthorized"),
    });

    await user.click(await screen.findByRole("button", { name: "Delete account…" }));
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Confirm with Google" }),
    );

    await waitFor(() => expect(assign).toHaveBeenCalledWith("https://idp/x"));
    expect(api.callsTo("/api/auth/oauth/google/start")).toHaveLength(2);
  });

  it("goes to sign-in when a provider confirmation finds the session ended", async () => {
    const assign = vi.spyOn(navigation, "assign").mockImplementation(() => {});
    let ended = false;
    const { user } = setup(googleOnly, {
      "/api/auth/refresh": () => (ended ? apiError(401, "unauthorized") : json(200, tokens)),
      "/api/auth/oauth/google/start": () => apiError(401, "unauthorized"),
    });
    await user.click(await screen.findByRole("button", { name: "Delete account…" }));
    ended = true;
    await user.click(
      within(screen.getByRole("dialog")).getByRole("button", { name: "Confirm with Google" }),
    );

    await waitFor(() => expect(router.replace).toHaveBeenCalledWith("/login?reason=expired"));
    expect(screen.queryByRole("alert")).not.toBeInTheDocument();
    expect(assign).not.toHaveBeenCalled();
  });

  it("explains a provider sign-in that wasn't fresh", async () => {
    searchParams = new URLSearchParams("oauth=fresh_login_required");
    setup(googleOnly);
    expect(await screen.findByRole("alert")).toHaveTextContent("Sign out of Google or Microsoft");
  });

  it("opens the deletion confirmation after returning from the provider", async () => {
    window.sessionStorage.setItem(
      "school.account.pending-action",
      JSON.stringify({ kind: "delete" }),
    );
    searchParams = new URLSearchParams("oauth=reauthenticated");
    setup(googleOnly);

    expect(
      await within(await screen.findByRole("dialog")).findByRole("button", {
        name: "Delete my account",
      }),
    ).toBeInTheDocument();
    expect(window.sessionStorage.getItem("school.account.pending-action")).toBeNull();
  });

  it("reports link results from the provider round trip", async () => {
    searchParams = new URLSearchParams("oauth=linked");
    setup(withPassword);
    expect(
      await screen.findByText("The sign-in method was added to your account."),
    ).toBeInTheDocument();
  });

  it("explains a refused unlink of the last method", async () => {
    const { user } = setup(withPassword, {
      "/api/auth/reauthenticate": () => noContent(),
      "/api/users/me/sign-in-methods/google": () => apiError(409, "last_sign_in_method"),
    });
    await user.click(await screen.findByRole("button", { name: "Remove Google" }));
    const dialog = screen.getByRole("dialog");
    await user.type(within(dialog).getByLabelText("Current password"), "correct horse battery");
    await user.click(within(dialog).getByRole("button", { name: "Confirm" }));
    expect(await within(dialog).findByText("This is your only way to sign in.")).toBeInTheDocument();
  });
});
