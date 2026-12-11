import type { OAuthProvider } from "./types";

/** Display names, exactly as each provider asks to be named. */
export const PROVIDER_NAMES: Record<OAuthProvider, string> = {
  google: "Google",
  microsoft: "Microsoft",
};

/**
 * Providers configured on the API, from `NEXT_PUBLIC_OAUTH_PROVIDERS`
 * (comma-separated `google`, `microsoft`). Unknown names are ignored, so a typo
 * hides a button rather than showing one that cannot work.
 */
export function enabledProviders(
  value: string | undefined = process.env.NEXT_PUBLIC_OAUTH_PROVIDERS,
): OAuthProvider[] {
  const known = new Set<OAuthProvider>(["google", "microsoft"]);
  const names = (value ?? "")
    .split(",")
    .map((name) => name.trim().toLowerCase())
    .filter((name): name is OAuthProvider => known.has(name as OAuthProvider));
  return [...new Set(names)];
}
