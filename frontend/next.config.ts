import type { NextConfig } from "next";

const nextConfig: NextConfig = {
  /* config options here */
  cacheComponents: true,
  partialPrefetching: true,
  reactCompiler: true,
  allowedDevOrigins: ["127.0.0.1"],
  // My Courses is the home page; signed-out visitors are sent on to sign in.
  // `/student` was the old placeholder landing page.
  async redirects() {
    return [
      { source: "/", destination: "/courses", permanent: false },
      { source: "/student", destination: "/courses", permanent: false },
    ];
  },
  turbopack: {
    rules: {
      "*.css": {
        loaders: ["@tailwindcss/turbopack"],
        as: "*.css",
      },
    },
  },
};

export default nextConfig;
