import { Topbar } from "../../shared/ui/Topbar";
import { PacketsWindow } from "../../widgets/PacketsWindow";

/// The Packets page in the launcher window. The console body lives in
/// `widgets/PacketsWindow` because the floating packet window renders the very
/// same thing — this shell only adds the page chrome around it.
export function PacketsPage() {
  return (
    <div className="flex h-full min-h-0 flex-col">
      <Topbar crumbs={["Workspace", "Packets"]} />
      <PacketsWindow />
    </div>
  );
}
