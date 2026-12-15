This is a [Next.js](https://nextjs.org) project bootstrapped with [`create-next-app`](https://nextjs.org/docs/app/api-reference/cli/create-next-app).

## Getting Started

First, run the development server:

```bash
npm run dev
# or
yarn dev
# or
pnpm dev
# or
bun dev
```

Open [http://localhost:3040](http://localhost:3040) with your browser to see the result.

You can start editing the page by modifying `app/page.tsx`. The page auto-updates as you edit the file.

This project uses [`next/font`](https://nextjs.org/docs/app/building-your-application/optimizing/fonts) to automatically optimize and load [Geist](https://vercel.com/font), a new font family for Vercel.

## Learn More

To learn more about Next.js, take a look at the following resources:

- [Next.js Documentation](https://nextjs.org/docs) - learn about Next.js features and API.
- [Learn Next.js](https://nextjs.org/learn) - an interactive Next.js tutorial.

You can check out [the Next.js GitHub repository](https://github.com/vercel/next.js) - your feedback and contributions are welcome!

## Deploy on Vercel

The easiest way to deploy your Next.js app is to use the [Vercel Platform](https://vercel.com/new?utm_medium=default-template&filter=next.js&utm_source=create-next-app&utm_campaign=create-next-app-readme) from the creators of Next.js.

Check out our [Next.js deployment documentation](https://nextjs.org/docs/app/building-your-application/deploying) for more details.

## Authentication and the API

The browser calls the Rust API directly, configured by `NEXT_PUBLIC_API_BASE_URL` (copy `.env.example` to `.env.local`; the value is inlined at build time).

- The **access token** from `POST /api/auth/login` or `/refresh` is kept in memory only (`src/lib/auth/session.tsx`). It is never put in localStorage, sessionStorage, a JS-readable cookie or a URL. A reload restores the session with one silent refresh.
- The **refresh token** is an `HttpOnly; SameSite=Strict` cookie that the API sets and rotates. JavaScript never sees it. Requests use `credentials: "include"`, and refresh and logout send `X-CSRF-Protection: 1`.
- Refresh is single-flight within a tab and across tabs (Web Locks API). The API treats a reused refresh token as theft and ends the session.
- The backend must allow this origin with credentials: `CORS_ALLOWED_ORIGINS=http://localhost:3040` and `CORS_ALLOW_CREDENTIALS=true`. The frontend and API must share a site (two `localhost` ports, or `app.` / `api.` subdomains). Safari does not treat `http://localhost` as secure, so with Safari run the API with `APP_ENV=development` and `AUTH_REFRESH_COOKIE_SECURE=false`.
- Every signed-in user lands on My Courses (`/courses`); `/` and the old `/student` redirect there. Roles only choose which navigation is shown (administrators also see Administration); the API authorizes every request.

### Signup, recovery and provider sign-in

| Route | Purpose |
| --- | --- |
| `/signup` | Create a student account. Every accepted request ends on the same "check your email" panel, whether or not the address was already registered (the API emails the owner instead). |
| `/verify-email#token=…` | Opened from the verification email. The token is read from the URL **fragment**, removed from the address bar at once, and posted to the API; it is never put in a query string or storage. Expired links offer a new one. |
| `/forgot-password` | Request a reset email (`?email=` prefills it). The confirmation never says whether an account exists. |
| `/reset-password#token=…` | Choose a new password from the reset email; on success goes to `/login?reason=password-reset`. |
| `/auth/callback?result=…` | Where the API sends the browser after Google or Microsoft. `signed_in` restores the session from the refresh cookie the API just set; `linked`, `already_linked`, `reauthenticated`, `wrong_account` and `fresh_login_required` continue to `/account`; every other result (`denied`, `expired`, `conflict`, `email_required`, `account_unavailable`, `unsupported_tenant`, `unavailable`, `failed`) is explained in plain language. |

- **Provider buttons** ("Continue with Google", "Continue with Microsoft") are shown only for providers listed in `NEXT_PUBLIC_OAUTH_PROVIDERS` (comma-separated, inlined at build time), which must match the providers configured on the API. A click calls `POST /api/auth/oauth/{provider}/start` (with the CSRF header) and then navigates to the returned provider URL; codes, tokens and PKCE values never pass through JavaScript.
- An email that already has an account is never merged with a provider identity: the callback explains how to sign in the usual way and link the provider from account settings.

### Signed-in pages and My Courses

Every signed-in page sits in the `src/app/(app)/` route group, whose layout is the app shell (`src/components/layout/app-shell.tsx`):

- **Session guard:** the shell resumes the session on load and renders the page only once it is signed in, so private content never flashes. A visitor without a session goes to `/login`. An outage keeps the user on the page with "Try again". If the session ends while a page is open, the page is replaced by a "You're signed out" notice.
- **Navigation:** a top bar with My Courses (everyone), New course (global instructors and administrators), Administration (administrators), and an account menu with Account settings and Sign out. Below 768 px the navigation collapses into a "Menu" disclosure that closes on Escape and returns focus. The current section is marked with `aria-current="page"`.
- **My Courses (`/courses`):** two sections from `GET /api/courses/mine`. **Teaching** (`role=INSTRUCTOR`) appears when there are taught courses or the account can create courses; **Enrolled** (`role=STUDENT`) appears unless the user only teaches. Each section pages with "Show more" over `next_cursor`. Rows show the title, code and term, plus a **Draft** or **Archived** badge. The list is fetched on every visit, so new memberships appear without a reload.
- **Course workspace (`/courses/{id}`):** `src/features/courses/course-workspace.tsx` loads `GET /api/courses/{id}` (again whenever the course is shown) and gives every page of the course its header (title, code · term, status badge, the viewer's role), breadcrumbs and section tabs (only built sections are listed). Pages read the course with `useCourse()`. A `404` (missing, hidden or not shared) and a `400` (malformed id) show one neutral "This course isn't available" state, so nothing reveals whether a course exists. The overview shows the description, instructor and dates, an archived notice, a draft notice for managers, and the course's sections ("Not available yet" until they are built).
- **Creating and editing (`/courses/new`, `/courses/{id}/edit`):** the "New course" navigation entry and "Create course" on My Courses appear for global instructors and administrators. The API checks the current role, and a `403` shows "You can't create courses". The shared form (`course-form.tsx`) checks the API's limits first: title 1–200, code ≤ 32, term ≤ 64, description ≤ 10 000 characters, and no control characters in single-line fields. Creating sends trimmed values without blank code or term, then opens the new draft. Editing sends only the changed fields plus the `version` it loaded; a cleared code or term is sent as `null`. A `409 stale_version` offers "Load the latest version", a `409 duplicate_course_code` is shown on the code field, and an archived course is read-only.
- **Status and preview:** managers get confirmed **Publish**, **Archive** and **Restore** actions in the course header. Each dialog explains the consequences and starts focus on Cancel. A `409 invalid_transition` reloads the course and says it had already changed. "Preview as student" hides every management control behind an "Exit preview" banner.
- **Joining (`/courses/join`):** "Join a course" on My Courses (also in the empty Enrolled section) opens one "Join code" field. The client reads codes the way the API does (case, spaces and hyphens don't matter; `O` is zero, `I`/`L` are one) and checks for 12 Crockford characters before sending. `201` opens the course with "You've joined this course."; `200 already_member` opens it with "You're already a member". Every refused code (`404 invalid_join_code`: unknown, replaced, turned off, expired, or an archived course) gets one message that never says which. `429` asks the user to wait. A code is never put in a URL.
- **People (`/courses/{id}/people`):** Instructors, then Students, each paginated from `GET /api/courses/{id}/members`. Wide screens get a table with real headers, narrow screens a stacked list. Emails appear only when the API includes them (course managers), and never in the student preview.
- **Join code (People, managers only):** shows the current code with its expiry and Copy; creates a code (7, 30 (API default) or 90 days, or never); and confirms before **Replace code** or **Turn off joining**, which stop the old code at once. Drafts are told to publish first and archived courses that they take no new members; `409 course_not_published` or `course_archived` reloads the course.
- **Leaving:** members other than the owner can leave a non-archived course from its overview, after a confirmation; `owner_must_remain` and `course_archived` are explained in the dialog.

**Visited pages stay mounted.** With `cacheComponents`, the router hides pages it leaves with React `<Activity>` instead of unmounting them, and re-runs their effects when they are shown again. Screens that show API data reload in an effect that runs on every showing (a `useEffectEvent`, so a renewed session doesn't trigger it), and sign-out is a full page load (`src/lib/navigation.ts`) so no page or data outlives the session.

Course calls live in `src/lib/courses/api.ts`; authenticated calls go through `useAuthed()` (`src/lib/auth/use-authed.ts`), which refreshes once on a `401` and otherwise sends the user to `/login?reason=expired`.

### Account settings (`/account`)

A signed-in page: a `401` mid-session gets one silent refresh before going to `/login?reason=expired`. If the refresh fails because of an outage, the user stays on the page with an error and can try again; only a refused refresh means signed out. Everything shown comes from the API (`GET /api/users/me` and `/api/users/me/sign-in-methods`).

- **Profile:** edit the display name; the success message appears only after the server answers. The email address is read-only; an unconfirmed address shows "Send a new link".
- **Sign-in methods:** password users get "Reset password" (the forgot-password flow, prefilled). Google and Microsoft can be added or removed. Removing the only way to sign in is disabled here and refused by the API (`409`).
- **Delete account:** a separate danger section that states the consequences. A dialog (native `<dialog>`: focus moves in, Escape closes, focus returns) asks for the password, or a fresh Google or Microsoft sign-in for accounts without one, then an explicit acknowledgement. Only after the API's `204` does it forget the session and go to `/login?reason=account-deleted`.
- **Provider round trips:** confirming identity with a provider leaves the page. The pending action (only its kind and provider, never a secret) waits in `sessionStorage` and resumes when the browser comes back with `?oauth=reauthenticated`. `fresh_login_required` means the provider reused an older sign-in; the page asks the user to sign out of the provider and confirm again.

Code layout follows `design.md` §10: `src/components/ui/` (primitives), `src/components/layout/` (app shell), `src/lib/api/` (typed client and error translation), `src/lib/auth/` (session), `src/lib/courses/` (course API), and `src/features/` (screens: `auth`, `account`, `courses`).

## Checks

Run from `frontend/`; CI (`.github/workflows/frontend-ci.yml`) runs each as a separate job:

```bash
npm run lint
npm run typecheck
npm test            # Vitest unit tests (src/**/*.test.tsx)
npm run build
npx playwright install chromium   # first time only
npm run test:e2e    # Playwright (builds and serves on port 3040)
```
