"use client";

import Link from "next/link";
import { useRouter, useSearchParams } from "next/navigation";
import { useCallback, useEffect, useRef, useState, type FormEvent } from "react";

import { Alert } from "@/components/ui/alert";
import { Button } from "@/components/ui/button";
import { Dialog } from "@/components/ui/dialog";
import { TextField } from "@/components/ui/text-field";
import {
  deleteAccount,
  getProfile,
  getSignInMethods,
  unlinkProvider,
  updateProfile,
  type Profile,
  type SignInMethods,
} from "@/lib/account/api";
import { ApiError } from "@/lib/api/client";
import { startOAuth } from "@/lib/auth/api";
import { PROVIDER_NAMES, enabledProviders } from "@/lib/auth/providers";
import { useSession } from "@/lib/auth/session";
import type { OAuthProvider } from "@/lib/auth/types";
import {
  FormErrorAlert,
  LINK_CLASS,
  apiFieldErrors,
  commonFailure,
  type FormError,
} from "@/features/auth/form-errors";
import { navigation } from "@/features/auth/provider-buttons";
import { ResendVerification } from "@/features/auth/resend-verification";

import { ConfirmIdentity } from "./confirm-identity";
import { SessionEnded, useAuthed } from "./use-authed";

/** A sensitive action that needs a fresh confirmation of identity. */
type Action =
  | { kind: "delete" }
  | { kind: "unlink"; provider: OAuthProvider }
  | { kind: "link"; provider: OAuthProvider };

/**
 * The action to resume after a provider reauthentication round trip. Not a
 * secret: it only says which button the user pressed.
 */
const PENDING_ACTION_KEY = "school.account.pending-action";

/** Longest display name the API accepts. */
const NAME_MAX = 120;

const dateFormat = new Intl.DateTimeFormat("en-CA", { dateStyle: "medium" });

function savePending(action: Action) {
  window.sessionStorage.setItem(PENDING_ACTION_KEY, JSON.stringify(action));
}

function takePending(): Action | null {
  const raw = window.sessionStorage.getItem(PENDING_ACTION_KEY);
  window.sessionStorage.removeItem(PENDING_ACTION_KEY);
  if (!raw) return null;
  try {
    const action = JSON.parse(raw) as Action;
    if (action.kind === "delete") return action;
    if (
      (action.kind === "unlink" || action.kind === "link") &&
      (action.provider === "google" || action.provider === "microsoft")
    ) {
      return action;
    }
  } catch {
    // Ignore anything malformed.
  }
  return null;
}

/** Message for `?oauth=` results that land on this page. */
function oauthNotice(result: string | null): { tone: "success" | "error"; title: string } | null {
  switch (result) {
    case "linked":
      return { tone: "success", title: "The sign-in method was added to your account." };
    case "already_linked":
      return { tone: "success", title: "That sign-in method was already linked to your account." };
    case "wrong_account":
      return {
        tone: "error",
        title: "That isn't the account linked to you. Confirm with a sign-in method already linked.",
      };
    case "fresh_login_required":
      return {
        tone: "error",
        title:
          "We couldn't confirm that you just signed in. Sign out of Google or Microsoft, then confirm again.",
      };
    default:
      return null;
  }
}

/** Describes a failed sensitive action. */
function actionFailure(error: unknown): FormError {
  if (error instanceof ApiError && error.code === "last_sign_in_method") {
    return {
      title: "This is your only way to sign in.",
      detail: "Add another sign-in method before removing this one.",
    };
  }
  return commonFailure(error) ?? { title: "That didn't work.", detail: "Try again." };
}

/**
 * Account settings: profile, sign-in methods and account deletion.
 *
 * Every value comes from the API. Sensitive actions ask for the password (or a
 * fresh provider sign-in) first, and success is shown only after the server
 * confirms.
 */
