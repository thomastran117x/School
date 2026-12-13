# Frontend Design System and Product Guidelines

> **Status:** Design specification · **Product:** School, a course-centric learning management system · **Scope:** Student, instructor and administrator web application  
> **Implementation context:** Next.js 16, React 19, TypeScript, Tailwind CSS 4 (see `frontend/package.json`).  
> This is a design contract, not a claim that the described components already exist.

## 1. Product intent

School is a task-oriented, course-centric learning management system. Instructors create courses, publish them and share a join code; students join with that code and find everything under **My Courses**. Administrators provision instructors and oversee the platform. There is no public catalogue and no application or approval queue: membership comes only from a join code, and the API decides every permission.

The interface should feel like **credible university software**: restrained, legible, calm, reliable, and information-dense where needed. Prioritize usability and trust over spectacle. Avoid a generic AI-generated SaaS aesthetic.

**Design principles**
1. **Clarity over decoration.** Every visual element should help orientation, comprehension, or action.
2. **A recognizable identity, not a template.** Use a disciplined academic visual language and consistent components.
3. **Content first.** Real course titles, codes, terms, statuses, dates and people are the focal points.
4. **Progressive disclosure.** Show the essential information first; expose detail without overwhelming the user.
5. **Accessible by default.** Keyboard, screen reader, reduced-motion, and mobile usage are first-class.
6. **Predictable interactions.** Forms, confirmations, errors, and navigation behave consistently across the application.

## 2. What to avoid (anti-patterns)

Do **not** default to:
- Huge gradient hero sections, glowing orbs, floating blobs, decorative particles, or glassmorphism.
- Purple-to-blue gradients everywhere, neon accents, and arbitrary accent colours.
- Oversized headings with vague slogans such as “Unlock your academic journey”.
- A dashboard filled with unrelated KPI cards, charts, and fake statistics.
- Rounded-everything layouts, heavy shadows, or cards nested inside more cards.
- Emoji used as navigation icons; mismatched icon families; excessive iconography.
- Generic stock photos of students, fake testimonials, invented university logos, or fabricated data.
- Animations on every scroll, hover, and page transition.
- Inconsistent spacing, random border radii, or many slightly different button styles.
- Blank screens with no loading, empty, error, or permission states.

Do **not** interpret “minimal” as “empty”. The application should expose meaningful details with excellent hierarchy.

## 3. Visual direction

**Character:** institutional, contemporary, practical, quietly polished. Think modern registrar portal rather than startup landing page.

### Colour tokens

Use semantic CSS variables and Tailwind utilities; avoid arbitrary hex values in components. The following are starting values, not an institutional brand claim.

| Token | Light value | Usage |
| --- | --- | --- |
| `--background` | `#F8F9FA` | App background |
| `--surface` | `#FFFFFF` | Forms, tables, panels |
| `--surface-muted` | `#F1F4F6` | Subtle sections, hover |
| `--foreground` | `#17212B` | Main text |
| `--foreground-muted` | `#586675` | Secondary text |
| `--border` | `#DCE2E7` | Dividers and controls |
| `--primary` | `#174A67` | Primary actions, active navigation |
| `--primary-hover` | `#103B53` | Primary hover |
| `--focus` | `#146B9A` | Visible focus ring |
| `--success` | `#176449` | Confirmation / success |
| `--warning` | `#895800` | Draft / caution |
| `--danger` | `#A12B36` | Errors / destructive |

Ensure actual foreground/background pairs meet WCAG contrast requirements; do not assume a token alone is sufficient. Use status text and icons alongside colour. Dark mode is optional; if implemented, use a complete semantic token set rather than CSS inversion.

### Typography

- Prefer a single well-crafted sans-serif family (e.g. Inter, Source Sans 3, or a dependable system stack). Avoid mixing three or four fonts.
- Use a restrained type scale: 12 / 14 / 16 / 18 / 24 / 32 px. Body copy: 14–16 px with comfortable line-height.
- Page title: 24–32 px, semibold; section title: 18–20 px; labels: 13–14 px.
- Course codes, dates, and identifiers should remain scannable. Use tabular numerals where alignment matters.
- Avoid all-caps headings and excessive letter spacing; reserve uppercase for short metadata labels if needed.
- Do not force every page heading into a large marketing-style hero.

### Spacing and shape

- Use a 4 px spacing base: 4, 8, 12, 16, 24, 32, 48, 64.
- Default control height: approximately 40–44 px; touch targets at least 44×44 px where practical.
- Radius: 6–8 px for inputs and buttons, 8–12 px for panels. Avoid large pill shapes everywhere.
- Prefer borders and whitespace over shadows; if necessary, use one subtle elevation level.
- Content width: about 1120–1280 px for application screens; narrower (600–760 px) for forms and reading.
- Left-align primary content. Avoid centring long explanatory copy.

