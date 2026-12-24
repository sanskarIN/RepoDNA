import { act, fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { TransientArchitecturePanel } from "./TransientArchitecturePanel";

function fixture() {
  const pick = vi.fn<() => Promise<string | null>>();
  const clear = vi.fn(async () => {});
  const run = vi.fn(async (_directory: string) => ({
    architecture: { modules: [], resolvedImports: 7 },
  }));
  render(
    <TransientArchitecturePanel
      backend={{
        kind: "desktop",
        pickDirectory: pick,
        clearTransientArchitecture: clear,
        runTransientArchitecture: run,
      }}
    />,
  );
  fireEvent.click(screen.getByRole("button", { name: "Open no-history architecture analysis" }));
  return { pick, clear, run };
}

async function click(name: string) {
  await act(async () => {
    fireEvent.click(screen.getByRole("button", { name }));
  });
}

describe("no-history desktop folder selection", () => {
  it("keeps the older folder and output when a picker is canceled", async () => {
    const { pick, clear, run } = fixture();
    pick.mockResolvedValueOnce("E:/previous").mockResolvedValueOnce(null);
    await click("Choose folder");
    await click("Analyze folder");
    expect(screen.getByText("0 modules; 7 resolved imports.")).toBeTruthy();
    await click("Choose folder");
    expect(screen.getByText("E:/previous")).toBeTruthy();
    expect(screen.getByText("0 modules; 7 resolved imports.")).toBeTruthy();
    expect(clear).toHaveBeenCalledTimes(1);
    expect(run).toHaveBeenCalledTimes(1);
  });

  it("does not clear the memo if the folder is picked again", async () => {
    const { pick, clear, run } = fixture();
    pick.mockResolvedValue("E:/same");
    await click("Choose folder");
    await click("Analyze folder");
    await click("Choose folder");
    expect(screen.getByText("0 modules; 7 resolved imports.")).toBeTruthy();
    await click("Analyze folder");
    expect(run.mock.calls).toEqual([["E:/same"], ["E:/same"]]);
    expect(clear).toHaveBeenCalledTimes(1);
  });

  it("clears the old result only when an alternative is accepted", async () => {
    const { pick, clear, run } = fixture();
    pick.mockResolvedValueOnce("E:/previous").mockResolvedValueOnce("E:/next");
    await click("Choose folder");
    await click("Analyze folder");
    await click("Choose folder");
    expect(screen.queryByText("0 modules; 7 resolved imports.")).toBeNull();
    expect(screen.queryByText("E:/previous")).toBeNull();
    expect(screen.getByText("E:/next")).toBeTruthy();
    expect(clear).toHaveBeenCalledTimes(2);
    await click("Analyze folder");
    expect(run.mock.calls).toEqual([["E:/previous"], ["E:/next"]]);
  });

  it("blocks overlapping picks and scans while a dialog is pending", async () => {
    const { pick, run } = fixture();
    pick.mockResolvedValueOnce("E:/previous");
    await click("Choose folder");
    let complete!: (path: string | null) => void;
    pick.mockImplementationOnce(
      () =>
        new Promise<string | null>((resolve) => {
          complete = resolve;
        }),
    );
    await click("Choose folder");
    const choose = screen.getByRole("button", { name: "Choose folder" }) as HTMLButtonElement;
    const analyze = screen.getByRole("button", { name: "Analyze folder" }) as HTMLButtonElement;
    expect(choose.disabled).toBe(true);
    expect(analyze.disabled).toBe(true);
    fireEvent.click(choose);
    fireEvent.click(analyze);
    expect(pick).toHaveBeenCalledTimes(2);
    expect(run).not.toHaveBeenCalled();
    await act(async () => complete(null));
    expect(choose.disabled).toBe(false);
    expect(analyze.disabled).toBe(false);
  });
});