export function AccountSettings() {
  const router = useRouter();
  const searchParams = useSearchParams();
  const { status, restore, forget, updateUser, user } = useSession();
  const authed = useAuthed();

  const [profile, setProfile] = useState<Profile | null>(null);
  const [methods, setMethods] = useState<SignInMethods | null>(null);
  const [loadError, setLoadError] = useState<FormError | null>(null);
  const [notice, setNotice] = useState(() => oauthNotice(searchParams.get("oauth")));
  const [action, setAction] = useState<Action | null>(null);
  const [step, setStep] = useState<"identity" | "confirm">("identity");
  const [actionError, setActionError] = useState<FormError | null>(null);
  const [actionPending, setActionPending] = useState(false);
  const [acknowledged, setAcknowledged] = useState(false);
  const loaded = useRef(false);

  /** Shows why the account could not be loaded, with a way to try again. */
  const failLoad = useCallback((error: unknown) => {
    setLoadError(
      commonFailure(error) ?? { title: "We couldn't load your account.", detail: "Try again." },
    );
  }, []);

  /** Loads the account; resolves to whether it is now shown. */
  const load = useCallback(async (): Promise<boolean> => {
    try {
      const [nextProfile, nextMethods] = await Promise.all([
        authed(getProfile),
        authed(getSignInMethods),
      ]);
      setProfile(nextProfile);
      setMethods(nextMethods);
      setLoadError(null);
      return true;
    } catch (error) {
      if (!(error instanceof SessionEnded)) failLoad(error);
      return false;
    }
  }, [authed, failLoad]);

  const closeAction = useCallback(() => {
    setAction(null);
    setActionError(null);
    setAcknowledged(false);
    setStep("identity");
  }, []);

  /** Runs `action` now that the identity is confirmed (or asks again). */
  const perform = useCallback(
    async (next: Action) => {
      setActionError(null);
      if (next.kind === "delete") {
        setAction(next);
        setStep("confirm");
        return;
      }
      setActionPending(true);
      try {
        if (next.kind === "unlink") {
          await authed((token) => unlinkProvider(token, next.provider));
          closeAction();
          setNotice({
            tone: "success",
            title: `${PROVIDER_NAMES[next.provider]} was removed from your account.`,
          });
          await load();
        } else {
          const { authorization_url } = await authed((token) =>
            startOAuth(next.provider, "link", token),
          );
          navigation.assign(authorization_url);
        }
      } catch (error) {
        if (error instanceof SessionEnded) return;
        if (error instanceof ApiError && error.code === "reauthentication_required") {
          setAction(next);
          setStep("identity");
        } else {
          setAction(next);
          setActionError(actionFailure(error));
        }
      } finally {
        setActionPending(false);
      }
    },
    [authed, closeAction, load],
  );

  /**
   * Resumes the session, loads the account, and picks up a pending action after a
   * provider reauthentication. Only a refused refresh means signed out; an outage
   * keeps the user here to try again.
   */
  const open = useCallback(async () => {
    try {
      if (status !== "authenticated" && !(await restore())) {
        router.replace("/login?reason=expired");
        return;
      }
    } catch (error) {
      failLoad(error);
      return;
    }
    if (!(await load())) return;
    if (searchParams.get("oauth") === "reauthenticated") {
      const pending = takePending();
      if (pending) await perform(pending);
    }
  }, [failLoad, load, perform, restore, router, searchParams, status]);

  useEffect(() => {
    if (loaded.current) return;
    loaded.current = true;
    void open();
  }, [open]);

  async function confirmDeletion() {
    if (actionPending || !acknowledged) return;
    setActionPending(true);
    setActionError(null);
    try {
      await authed(deleteAccount);
      forget();
      router.replace("/login?reason=account-deleted");
    } catch (error) {
      setActionPending(false);
      if (error instanceof SessionEnded) return;
      if (error instanceof ApiError && error.code === "reauthentication_required") {
        setStep("identity");
        return;
      }
      setActionError(actionFailure(error));
    }
  }

  if (loadError) {
    return (
      <div className="flex flex-col gap-4">
        <FormErrorAlert error={loadError} />
        <Button
          variant="secondary"
          className="w-fit"
          onClick={() => {
            setLoadError(null);
            void open();
          }}
        >
          Try again
        </Button>
      </div>
    );
  }

  if (!profile || !methods) {
    return (
      <p role="status" className="text-sm text-foreground-muted">
        Loading your account…
      </p>
    );
  }

  const linked = methods.identities.map((identity) => identity.provider);
  const providers = [...new Set([...enabledProviders(), ...linked])];
  const onlyMethod = !methods.password && methods.identities.length === 1;

  function start(next: Action) {
    setActionError(null);
    setAcknowledged(false);
    setAction(next);
    setStep("identity");
  }

  const dialogTitle =
    action?.kind === "delete"
      ? "Delete your account"
      : action?.kind === "unlink"
        ? `Remove ${PROVIDER_NAMES[action.provider]}`
        : action?.kind === "link"
          ? `Add ${PROVIDER_NAMES[action.provider]}`
          : "";

  return (
    <div className="flex flex-col gap-10">
      {notice ? <Alert tone={notice.tone} title={notice.title} /> : null}

      <ProfileSection
        profile={profile}
        onSaved={(next) => {
          setProfile(next);
          if (user) updateUser({ ...user, display_name: next.display_name });
        }}
      />

      <section aria-labelledby="sign-in-heading" className="flex flex-col gap-4">
        <h2 id="sign-in-heading" className="text-lg font-semibold">
          Sign-in methods
        </h2>
        <ul className="flex flex-col divide-y divide-border rounded-lg border border-border">
          <li className="flex flex-wrap items-center justify-between gap-3 p-4">
            <div>
              <p className="font-medium">Password</p>
              <p className="text-sm text-foreground-muted">
                {methods.password
                  ? "You can sign in with your email address and password."
                  : "Your account has no password. You sign in with a linked provider."}
              </p>
            </div>
            {methods.password && profile.email ? (
              <Link
                href={`/forgot-password?email=${encodeURIComponent(profile.email)}`}
                className={`text-sm ${LINK_CLASS}`}
              >
                Reset password
              </Link>
            ) : null}
          </li>
          {providers.map((provider) => {
            const identity = methods.identities.find((item) => item.provider === provider);
            const name = PROVIDER_NAMES[provider];
            return (
              <li
                key={provider}
                className="flex flex-wrap items-center justify-between gap-3 p-4"
              >
                <div>
                  <p className="font-medium">{name}</p>
                  <p className="text-sm text-foreground-muted">
                    {identity
                      ? `Linked on ${dateFormat.format(new Date(identity.linked_at))}.`
                      : "Not linked."}
                    {identity && onlyMethod ? " This is your only way to sign in." : null}
                  </p>
                </div>
                {identity ? (
                  <Button
                    variant="secondary"
                    disabled={onlyMethod}
                    onClick={() => start({ kind: "unlink", provider })}
                  >
                    Remove {name}
                  </Button>
                ) : (
                  <Button variant="secondary" onClick={() => start({ kind: "link", provider })}>
                    Add {name}
                  </Button>
                )}
              </li>
            );
          })}
        </ul>
      </section>

      <section
        aria-labelledby="delete-heading"
        className="flex flex-col gap-3 rounded-lg border border-danger p-4"
      >
        <h2 id="delete-heading" className="text-lg font-semibold text-danger">
          Delete account
        </h2>
        <p className="text-sm">
          Deleting your account removes your name, email address, password and linked sign-in
          methods, and signs you out on every device. Courses you own and your course memberships
          stay, shown as &ldquo;Deleted user&rdquo;. This can&apos;t be undone.
        </p>
        <Button variant="destructive" className="w-fit" onClick={() => start({ kind: "delete" })}>
          Delete account…
        </Button>
      </section>

      <Dialog
        open={action !== null}
        onClose={() => {
          if (!actionPending) closeAction();
        }}
        title={dialogTitle}
        description={
          step === "identity"
            ? "For your security, confirm it's you first."
            : "Your account will be deleted permanently."
        }
      >
        {actionError ? <FormErrorAlert error={actionError} /> : null}
        {action && step === "identity" ? (
          <ConfirmIdentity
            hasPassword={methods.password}
            linkedProviders={linked}
            onConfirmed={() => perform(action)}
            onLeave={() => savePending(action)}
          />
        ) : null}
        {action?.kind === "delete" && step === "confirm" ? (
          <div className="flex flex-col gap-4">
            <label className="flex items-start gap-3 text-sm">
              <input
                type="checkbox"
                className="mt-1 size-4"
                checked={acknowledged}
                onChange={(event) => setAcknowledged(event.target.checked)}
              />
              <span>
                I understand that my account will be deleted and this can&apos;t be undone.
              </span>
            </label>
            <div className="flex flex-wrap gap-3">
              <Button
                variant="destructive"
                disabled={!acknowledged}
                pending={actionPending}
                pendingLabel="Deleting…"
                onClick={confirmDeletion}
              >
                Delete my account
              </Button>
              <Button variant="ghost" disabled={actionPending} onClick={closeAction}>
                Cancel
              </Button>
            </div>
            <p aria-live="polite" className="sr-only">
              {actionPending ? "Deleting your account…" : ""}
            </p>
          </div>
        ) : null}
        {actionPending && action?.kind !== "delete" ? (
          <p role="status" className="text-sm text-foreground-muted">
            Working…
          </p>
        ) : null}
      </Dialog>
    </div>
  );
}

