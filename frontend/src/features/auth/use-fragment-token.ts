"use client";

import { useEffect, useState } from "react";

/**
 * Reads `#token=…` from the address bar once, then removes it.
 *
 * Email links carry their one-time token in the fragment, which browsers never
 * send to a server or in a `Referer`. Removing it keeps it out of history and
 * screenshots. Returns `undefined` until read, then the token or `null`.
 */
export function useFragmentToken(): string | null | undefined {
  const [token, setToken] = useState<string | null | undefined>(undefined);
  useEffect(() => {
    const fragment = new URLSearchParams(window.location.hash.replace(/^#/, ""));
    const value = fragment.get("token");
    if (window.location.hash) {
      window.history.replaceState(
        window.history.state,
        "",
        window.location.pathname + window.location.search,
      );
    }
    // Reading the address bar is a one-time external sync on mount.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setToken(value && /^[A-Za-z0-9_-]{1,128}$/.test(value) ? value : null);
  }, []);
  return token;
}
