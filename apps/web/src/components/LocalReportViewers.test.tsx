import { render, screen, within } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { LocalReportViewers } from "./LocalReportViewers";

describe("focused local CLI reports", () => {
  it("provides standalone local links outside the full-analysis importer", () => {
    render(<LocalReportViewers />);
    const region = screen.getByRole("region", { name: "Open a focused CLI report" });
    expect(within(region).getByRole("link", { name: "Change impact" }).getAttribute("href")).toBe("#/impact");
    expect(within(region).getByRole("link", { name: "Architecture evidence diff" }).getAttribute("href")).toBe("#/architecture-diff");
    expect(within(region).getByRole("link", { name: "Architecture observations" }).getAttribute("href")).toBe("#/architecture-observations");
    expect(within(region).queryByRole("button")).toBeNull();
  });
});