/** The editable profile and the server's verification status. */
function ProfileSection({
  profile,
  onSaved,
}: {
  profile: Profile;
  onSaved: (profile: Profile) => void;
}) {
  const authed = useAuthed();
  const [name, setName] = useState(profile.display_name);
  const [fieldError, setFieldError] = useState<string | undefined>();
  const [formError, setFormError] = useState<FormError | null>(null);
  const [saved, setSaved] = useState(false);
  const [pending, setPending] = useState(false);

  async function onSubmit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending) return;
    const trimmed = name.trim();
    setSaved(false);
    setFormError(null);
    if (!trimmed) {
      setFieldError("Enter your name.");
      return;
    }
    if ([...trimmed].length > NAME_MAX) {
      setFieldError(`Use at most ${NAME_MAX} characters.`);
      return;
    }
    setFieldError(undefined);
    setPending(true);
    try {
      const next = await authed((token) => updateProfile(token, trimmed));
      onSaved(next);
      setName(next.display_name);
      setSaved(true);
    } catch (error) {
      if (error instanceof SessionEnded) return;
      const fields = apiFieldErrors(error);
      if (fields.display_name) setFieldError(fields.display_name);
      else
        setFormError(
          commonFailure(error) ?? { title: "We couldn't save your profile.", detail: "Try again." },
        );
    } finally {
      setPending(false);
    }
  }

  return (
    <section aria-labelledby="profile-heading" className="flex flex-col gap-4">
      <h2 id="profile-heading" className="text-lg font-semibold">
        Profile
      </h2>
      <dl className="grid gap-1 text-sm sm:grid-cols-[10rem_1fr]">
        <dt className="text-foreground-muted">Email address</dt>
        <dd className="break-all">{profile.email}</dd>
        <dt className="text-foreground-muted">Email status</dt>
        <dd>{profile.email_verified ? "Confirmed" : "Not confirmed yet"}</dd>
      </dl>
      {!profile.email_verified && profile.email ? (
        <div className="flex flex-col gap-2 rounded-md border border-border p-4">
          <p className="text-sm">
            Confirm your email address with the link we sent. Didn&apos;t get it?
          </p>
          <ResendVerification email={profile.email} />
        </div>
      ) : null}
      <form noValidate onSubmit={onSubmit} className="flex flex-col gap-4">
        {formError ? <FormErrorAlert error={formError} /> : null}
        {saved ? <Alert tone="success" title="Your profile was saved." /> : null}
        <TextField
          label="Name"
          name="display_name"
          autoComplete="name"
          maxLength={NAME_MAX}
          hint="Shown to your instructors and classmates."
          value={name}
          onChange={(event) => {
            setName(event.target.value);
            setSaved(false);
          }}
          error={fieldError}
        />
        <Button type="submit" className="w-fit" pending={pending} pendingLabel="Saving…">
          Save profile
        </Button>
      </form>
    </section>
  );
}
