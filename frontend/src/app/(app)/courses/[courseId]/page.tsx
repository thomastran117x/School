import type { Metadata } from "next";

import { CourseOverview } from "@/features/courses/course-overview";

// The workspace replaces this with the course's title once it has loaded.
export const metadata: Metadata = { title: "Course" };

export default function CourseOverviewPage() {
  return <CourseOverview />;
}
