import { describe, expect, it, vi } from "vitest";
import type { PasteFile } from "../backend";
import { pasteFreeFiles } from "./paste";

function file(name: string, overrides: Partial<PasteFile> = {}): PasteFile {
  return { source: `/x/${name}`, name, cut: false, taken: false, suggestion: name, ...overrides };
}

describe("pasteFreeFiles", () => {
  it("pastes free names, leaves taken ones to name and reports problems", async () => {
    const paste = vi
      .fn()
      .mockResolvedValueOnce("/w/a.sql")
      .mockRejectedValueOnce("cannot copy b.sql");
    const taken = file("c.sql", { taken: true, suggestion: "c-copy.sql" });
    const result = await pasteFreeFiles(
      "local",
      { files: [file("a.sql", { cut: true }), file("b.sql"), taken], skipped: ["n.txt", "d"] },
      paste,
    );
    expect(paste.mock.calls).toEqual([
      ["local", "/x/a.sql", "a.sql", true],
      ["local", "/x/b.sql", "b.sql", false],
    ]);
    expect(result).toEqual({
      toName: [taken],
      problems: ["Not pasted (not SQL files): n.txt, d", "cannot copy b.sql"],
    });
  });

  it("does nothing for an empty plan", async () => {
    const paste = vi.fn();
    expect(await pasteFreeFiles("local", { files: [], skipped: [] }, paste)).toEqual({
      toName: [],
      problems: [],
    });
    expect(paste).not.toHaveBeenCalled();
  });
});
