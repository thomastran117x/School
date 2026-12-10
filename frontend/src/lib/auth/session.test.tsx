import { act, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "@/lib/api/client";

import { refreshOnce, SessionProvider, useSession, type SessionContextValue } from "./session";
import type { TokenResponse } from "./types";

const fetchMock = vi.fn();

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

const response = (status: number, body: unknown) =>
  new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });

describe("refreshOnce", () => {
  it("shares one request between concurrent callers", async () => {
    let release: (value: Response) => void = () => {};
    fetchMock.mockReturnValue(new Promise<Response>((resolve) => (release = resolve)));

    const first = refreshOnce();
    const second = refreshOnce();
    release(response(200, { access_token: "t", token_type: "Bearer", expires_in: 900 }));

    await expect(first).resolves.toMatchObject({ access_token: "t" });
    await expect(second).resolves.toMatchObject({ access_token: "t" });
    expect(fetchMock).toHaveBeenCalledTimes(1);
  });

  it("allows a new request once the previous one settled", async () => {
    fetchMock.mockResolvedValue(response(401, { error: { code: "unauthorized" } }));
    await refreshOnce();
    await refreshOnce();
    expect(fetchMock).toHaveBeenCalledTimes(2);
  });

  it("treats 401 as no session and other failures as errors", async () => {
    fetchMock.mockResolvedValueOnce(response(401, { error: { code: "unauthorized" } }));
    await expect(refreshOnce()).resolves.toBeNull();

    fetchMock.mockResolvedValueOnce(
      response(503, { error: { code: "service_unavailable", request_id: "r1" } }),
    );
    const failure = await refreshOnce().catch((error: unknown) => error);
    expect(failure).toBeInstanceOf(ApiError);
    expect(failure).toMatchObject({ status: 503, code: "service_unavailable" });
  });
});

const tokens = (token: string, expiresIn = 120): TokenResponse => ({
  access_token: token,
  token_type: "Bearer",
  expires_in: expiresIn,
  user: {
    id: "0190b6a4-0000-7000-8000-000000000001",
    email: "ada@example.com",
    display_name: "Ada",
    role: "STUDENT",
    email_verified: false,
  },
});

/** Renders the provider and returns a handle on its latest context value. */
function renderSession() {
  const session: { current: SessionContextValue | null } = { current: null };
  function Probe() {
    session.current = useSession();
    return null;
  }
  render(
    <SessionProvider>
      <Probe />
    </SessionProvider>,
  );
  return session as { current: SessionContextValue };
}

const pathOf = (call: unknown[]) => new URL(String(call[0])).pathname;
const callsTo = (path: string) => fetchMock.mock.calls.filter((call) => pathOf(call) === path);

describe("SessionProvider", () => {
  it("renews the access token before every expiry, not just the first", async () => {
    vi.useFakeTimers();
    let issued = 0;
    fetchMock.mockImplementation(() =>
      Promise.resolve(response(200, tokens(`renewed-${++issued}`))),
    );
    const session = renderSession();
    act(() => session.current.signIn(tokens("initial")));

    // expires_in 120 s with a 60 s leeway: a renewal every 60 s.
    for (const expected of ["renewed-1", "renewed-2", "renewed-3"]) {
      await act(() => vi.advanceTimersByTimeAsync(60_000));
      expect(session.current.getAccessToken()).toBe(expected);
    }
    expect(callsTo("/api/auth/refresh")).toHaveLength(3);
  });

  it("does not let an older refresh undo a newer password sign-in", async () => {
    let releaseRefresh: (value: Response) => void = () => {};
    fetchMock.mockImplementation((input: RequestInfo | URL) => {
      const path = new URL(String(input)).pathname;
      if (path === "/api/auth/refresh") {
        return new Promise<Response>((resolve) => (releaseRefresh = resolve));
      }
      return Promise.resolve(response(200, tokens("from-login")));
    });
    const session = renderSession();

    let restored: Promise<unknown> = Promise.resolve();
    act(() => {
      restored = session.current.restore();
    });
    let signedIn: Promise<unknown> = Promise.resolve();
    act(() => {
      signedIn = session.current.signInWithPassword("ada@example.com", "pw");
    });
    await act(() => Promise.resolve());
    expect(callsTo("/api/auth/login")).toHaveLength(0);

    // The slow refresh finds no session (401) only after login was requested.
    await act(async () => {
      releaseRefresh(response(401, { error: { code: "unauthorized" } }));
      await restored;
      await signedIn;
    });

    expect(callsTo("/api/auth/login")).toHaveLength(1);
    const refreshOrder = fetchMock.mock.calls.findIndex((c) => pathOf(c) === "/api/auth/refresh");
    const loginOrder = fetchMock.mock.calls.findIndex((c) => pathOf(c) === "/api/auth/login");
    expect(refreshOrder).toBeLessThan(loginOrder);
    expect(session.current.status).toBe("authenticated");
    expect(session.current.getAccessToken()).toBe("from-login");
  });

  it("ignores a refresh result that completes after sign-out", async () => {
    let releaseRefresh: (value: Response) => void = () => {};
    fetchMock.mockImplementation((input: RequestInfo | URL) => {
      const path = new URL(String(input)).pathname;
      if (path === "/api/auth/refresh") {
        return new Promise<Response>((resolve) => (releaseRefresh = resolve));
      }
      return Promise.resolve(new Response(null, { status: 204 }));
    });
    const session = renderSession();

    let restored: Promise<unknown> = Promise.resolve();
    act(() => {
      restored = session.current.restore();
    });
    await act(() => session.current.signOut());
    await act(async () => {
      releaseRefresh(response(200, tokens("stale")));
      await restored;
    });

    expect(session.current.status).toBe("anonymous");
    expect(session.current.getAccessToken()).toBeNull();
  });
});
