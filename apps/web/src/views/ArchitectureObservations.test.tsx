import { act, fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  decodeArchitectureObservation, readArchitectureObservation, type ArchitectureObservation,
} from "../lib/architectureObservations";
import { ArchitectureObservations } from "./ArchitectureObservations";

vi.mock("../lib/architectureObservations", async (importOriginal) => ({
  ...await importOriginal<typeof import("../lib/architectureObservations")>(),
  readArchitectureObservation: vi.fn(),
}));
const read = vi.mocked(readArchitectureObservation);
const inputName = "Observation JSON (up to 16 MiB)";
const report = decodeArchitectureObservation({
  schemaVersion: 1, sourceKind: "saved_artifact",
  graph: { schemaVersion: 1, status: "unavailable", architectureStatus: "skipped", structureStatus: "skipped",
    fileEdgesTruncated: false, structureTruncated: false, unresolvedImports: 0,
    distinctFilePairs: 0, unmappedSourcePairs: 0, modules: [] },
  workspace: { schemaVersion: 1, status: "architectureUnavailable", architectureStatus: "skipped",
    tool: null, manifest: null, roots: [], exclusionsEvaluated: false },
  cargoStatus: "unavailable", cargoBindings: null,
});
function choose(input: HTMLElement, name: string) {
  fireEvent.change(input, { target: { files: [new File(["{}"], name)] } });
}

beforeEach(() => { read.mockReset(); });

describe("architecture observations keyboard focus", () => {
  it("reports a failed replacement, leaves the stable status mounted, and restores the file picker", async () => {
    read.mockResolvedValueOnce(report).mockRejectedValueOnce(new Error("Bad report"));
    render(<ArchitectureObservations />);
    const picker = screen.getByLabelText(inputName);
    const statusRegion = screen.getByRole("status", { name: "Report import status" });
    picker.focus();
    await act(async () => choose(picker, "valid.json"));
    expect(document.activeElement).toBe(picker);
    expect(statusRegion.textContent).toContain("Loaded architecture observation report");
    fireEvent.click(screen.getByRole("button", { name: "Jump to report details" }));
    expect(document.activeElement).toBe(screen.getByRole("region", { name: "Loaded report details" }));

    picker.focus();
    await act(async () => choose(picker, "bad.json"));
    expect(screen.queryByRole("region", { name: "Loaded report details" })).toBeNull();
    expect(screen.getByRole("alert").textContent).toBe("Bad report");
    expect(picker.getAttribute("aria-describedby")).toContain("architecture-observation-error");
    expect(picker.getAttribute("aria-invalid")).toBe("true");

    const clear = screen.getByRole("button", { name: "Clear import error" });
    clear.focus();
    fireEvent.click(clear);
    expect(document.activeElement).toBe(picker);
    expect(screen.queryByRole("alert")).toBeNull();
    expect(statusRegion.textContent).toBe("Report cleared.");
  });

  it("recovers focus after cancellation and ignores a stale completion", async () => {
    let finish: (value: ArchitectureObservation) => void = () => { throw new Error("Not initialized"); };
    read.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    render(<ArchitectureObservations />);
    const picker = screen.getByLabelText(inputName);
    await act(async () => choose(picker, "pending.json"));
    const cancel = screen.getByRole("button", { name: "Cancel read" });
    cancel.focus();
    fireEvent.click(cancel);
    expect(document.activeElement).toBe(picker);
    expect(read.mock.calls[0]?.[1]?.aborted).toBe(true);
    await act(async () => finish(report));
    expect(screen.queryByRole("region", { name: "Loaded report details" })).toBeNull();
    expect(screen.getByRole("status", { name: "Report import status" }).textContent).toBe("Report read cancelled.");
  });
});
