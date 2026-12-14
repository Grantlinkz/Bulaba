import { TargetAIpcClient } from "./ipc.ts";
import { OverlayAppController } from "./overlayController.ts";

function bootstrap(): void {
  const root = document.getElementById("overlay-root");
  if (!root) {
    return;
  }

  const controller = new OverlayAppController(new TargetAIpcClient());

  const redraw = (): void => {
    root.innerHTML = controller.render();
    const interactive = root.querySelectorAll("[data-interactive='true']");
    void controller
      .syncInteractiveRects(interactive, window.screenX, window.screenY)
      .catch(() => {
        controller.logger.log("warn", "interactive_rect_sync_failed");
      });
  };

  root.addEventListener("click", (ev) => {
    const target = ev.target as HTMLElement | null;
    const action = target?.closest("[data-action]")?.getAttribute("data-action");
    if (!action) {
      return;
    }

    const run = async (): Promise<void> => {
      switch (action) {
        case "grant-consent":
          await controller.setConsent(true);
          break;
        case "revoke-consent":
          await controller.setConsent(false);
          break;
        case "mode-local":
          await controller.switchAiMode("local", false);
          break;
        case "mode-cloud":
          await controller.switchAiMode("cloud", true);
          break;
        case "trigger-capture":
          await controller.triggerCapture();
          break;
        case "panic-abort":
          await controller.panicAbort();
          break;
        default:
          break;
      }
      redraw();
    };

    void run().catch(() => {
      controller.logger.log("error", "overlay_action_failed", { action });
    });
  });

  void controller
    .refreshState()
    .then(() => {
      redraw();
    })
    .catch(() => {
      redraw();
    });
}

bootstrap();
