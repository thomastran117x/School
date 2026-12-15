import type { Metadata } from "next";

import { PageHeader } from "@/components/ui/page-header";

export const metadata: Metadata = { title: "Administration" };

/** Administrators' area; its tools arrive with later issues. */
export default function AdminHomePage() {
  return (
    <PageHeader
      title="Administration"
      description="You are signed in as an administrator. Administration tools will appear here."
    />
  );
}
