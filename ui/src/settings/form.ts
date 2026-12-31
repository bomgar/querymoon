import type { Setting, SettingChange, SettingName, SettingValue } from "../backend";

/** Unsaved input per setting: text of number inputs, or `null` to go back to the default. */
export type Edits = Partial<Record<SettingName, string | boolean | null>>;
export type SettingErrors = Partial<Record<SettingName, string>>;

/** What the control of a setting shows. */
export function shownValue(setting: Setting, edits: Edits): SettingValue {
  const edit = edits[setting.name];
  if (edit === undefined) {
    return setting.value;
  }
  return edit ?? setting.default;
}

/** Whether the setting follows the default, now or once saved. */
export function followsDefault(setting: Setting, edits: Edits): boolean {
  const edit = edits[setting.name];
  return edit === null || (edit === undefined && !setting.configured);
}

/**
 * The changes to save. The backend checks the values; only text that is not a
 * number is an error here.
 */
export function toChanges(settings: Setting[], edits: Edits) {
  const changes: SettingChange[] = [];
  const errors: SettingErrors = {};
  for (const { name, value, configured } of settings) {
    let edit: SettingValue | null | undefined = edits[name];
    if (edit === undefined || (edit === null && !configured)) {
      continue;
    }
    if (typeof value === "number" && typeof edit === "string") {
      const number = edit.trim() ? Number(edit) : Number.NaN;
      if (!Number.isFinite(number)) {
        errors[name] = "enter a number";
        continue;
      }
      edit = number;
    }
    // A value equal to the default is still written if the file does not set it.
    if (!configured || edit !== value) {
      changes.push({ name, value: edit });
    }
  }
  return { changes, errors };
}
