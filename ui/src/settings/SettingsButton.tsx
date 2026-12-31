import { IconSettings } from "@tabler/icons-react";
import { useEffect, useState } from "react";
import { onOpenSettings } from "../backend";
import { SettingsDialog } from "./SettingsDialog";

/** Opens the settings, as does `:QuerymoonSettings`. */
export function SettingsButton() {
  const [open, setOpen] = useState(false);
  useEffect(() => {
    let active = true;
    let stop: (() => void) | undefined;
    onOpenSettings(() => active && setOpen(true)).then(
      (unlisten) => {
        if (active) {
          stop = unlisten;
        } else {
          unlisten();
        }
      },
      () => {
        // Without the backend only the command is missing.
      },
    );
    return () => {
      active = false;
      stop?.();
    };
  }, []);
  return (
    <>
      <button
        type="button"
        className="pane-button"
        aria-label="querymoon settings"
        title="querymoon settings"
        onClick={() => setOpen(true)}
      >
        <IconSettings size={16} aria-hidden />
      </button>
      {open && <SettingsDialog onClose={() => setOpen(false)} />}
    </>
  );
}
