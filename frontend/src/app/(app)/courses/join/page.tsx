import type { Metadata } from "next";

import { JoinCourse } from "@/features/courses/join-course";

export const metadata: Metadata = { title: "Join a course" };

export default function JoinCoursePage() {
  return <JoinCourse />;
}
