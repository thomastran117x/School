import { apiRequest } from "@/lib/api/client";

import type { OAuthIntent, OAuthProvider, TokenResponse } from "./types";

/** New account details for {@link signup}. */
export interface SignupRequest {
  email: string;
  password: string;
  display_name: string;
}

/**
 * `POST /api/auth/signup`. Always `202` for a valid request, whether or not the
 * address is already registered; the server emails the owner either way.
 */
export function signup(request: SignupRequest): Promise<{ status: string }> {
  return apiRequest<{ status: string }>("/api/auth/signup", {
    method: "POST",
    body: request,
  });
}

/** `POST /api/auth/verify-email`. Redeems a verification link's token. */
export function verifyEmail(token: string): Promise<void> {
  return apiRequest<void>("/api/auth/verify-email", { method: "POST", body: { token } });
}

/** `POST /api/auth/resend-verification`. The same `202` for every address. */
export async function resendVerification(email: string): Promise<void> {
  await apiRequest<unknown>("/api/auth/resend-verification", {
    method: "POST",
    body: { email },
  });
}

/** `POST /api/auth/forgot-password`. The same `202` for every address. */
export async function forgotPassword(email: string): Promise<void> {
  await apiRequest<unknown>("/api/auth/forgot-password", { method: "POST", body: { email } });
}

/** `POST /api/auth/reset-password`. Ends every session of the account. */
export function resetPassword(token: string, password: string): Promise<void> {
  return apiRequest<void>("/api/auth/reset-password", {
    method: "POST",
    body: { token, password },
  });
}

/**
 * `POST /api/auth/oauth/{provider}/start`. Returns the provider URL to navigate
 * to; the API sets a short-lived binding cookie. `reauthenticate` and `link`
 * need the access token.
 */
export function startOAuth(
  provider: OAuthProvider,
  intent: OAuthIntent,
  accessToken?: string | null,
): Promise<{ authorization_url: string }> {
  return apiRequest<{ authorization_url: string }>(`/api/auth/oauth/${provider}/start`, {
    method: "POST",
    body: { intent },
    csrf: true,
    accessToken,
  });
}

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
