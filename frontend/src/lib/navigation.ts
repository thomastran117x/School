/**
 * Full-page navigation, as a seam so tests can observe it.
 *
 * Use it where client state must not survive: the router keeps visited pages
 * mounted (hidden) to restore them, so leaving a session needs a real page load.
 */
export const navigation = {
  assign(url: string) {
    window.location.assign(url);
  },
};
