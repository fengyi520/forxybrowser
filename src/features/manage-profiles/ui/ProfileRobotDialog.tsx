import { useProfile } from "../../../entities/profile";
import { RobotDialog } from "./RobotDialog";

/// Store-gated RobotDialog. Renders nothing while no profile is targeted.
export function ProfileRobotDialog() {
  const target = useProfile((s) => s.robotDialog);
  const isRunning = useProfile((s) => (target ? !!s.running[target.profile.id] : false));
  const setRobotDialog = useProfile((s) => s.setRobotDialog);

  if (!target) return null;

  return (
    <RobotDialog
      profile={target.profile}
      isRunning={isRunning}
      onClose={() => setRobotDialog(null)}
      onSaved={() => setRobotDialog(null)}
    />
  );
}
