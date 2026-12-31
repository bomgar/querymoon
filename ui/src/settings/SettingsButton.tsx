import { IconSettings } from "@tabler/icons-react";
import { useEffect, useState } from "react";
import { onOpenSettings } from "../backend";
import styles from "../status/StatusBar.module.css";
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
        className={styles.action}
        aria-label="Settings"
        title="Settings"
        onClick={() => setOpen(true)}
      >
        <IconSettings size={12} aria-hidden />
      </button>
      {open && <SettingsDialog onClose={() => setOpen(false)} />}
    </>
  );
}
