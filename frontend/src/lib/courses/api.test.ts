import { afterEach, describe, expect, it, vi } from "vitest";

import { json, mockApi } from "@/test/api-mock";

import { listMyCourses, query } from "./api";

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("query", () => {
  it("keeps only the values that are set", () => {
    expect(query({ role: "STUDENT", cursor: null, status: undefined, limit: 0 })).toBe(
      "?role=STUDENT&limit=0",
    );
    expect(query({ role: undefined, cursor: "" })).toBe("");
  });

  it("encodes values", () => {
    expect(query({ cursor: "a+b/c=" })).toBe("?cursor=a%2Bb%2Fc%3D");
  });
});

describe("listMyCourses", () => {
  it("sends the filters and the bearer token", async () => {
    const api = mockApi({ "/api/courses/mine": () => json(200, { items: [], next_cursor: null }) });
    await listMyCourses("token-1", { role: "INSTRUCTOR", cursor: "c1" });
    const [url, init] = api.callsTo("/api/courses/mine")[0];
    expect(String(url)).toMatch(/\/api\/courses\/mine\?role=INSTRUCTOR&cursor=c1$/);
    expect(new Headers(init?.headers).get("Authorization")).toBe("Bearer token-1");
  });
});
