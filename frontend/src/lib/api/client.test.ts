import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { API_BASE_URL, ApiError, apiRequest } from "./client";

const fetchMock = vi.fn();

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("apiRequest", () => {
  it("sends credentials, JSON, bearer and CSRF headers", async () => {
    fetchMock.mockResolvedValue(new Response(JSON.stringify({ ok: true }), { status: 200 }));

    const body = await apiRequest<{ ok: boolean }>("/api/x", {
      method: "POST",
      body: { a: 1 },
      accessToken: "tok",
      csrf: true,
    });

    expect(body).toEqual({ ok: true });
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe(`${API_BASE_URL}/api/x`);
    expect(init.credentials).toBe("include");
    expect(init.body).toBe('{"a":1}');
    expect(init.headers).toMatchObject({
      Authorization: "Bearer tok",
      "Content-Type": "application/json",
      "X-CSRF-Protection": "1",
    });
  });

  it("returns undefined for 204", async () => {
    fetchMock.mockResolvedValue(new Response(null, { status: 204 }));
    await expect(apiRequest("/api/x", { method: "POST" })).resolves.toBeUndefined();
  });

  it("translates the error envelope", async () => {
    fetchMock.mockResolvedValue(
      new Response(
        JSON.stringify({ error: { code: "invalid_credentials", message: "m", request_id: "r-1" } }),
        { status: 401 },
      ),
    );
    await expect(apiRequest("/api/x")).rejects.toMatchObject({
      kind: "http",
      status: 401,
      code: "invalid_credentials",
      requestId: "r-1",
    });
  });

  it("tolerates non-JSON error bodies", async () => {
    fetchMock.mockResolvedValue(
      new Response("<html>bad gateway</html>", {
        status: 502,
        headers: { "x-request-id": "proxy-id" },
      }),
    );
    await expect(apiRequest("/api/x")).rejects.toMatchObject({
      status: 502,
      code: null,
      requestId: "proxy-id",
    });
  });

  it("reports network failures separately", async () => {
    fetchMock.mockRejectedValue(new TypeError("Failed to fetch"));
    const error = await apiRequest("/api/x").catch((e: unknown) => e);
    expect(error).toBeInstanceOf(ApiError);
    expect(error).toMatchObject({ kind: "network", status: 0 });
  });
});
