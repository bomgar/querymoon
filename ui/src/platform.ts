/** Whether the app runs on macOS (Cmd instead of Ctrl for app shortcuts). */
export const isMac = typeof navigator !== "undefined" && /Mac/i.test(navigator.platform);
