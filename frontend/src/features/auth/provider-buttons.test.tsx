import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, describe, expect, it, vi } from "vitest";

import { CSRF_HEADER } from "@/lib/api/client";
import { enabledProviders } from "@/lib/auth/providers";
import { apiError, json, mockApi } from "@/test/api-mock";

import { ProviderButtons, navigation } from "./provider-buttons";

afterEach(() => {
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("ProviderButtons", () => {
  it("starts the flow on the API, then navigates to the provider", async () => {
    const assign = vi.spyOn(navigation, "assign").mockImplementation(() => {});
    const api = mockApi({
      "/api/auth/oauth/google/start": () =>
        json(200, { authorization_url: "https://accounts.example/auth?state=s" }),
    });
    const user = userEvent.setup();
    render(<ProviderButtons providers={["google", "microsoft"]} />);

    await user.click(screen.getByRole("button", { name: "Continue with Google" }));

    expect(assign).toHaveBeenCalledWith("https://accounts.example/auth?state=s");
    const [, init] = api.callsTo("/api/auth/oauth/google/start")[0];
    expect((init?.headers as Record<string, string>)[CSRF_HEADER]).toBe("1");
    expect(init?.credentials).toBe("include");
    expect(api.bodyOf("/api/auth/oauth/google/start")).toEqual({ intent: "signin" });
    expect(screen.getByRole("button", { name: "Opening Google…" })).toBeDisabled();
  });

  it("sends the access token for account intents", async () => {
    vi.spyOn(navigation, "assign").mockImplementation(() => {});
    const api = mockApi({
      "/api/auth/oauth/microsoft/start": () => json(200, { authorization_url: "https://x" }),
    });
    const user = userEvent.setup();
    render(
      <ProviderButtons
        providers={["microsoft"]}
        intent="reauthenticate"
        accessToken="a.b.c"
        label={(name) => `Confirm with ${name}`}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Confirm with Microsoft" }));

    const [, init] = api.callsTo("/api/auth/oauth/microsoft/start")[0];
    expect((init?.headers as Record<string, string>).Authorization).toBe("Bearer a.b.c");
    expect(api.bodyOf("/api/auth/oauth/microsoft/start")).toEqual({ intent: "reauthenticate" });
  });

  it("explains an unavailable provider and re-enables the buttons", async () => {
    const assign = vi.spyOn(navigation, "assign");
    mockApi({ "/api/auth/oauth/google/start": () => apiError(404, "not_found") });
    const user = userEvent.setup();
    render(<ProviderButtons providers={["google"]} />);

    await user.click(screen.getByRole("button", { name: "Continue with Google" }));

    expect(await screen.findByRole("alert")).toHaveTextContent(
      "Google sign-in isn't available right now.",
    );
    expect(screen.getByRole("button", { name: "Continue with Google" })).toBeEnabled();
    expect(assign).not.toHaveBeenCalled();
  });

  it("renders nothing without configured providers", () => {
    const { container } = render(<ProviderButtons providers={[]} />);
    expect(container).toBeEmptyDOMElement();
  });
});

describe("enabledProviders", () => {
  it("keeps known providers once, in order", () => {
    expect(enabledProviders(" Microsoft, google,github,google ")).toEqual(["microsoft", "google"]);
    expect(enabledProviders("")).toEqual([]);
    expect(enabledProviders(undefined)).toEqual([]);
  });
});
