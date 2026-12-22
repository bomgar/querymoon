import type { PasteFile, PastePlan } from "../backend";
import { describeError } from "../errorForwarding";

/**
 * Pastes a file from a paste plan into a connection as a name (moved if it is the cut
 * file); resolves to its path.
 */
export type PasteOne = (id: string, source: string, name: string) => Promise<string>;

/**
 * Pastes the files of `plan` whose names are free in connection `id`, one after
 * another. Returns the files whose names are taken (to be named by the user) and
 * what went wrong (failed pastes, files that are not SQL files).
 */
export async function pasteFreeFiles(
  id: string,
  plan: PastePlan,
  paste: PasteOne,
): Promise<{ toName: PasteFile[]; problems: string[] }> {
  const problems: string[] = [];
  if (plan.skipped.length > 0) {
    problems.push(`Not pasted (not SQL files): ${plan.skipped.join(", ")}`);
  }
  for (const file of plan.files.filter((f) => !f.taken)) {
    try {
      await paste(id, file.source, file.name);
    } catch (err) {
      problems.push(describeError(err));
    }
  }
  return { toName: plan.files.filter((f) => f.taken), problems };
}
