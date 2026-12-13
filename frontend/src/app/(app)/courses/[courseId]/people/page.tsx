import type { Metadata } from "next";

import { CoursePeople } from "@/features/courses/course-people";

export const metadata: Metadata = { title: "People" };

export default function CoursePeoplePage() {
  return <CoursePeople />;
}
