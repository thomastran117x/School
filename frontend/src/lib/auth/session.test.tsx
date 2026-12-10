import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ApiError } from "@/lib/api/client";

import { refreshOnce } from "./session";

const fetchMock = vi.fn();

beforeEach(() => {
  fetchMock.mockReset();
  vi.stubGlobal("fetch", fetchMock);
});

afterEach(() => {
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
