/**
 * Typed HTTP client for the Rust API.
 *
 * Every request is sent with `credentials: "include"` so the browser attaches
 * the HttpOnly refresh cookie on `/api/auth/*`. Failures are translated in one
 * place into {@link ApiError}, so screens never parse error bodies themselves.
 */

/** Base URL of the API, inlined at build time. */
export const API_BASE_URL = (
  process.env.NEXT_PUBLIC_API_BASE_URL ?? "http://localhost:3000"
).replace(/\/+$/, "");

/** Header the API requires on cookie-authorized routes (CSRF protection). */
export const CSRF_HEADER = "X-CSRF-Protection";

/** One field-level validation failure from a `422` response. */
export interface ApiFieldError {
  /** Request field, e.g. `password`. */
  field: string;
  /** Stable rule code, e.g. `too_short`. */
  code: string;
  /** Client-safe message. */
  message: string;
}

/** A failed API call. */
export class ApiError extends Error {
  /** `network` when no response arrived; `http` for an error status. */
  readonly kind: "network" | "http";
  /** HTTP status, or 0 for network failures. */
  readonly status: number;
  /** Stable machine-readable code from the API, e.g. `invalid_credentials`. */
  readonly code: string | null;
  /** Request id to quote when reporting a problem. */
  readonly requestId: string | null;
  /** Field errors of a `422` response; empty otherwise. */
  readonly fields: ApiFieldError[];

  constructor(
    kind: "network" | "http",
    status: number,
    code: string | null,
    requestId: string | null,
    fields: ApiFieldError[] = [],
  ) {
    super(code ?? (kind === "network" ? "network_error" : `http_${status}`));
    this.name = "ApiError";
    this.kind = kind;
    this.status = status;
    this.code = code;
    this.requestId = requestId;
    this.fields = fields;
  }
}

/** Options for {@link apiRequest}. */
export interface RequestOptions {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  /** JSON body. */
  body?: unknown;
  /** Bearer access token, held in memory only. */
  accessToken?: string | null;
  /** Adds the CSRF header for cookie-authorized routes. */
  csrf?: boolean;
  signal?: AbortSignal;
}

/** The API's error envelope: `{"error": {"code", "message", "request_id"}}`. */
interface ErrorEnvelope {
  error?: { code?: unknown; request_id?: unknown; fields?: unknown };
}

/** Keeps only well-formed field errors from an untrusted body. */
function parseFields(value: unknown): ApiFieldError[] {
  if (!Array.isArray(value)) return [];
  return value.filter(
    (item): item is ApiFieldError =>
      typeof item === "object" &&
      item !== null &&
      typeof (item as ApiFieldError).field === "string" &&
      typeof (item as ApiFieldError).code === "string" &&
      typeof (item as ApiFieldError).message === "string",
  );
}

/**
 * Calls the API and returns the parsed JSON body, or `undefined` for 204.
 *
 * @throws {ApiError} for network failures and non-2xx responses.
 */
export async function apiRequest<T>(
  path: string,
  { method = "GET", body, accessToken, csrf, signal }: RequestOptions = {},
): Promise<T> {
  const headers: Record<string, string> = { Accept: "application/json" };
  if (body !== undefined) headers["Content-Type"] = "application/json";
  if (accessToken) headers.Authorization = `Bearer ${accessToken}`;
  if (csrf) headers[CSRF_HEADER] = "1";

  let response: Response;
  try {
    response = await fetch(`${API_BASE_URL}${path}`, {
      method,
      headers,
      body: body === undefined ? undefined : JSON.stringify(body),
      credentials: "include",
      cache: "no-store",
      signal,
    });
  } catch {
    throw new ApiError("network", 0, null, null);
  }

  if (!response.ok) {
    let code: string | null = null;
    let fields: ApiFieldError[] = [];
    let requestId = response.headers.get("x-request-id");
    try {
      const envelope = (await response.json()) as ErrorEnvelope;
      if (typeof envelope.error?.code === "string") code = envelope.error.code;
      if (typeof envelope.error?.request_id === "string") {
        requestId = envelope.error.request_id;
      }
      fields = parseFields(envelope.error?.fields);
    } catch {
      // Non-JSON error bodies (for example from a proxy) keep code = null.
    }
    throw new ApiError("http", response.status, code, requestId, fields);
  }

  if (response.status === 204) return undefined as T;
  return (await response.json()) as T;
}
