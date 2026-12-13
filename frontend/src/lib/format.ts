/** Display formatting in the product's `en-CA` locale. */

const dateFormat = new Intl.DateTimeFormat("en-CA", { dateStyle: "medium" });

/** Formats an RFC 3339 timestamp from the API as a date, e.g. "Dec 13, 2026". */
export function formatDate(timestamp: string): string {
  return dateFormat.format(new Date(timestamp));
}

const dateTimeFormat = new Intl.DateTimeFormat("en-CA", {
  year: "numeric",
  month: "short",
  day: "numeric",
  hour: "numeric",
  minute: "2-digit",
  timeZoneName: "short",
});

/** Formats a timestamp with its time and time zone, e.g. for an expiry. */
export function formatDateTime(timestamp: string): string {
  return dateTimeFormat.format(new Date(timestamp));
}
