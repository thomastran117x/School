/** Global role of a user, as returned by the API. */
export type Role = "STUDENT" | "INSTRUCTOR" | "ADMIN";

/** The signed-in user, from the login and refresh responses. */
export interface SessionUser {
  id: string;
  email: string | null;
  display_name: string;
  role: Role;
  email_verified: boolean;
}

/**
 * Body of `POST /api/auth/login` and `POST /api/auth/refresh`.
 *
 * The refresh token is never part of it; it lives only in an HttpOnly cookie.
 */
export interface TokenResponse {
  access_token: string;
  token_type: "Bearer";
  expires_in: number;
  user: SessionUser;
}

/** OpenID Connect providers, by the slug used in API routes. */
export type OAuthProvider = "google" | "microsoft";

/**
 * What a provider sign-in is for: `signin`, `reauthenticate` (confirm identity
 * before a sensitive action) or `link` (add the provider to the signed-in account).
 */
export type OAuthIntent = "signin" | "reauthenticate" | "link";

/** Where each role lands after signing in. UI routing only; the API authorizes. */
export function roleHome(role: Role): "/admin" | "/student" {
  return role === "ADMIN" ? "/admin" : "/student";
}
