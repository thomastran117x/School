import { apiRequest } from "@/lib/api/client";
import type { OAuthProvider, Role } from "@/lib/auth/types";

/** `GET /api/users/me`: the signed-in user's profile. */
export interface Profile {
  id: string;
  email: string | null;
  display_name: string;
  role: Role;
  email_verified: boolean;
  created_at: string;
}

/** `GET /api/users/me/sign-in-methods`. */
export interface SignInMethods {
  password: boolean;
  identities: { provider: OAuthProvider; linked_at: string }[];
}

export function getProfile(accessToken: string): Promise<Profile> {
  return apiRequest<Profile>("/api/users/me", { accessToken });
}

/** `PATCH /api/users/me`. Only the display name is editable. */
export function updateProfile(accessToken: string, displayName: string): Promise<Profile> {
  return apiRequest<Profile>("/api/users/me", {
    method: "PATCH",
    accessToken,
    body: { display_name: displayName },
  });
}

export function getSignInMethods(accessToken: string): Promise<SignInMethods> {
  return apiRequest<SignInMethods>("/api/users/me/sign-in-methods", { accessToken });
}

/** `DELETE /api/users/me/sign-in-methods/{provider}`. Needs a recent reauthentication. */
export function unlinkProvider(accessToken: string, provider: OAuthProvider): Promise<void> {
  return apiRequest<void>(`/api/users/me/sign-in-methods/${provider}`, {
    method: "DELETE",
    accessToken,
  });
}

/** `POST /api/auth/reauthenticate`: confirms the password before a sensitive action. */
export function reauthenticate(accessToken: string, password: string): Promise<void> {
  return apiRequest<void>("/api/auth/reauthenticate", {
    method: "POST",
    accessToken,
    body: { password },
  });
}

/** `DELETE /api/users/me`. Needs a recent reauthentication; clears the refresh cookie. */
export function deleteAccount(accessToken: string): Promise<void> {
  return apiRequest<void>("/api/users/me", {
    method: "DELETE",
    accessToken,
    body: { acknowledged: true },
  });
}
