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
 * - Refresh and password sign-in run one at a time. Otherwise a slow refresh
 *   could answer 401 after a login and clear its new cookie and session.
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
   * Signs in with email and password and stores the session.
   *
   * Waits for any refresh in progress (in this tab or, with Web Locks, another
   * one) before sending the login, so an older refresh cannot undo it.
   *
   * @throws {ApiError} when the API rejects the attempt or is unreachable.
   */
  signInWithPassword: (email: string, password: string) => Promise<SessionUser>;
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
  /**
   * Forgets the session locally without calling the API, for when the server
   * has already ended it (for example after account deletion).
   */
  forget: () => void;
  /** Replaces the signed-in user's details after the server changed them. */
  updateUser: (user: SessionUser) => void;
}

const SessionContext = createContext<SessionContextValue | null>(null);

let inflight: Promise<TokenResponse | null> | null = null;
/** Tail of the queue that runs refresh and sign-in strictly one at a time. */
let queue: Promise<unknown> = Promise.resolve();

/** Runs `work` after every earlier queued call, under the cross-tab lock. */
function exclusive<T>(work: () => Promise<T>): Promise<T> {
  const run = queue.then(() => withRefreshLock(work));
  queue = run.catch(() => undefined);
  return run;
}

/**
 * Calls `POST /api/auth/refresh` at most once at a time.
 *
 * Concurrent callers in this tab share one request; other tabs wait for the
 * cross-tab lock and then refresh with the already rotated cookie.
 */
export function refreshOnce(): Promise<TokenResponse | null> {
  inflight ??= exclusive(async () => {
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
  // Absolute expiry (ms since epoch). It differs for every issued token, so
  // the renewal timer below re-arms after each successful refresh.
  const [expiresAt, setExpiresAt] = useState<number | null>(null);
  const accessToken = useRef<string | null>(null);
  // Bumped by every sign-in and sign-out; a refresh result is applied only if
  // no newer change happened while it was in flight.
  const generation = useRef(0);

  const apply = useCallback((response: TokenResponse | null) => {
    accessToken.current = response?.access_token ?? null;
    setUser(response?.user ?? null);
    setExpiresAt(response ? Date.now() + response.expires_in * 1000 : null);
    setStatus(response ? "authenticated" : "anonymous");
  }, []);

  const signIn = useCallback(
    (response: TokenResponse) => {
      generation.current += 1;
      apply(response);
    },
    [apply],
  );

  /** Refreshes and applies the result unless a newer sign-in or sign-out won. */
  const refreshAndApply = useCallback(async () => {
    const started = generation.current;
    const response = await refreshOnce();
    if (generation.current === started) apply(response);
    return response;
  }, [apply]);

  const restore = useCallback(async () => {
    const response = await refreshAndApply();
    return response?.user ?? null;
  }, [refreshAndApply]);

  const signInWithPassword = useCallback(
    async (email: string, password: string) => {
      const response = await exclusive(() => authApi.login(email, password));
      signIn(response);
      return response.user;
    },
    [signIn],
  );

  const signOut = useCallback(async () => {
    generation.current += 1;
    try {
      await authApi.logout();
    } finally {
      apply(null);
    }
  }, [apply]);

  const forget = useCallback(() => {
    generation.current += 1;
    apply(null);
  }, [apply]);

  const updateUser = useCallback((next: SessionUser) => {
    setUser((current) => (current && current.id === next.id ? next : current));
  }, []);

  // Renew the access token shortly before it expires, after every new token.
  useEffect(() => {
    if (expiresAt === null) return;
    const delay = Math.max(
      expiresAt - Date.now() - REFRESH_LEEWAY_SECONDS * 1000,
      5_000,
    );
    const timer = window.setTimeout(() => {
      refreshAndApply().catch(() => {
        // Outage: keep the current token; the next request or reload retries.
      });
    }, delay);
    return () => window.clearTimeout(timer);
  }, [expiresAt, refreshAndApply]);

  const value = useMemo<SessionContextValue>(
    () => ({
      status,
      user,
      getAccessToken: () => accessToken.current,
      signIn,
      signInWithPassword,
      restore,
      signOut,
      forget,
      updateUser,
    }),
    [status, user, signIn, signInWithPassword, restore, signOut, forget, updateUser],
  );

  return <SessionContext value={value}>{children}</SessionContext>;
}

/** Reads the session. Must be used inside {@link SessionProvider}. */
export function useSession(): SessionContextValue {
  const session = useContext(SessionContext);
  if (!session) throw new Error("useSession must be used inside <SessionProvider>");
  return session;
}
