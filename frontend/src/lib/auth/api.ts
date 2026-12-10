import { apiRequest } from "@/lib/api/client";

import type { TokenResponse } from "./types";

/** `POST /api/auth/login`. Sets the refresh cookie on success. */
export function login(email: string, password: string): Promise<TokenResponse> {
  return apiRequest<TokenResponse>("/api/auth/login", {
    method: "POST",
    body: { email, password },
  });
}

/** `POST /api/auth/refresh`. Rotates the refresh cookie. */
export function refresh(): Promise<TokenResponse> {
  return apiRequest<TokenResponse>("/api/auth/refresh", {
    method: "POST",
    csrf: true,
  });
}

/** `POST /api/auth/logout`. Revokes the session and clears the cookie. */
export function logout(): Promise<void> {
  return apiRequest<void>("/api/auth/logout", { method: "POST", csrf: true });
}
