import { revealStartupWindow, startupProgress } from "./startupSplash";

revealStartupWindow();
void import("./main").catch(error => {
  console.error("Startup failed", error);
  startupProgress(1);
  const splash = document.getElementById("startup-placeholder");
  if (splash) splash.textContent = navigator.language.startsWith("zh") ? "启动失败，请重新打开铜傀儡。" : "Startup failed. Please reopen CopperGolem.";
});
