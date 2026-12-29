import type { VersionView } from "../../api/home";

export function compatSourceLabel(source: VersionView["source"]) {
  if (source === "levilauncher") return "LeviLauncher";
  if (source === "bedrockboot") return "BedrockBoot";
}
