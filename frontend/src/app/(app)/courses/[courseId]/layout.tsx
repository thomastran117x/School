import { Suspense, type ReactNode } from "react";

import { LoadingState } from "@/components/ui/states";
import { CourseWorkspace } from "@/features/courses/course-workspace";

/** Every page of a course shares its header and section navigation. */
export default function CourseLayout({ children }: { children: ReactNode }) {
  return (
    // The course id is only known at request time, so the workspace renders on the client.
    <Suspense fallback={<LoadingState label="Loading the course…" />}>
      <CourseWorkspace>{children}</CourseWorkspace>
    </Suspense>
  );
}
