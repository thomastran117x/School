import type { Metadata } from "next";

import { EditCourse } from "@/features/courses/edit-course";

export const metadata: Metadata = { title: "Edit course" };

export default function EditCoursePage() {
  return <EditCourse />;
}
