/** Display formatting in the product's `en-CA` locale. */

const dateFormat = new Intl.DateTimeFormat("en-CA", { dateStyle: "medium" });

/** Formats an RFC 3339 timestamp from the API as a date, e.g. "Dec 13, 2026". */
export function formatDate(timestamp: string): string {
  return dateFormat.format(new Date(timestamp));
}