## 4. Information architecture

### Main navigation
- **My Courses** (everyone): the landing page after sign-in; courses taught and courses taken.
- **New course** (global instructors and administrators): create a course.
- **Administration** (administrators): platform administration.
- **Account menu:** account settings and sign out.

Global roles only decide which of these entries appear. Inside a course, what a person may do comes from their course membership (`INSTRUCTOR` or `STUDENT`) and the API's `can_manage` hint; the same person can teach one course and take another.

### Course workspace
Every page of a course shares one header (title, code, term, status and the viewer's role) and section navigation: **Overview** and **People** today, then **Modules**, **Assignments**, **Announcements** and **Grades** as their features arrive. Show only sections that exist; never link to an unbuilt page.

Only display navigation and controls the user can use. Authorization must also be enforced by the backend, and a hidden control is never the only protection.

### Layout patterns
- Desktop: compact top bar with product name, primary navigation, and account menu.
- Mobile: accessible collapsible navigation; never hide essential actions behind hover-only menus.
- Every page: descriptive heading, brief context when necessary, and a clear primary action.
- Use breadcrumbs only for nested views where they improve orientation.
- Use list rows for courses; use tables for rosters on wide screens with a stacked list below 640 px.

## 5. Page-level specifications

### 5.1 My Courses
- Page title: **My Courses**. Sections **Teaching** and **Enrolled**, each from the API's role filter, most recently joined first.
- Show Teaching when the user teaches a course or may create one; hide an empty Enrolled section for someone who only teaches.
- Each row: title, code and term (tabular numerals), and a text badge for **Draft** or **Archived**; published courses need no badge.
- Paginate with "Show more" over the API cursor; never invent totals.
- Empty states say what to do next: create a course, or ask the instructor for a join code.
- Refetch on every visit so a course just joined or created appears without a reload.

### 5.2 Course workspace and overview
- Header: title, code, term, status badge and the viewer's role.
- Overview: description, instructor, publication or archive date, and entry points to the course's sections.
- A course that is missing, hidden or not shared with the user shows one neutral "not available" state; do not reveal whether it exists.
- Archived courses show a read-only, historical notice. Drafts show managers that only instructors can see them.

### 5.3 Course editor (create and edit)
- Fields: title (required), course code and term (optional), description. Validate the API's limits inline and map server field errors to the same fields.
- New courses start as drafts; a successful create goes to the new course.
- Editing sends the course version; if someone else changed the course, explain it and offer to load the latest version.
- Publish, archive and restore are explicit, confirmed actions that explain their consequences (archiving removes the join code and stops new joins; members keep history).
- Instructors can preview a draft as students will see it.

### 5.4 Join a course
- One labelled field for the join code, with its format in the help text. Accept spaces, hyphens and either case.
- On success, go to the course and confirm the membership there. Joining a course the user already belongs to is not an error.
- An unusable code gets one message whether it is unknown, expired, replaced or for an archived course; do not reveal which.
- Explain throttling ("Wait a minute, then try again.") without counting attempts.
- Never put a join code in a URL.

### 5.5 People and join code
- Roster: Instructors, then Students, with names and join dates. Email addresses appear only when the API returns them (to course managers).
- Course managers see the join-code panel: the current code and its expiry, copy, replace and turn off joining. Replacing or turning off is confirmed and stops the old code at once.
- Drafts cannot have a code until published; archived courses accept no new members.
- Members may leave a course (with confirmation); the course owner cannot.

## 6. Component design rules

Build a small, deliberate component library rather than a sprawling set of variants.

**Primitives:** Button, TextField, Textarea, Select, Checkbox, Radio, Badge, Alert, Dialog, DropdownMenu, Tabs, Table, Pagination, Skeleton, EmptyState, PageHeader, FormField.

**Conventions**
- Buttons: primary, secondary, tertiary/ghost, destructive; small/default sizes only unless justified.
- One primary action per local context. Secondary actions must not visually compete.
- Inputs have persistent labels, optional help text, visible focus, and inline error messages.
- Dialogs have a clear title, keyboard focus management, Escape handling where safe, and a sensible return-focus target.
- Status badges must use text, not just colour.
- Tables need real headers, appropriate row actions, and a usable narrow-screen alternative.
- Icons should come from one consistent library and be used only when they add meaning.
- Avoid bespoke components when a semantic HTML element or existing primitive suffices.

## 7. Interaction and state conventions

Every data-driven screen must explicitly handle:
1. **Loading:** stable layout with skeletons or restrained progress indicators.
2. **Empty:** distinguish no data from no search results.
3. **Error:** explain what failed and offer retry where meaningful.
4. **Success:** confirm only after server acknowledgement.
5. **Forbidden/unauthenticated:** explain access restrictions and provide a recovery path.
6. **Stale data:** refresh after mutations and show authoritative server state.

- Prefer native navigation and links for navigation, buttons for actions.
- Keep transitions subtle (roughly 120–180 ms) and respect `prefers-reduced-motion`.
- Never animate layout just to make the product feel “premium”.
- Avoid toast-only error reporting for forms; errors must remain visible in context.
- Confirm destructive actions; do not over-confirm routine actions.

## 8. Responsive behaviour

- **Small screens (< 640 px):** single column, full-width form controls, readable list alternatives for wide tables.
- **Medium screens (640–1023 px):** adaptive spacing and condensed navigation.
- **Large screens (≥ 1024 px):** stable content max-width and two-column layouts only where they improve comprehension.
- Avoid horizontal scrolling of the whole page; table regions may scroll intentionally with visible affordances.
- Test at 320 px width, common mobile widths, tablet, and desktop. Do not rely on one screenshot size.

## 9. Accessibility and content standards

- Target WCAG 2.2 AA for applicable UI.
- Use semantic headings, landmarks, labels, table headers, and proper form associations.
- Ensure keyboard-only navigation, visible focus, and accessible error summaries.
- Verify contrast (4.5:1 for normal text, 3:1 for large text and relevant UI boundaries).
- Never use placeholders as labels.
- Announce important asynchronous status changes accessibly.
- Write plain, specific microcopy: “Create course”, “Course published”, “This join code isn't valid”.
- Use Canadian English consistently (e.g. **enrolment**, **centre**, **cancelled**); use localized date/time formats and include time zone when deadlines matter.
- Do not fabricate enrolment counts, activity, grades, or deadlines.

## 10. Next.js and frontend engineering

- Prefer Next.js App Router and server components for non-interactive data presentation; use client components only where interactivity requires them.
- Keep server-only credentials and privileged backend calls on the server.
- Treat the Rust API as authoritative for authorization, course and membership state, and validation.
- Define typed API request/response contracts and centralize HTTP error translation.
- Never put refresh tokens in localStorage; coordinate secure HttpOnly cookie behaviour and CSRF protection with backend design.
- Use feature-oriented modules for courses, auth, account and admin rather than a giant `components/` folder.
- Keep component styles token-driven; no ad hoc arbitrary values unless documented.
- Use Tailwind 4 theme tokens/CSS variables; avoid a separate, conflicting style system.
- Prefer server-rendered initial states when appropriate, with explicit client-side mutation and refresh patterns.

**Suggested structure (adapt to existing code):**

```text
frontend/
├── e2e/                 # Playwright journeys (API mocked at the network layer)
└── src/
    ├── app/
    │   ├── (auth)/      # sign-in, signup, recovery
    │   ├── (app)/       # signed-in pages inside the app shell
    │   └── globals.css
    ├── components/
    │   ├── ui/
    │   └── layout/
    ├── features/
    │   ├── auth/
    │   ├── account/
    │   └── courses/
    └── lib/
        ├── api/
        ├── auth/
        └── courses/
```

## 11. Design review checklist

Before merging a new page or major UI change:

- [ ] Does it solve a real student, instructor or administrator task without decorative clutter?
- [ ] Are hierarchy, spacing, typography, colours, and components consistent with this document?
- [ ] Are real course and membership fields presented accurately without fabricated data?
- [ ] Is there one clear primary action and understandable navigation?
- [ ] Are loading, empty, error, success, and permission states covered?
- [ ] Does it work on keyboard, screen reader, mobile, and reduced-motion settings?
- [ ] Are destructive actions safe and status changes backed by the API?
- [ ] Are there screenshots for mobile and desktop, and were they reviewed?
- [ ] Does the result feel like a cohesive academic product rather than a generic SaaS template?

## 12. Design decisions to revisit

- Confirm institutional branding and whether any school-specific colours, logos, or typography are authorized.
- Decide how Modules, Assignments, Announcements and Grades join the course workspace as they are built.
- Decide whether administrators need a course directory beyond their own My Courses.
- ~~Confirm backend auth transport and CSRF strategy.~~ Decided: the access token is held in memory and sent as a bearer token. The refresh token is an HttpOnly `SameSite=Strict` cookie scoped to `/api/auth`. Cookie routes require `X-CSRF-Protection: 1`. The browser calls the API directly with CORS credentials. See `frontend/README.md`.
- Decide whether admin users require a persistent sidebar as their workflow grows.

**North star:** An interface should look intentionally designed because its information, typography, spacing, and interactions are coherent—not because it uses more effects.
