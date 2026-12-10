import { vi } from "vitest";

/** A mocked API route: receives the request init, returns the response. */
export type Handler = (init: RequestInit) => Promise<Response>;

/** A JSON response. */
export const json = (status: number, body: unknown, headers: Record<string, string> = {}) =>
  Promise.resolve(
    new Response(JSON.stringify(body), {
      status,
      headers: { "Content-Type": "application/json", ...headers },
    }),
  );

/** An empty `204`. */
export const noContent = () => Promise.resolve(new Response(null, { status: 204 }));

/** The API's error envelope. */
export const apiError = (
  status: number,
  code: string,
  requestId = "req-123",
  fields?: { field: string; code: string; message: string }[],
) => json(status, { error: { code, message: "x", request_id: requestId, fields } });

/**
 * Replaces `fetch` with a router over `handlers` keyed by path. Unexpected
 * paths throw, so a test fails loudly on a request it did not plan for.
 */
export function mockApi(handlers: Record<string, Handler>) {
  const fetchMock = vi.fn((input: RequestInfo | URL, init: RequestInit = {}) => {
    const path = new URL(String(input)).pathname;
    const handler = handlers[path];
    if (!handler) throw new Error(`unexpected request to ${path}`);
    return handler(init);
  });
  vi.stubGlobal("fetch", fetchMock);
  return {
    fetchMock,
    /** Calls made to `path`, as `[url, init]` pairs. */
    callsTo: (path: string) =>
      fetchMock.mock.calls.filter(([input]) => new URL(String(input)).pathname === path),
    /** Parsed JSON body of the `index`th call to `path`. */
    bodyOf: (path: string, index = 0) => {
      const call = fetchMock.mock.calls.filter(
        ([input]) => new URL(String(input)).pathname === path,
      )[index];
      return JSON.parse(String(call[1]?.body ?? "null"));
    },
  };
}
