"use client";

import { useRouter } from "next/navigation";
import { useCallback } from "react";

import { ApiError } from "@/lib/api/client";
import { useSession } from "@/lib/auth/session";

/** Thrown after redirecting to sign-in; callers can ignore it. */
export class SessionEnded extends Error {
  constructor() {
    super("session ended");
    this.name = "SessionEnded";
  }
}

/**
 * Runs an authenticated API call with the in-memory access token.
 *
 * A `401 unauthorized` gets one silent refresh and one retry; if the session cannot be
 * restored, the user is sent to sign in and {@link SessionEnded} is thrown. When the
 * refresh fails because of an outage the session may still be valid, so that error is
 * thrown instead and the user stays on the page.
 */
export function useAuthed() {
  const router = useRouter();
  const { getAccessToken, restore } = useSession();

  return useCallback(
    async <T,>(call: (accessToken: string) => Promise<T>): Promise<T> => {
      const ended = () => {
        router.replace("/login?reason=expired");
        return new SessionEnded();
      };
      let token = getAccessToken();
      if (!token) {
        if (!(await restore())) throw ended();
        token = getAccessToken();
        if (!token) throw ended();
      }
      try {
        return await call(token);
      } catch (error) {
        // Only an expired or rejected token means the session needs renewing; a
        // wrong password (`invalid_credentials`) is the caller's to handle.
        if (!(error instanceof ApiError) || error.status !== 401 || error.code !== "unauthorized") {
          throw error;
        }
        if (!(await restore())) throw ended();
        const renewed = getAccessToken();
        if (!renewed) throw ended();
        return call(renewed);
      }
    },
    [getAccessToken, restore, router],
  );
}
