import type { Metadata } from "next";

import { NewCourse } from "@/features/courses/new-course";

export const metadata: Metadata = { title: "New course" };

export default function NewCoursePage() {
  return <NewCourse />;
}
