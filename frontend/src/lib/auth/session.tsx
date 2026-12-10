"use client";

/**
 * Client session state.
 *
 * - The access token lives only in memory (a ref in this provider). It is
 *   never written to localStorage, sessionStorage, a cookie or the URL, so a
 *   reload loses it and {@link SessionContextValue.restore} gets a new one.
 * - The refresh token never reaches JavaScript: it is an HttpOnly cookie the
 *   API sets and rotates.
 * - Refresh is single-flight within a tab and, where the Web Locks API exists,
 *   across tabs. The API treats a second use of a spent refresh token as theft
 *   and revokes the session, so two tabs must never refresh concurrently.
 */

import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ReactNode,
} from "react";

import { ApiError } from "@/lib/api/client";

import * as authApi from "./api";
import type { SessionUser, TokenResponse } from "./types";

/** Refresh this long before the access token expires. */
const REFRESH_LEEWAY_SECONDS = 60;
/** Web Locks name shared by every tab of this origin. */
const REFRESH_LOCK = "school-auth-refresh";

/** `unknown` until a sign-in or restore attempt has settled. */
export type SessionStatus = "unknown" | "authenticated" | "anonymous";

/** Value exposed by {@link useSession}. */
export interface SessionContextValue {
  status: SessionStatus;
  user: SessionUser | null;
  /** The current access token, for `Authorization: Bearer`. */
  getAccessToken: () => string | null;
  /** Stores the result of a successful login. */
  signIn: (response: TokenResponse) => void;
  /**
   * Tries to resume a session from the refresh cookie.
   *
   * Resolves to the user, or `null` when there is no valid session (401).
   * Rejects with {@link ApiError} for outages, so callers can keep the user
   * on the page instead of treating them as signed out.
   */
  restore: () => Promise<SessionUser | null>;
  /** Ends the session on the server and forgets it locally. */
  signOut: () => Promise<void>;
}

const SessionContext = createContext<SessionContextValue | null>(null);

let inflight: Promise<TokenResponse | null> | null = null;

/**
 * Calls `POST /api/auth/refresh` at most once at a time.
 *
 * Concurrent callers in this tab share one request; other tabs wait for the
 * cross-tab lock and then refresh with the already rotated cookie.
 */
export function refreshOnce(): Promise<TokenResponse | null> {
  inflight ??= withRefreshLock(async () => {
    try {
      return await authApi.refresh();
    } catch (error) {
      if (error instanceof ApiError && error.status === 401) return null;
      throw error;
    }
  }).finally(() => {
    inflight = null;
  });
  return inflight;
}

async function withRefreshLock<T>(work: () => Promise<T>): Promise<T> {
  if (typeof navigator !== "undefined" && navigator.locks?.request) {
    // The lock resolves with the callback's own result.
    return await navigator.locks.request(REFRESH_LOCK, work);
  }
  return work();
}

/** Provides session state to the app. */
export function SessionProvider({ children }: { children: ReactNode }) {
  const [status, setStatus] = useState<SessionStatus>("unknown");
  const [user, setUser] = useState<SessionUser | null>(null);
  const [expiresIn, setExpiresIn] = useState<number | null>(null);
  const accessToken = useRef<string | null>(null);

  const apply = useCallback((response: TokenResponse | null) => {
    accessToken.current = response?.access_token ?? null;
    setUser(response?.user ?? null);
    setExpiresIn(response?.expires_in ?? null);
    setStatus(response ? "authenticated" : "anonymous");
  }, []);

  const restore = useCallback(async () => {
    const response = await refreshOnce();
    apply(response);
    return response?.user ?? null;
  }, [apply]);

  const signOut = useCallback(async () => {
    try {
      await authApi.logout();
    } finally {
      apply(null);
    }
  }, [apply]);

  // Renew the access token shortly before it expires.
  useEffect(() => {
    if (expiresIn === null) return;
    const delay = Math.max(expiresIn - REFRESH_LEEWAY_SECONDS, 5) * 1000;
    const timer = window.setTimeout(() => {
      refreshOnce()
        .then(apply)
        .catch(() => {
          // Outage: keep the current token; the next request or reload retries.
        });
    }, delay);
    return () => window.clearTimeout(timer);
  }, [expiresIn, apply]);

  const value = useMemo<SessionContextValue>(
    () => ({
      status,
      user,
      getAccessToken: () => accessToken.current,
      signIn: apply,
      restore,
      signOut,
    }),
    [status, user, apply, restore, signOut],
  );

  return <SessionContext value={value}>{children}</SessionContext>;
}

/** Reads the session. Must be used inside {@link SessionProvider}. */
export function useSession(): SessionContextValue {
  const session = useContext(SessionContext);
  if (!session) throw new Error("useSession must be used inside <SessionProvider>");
  return session;
}
