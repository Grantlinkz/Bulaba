import { TargetBIpcClient } from "./ipc.ts";
import { CompanionAppController } from "./companionController.ts";

function bootstrap(): void {
  const root = document.getElementById("companion-root");
  if (!root) {
    return;
  }

  const ipc = new TargetBIpcClient();
  const controller = new CompanionAppController(ipc);

  const redraw = (): void => {
    root.innerHTML = controller.render();
  };

  void ipc
    .onSuggestionReady((suggestion) => {
      controller.onSuggestionReady(suggestion);
      redraw();
    })
    .catch(() => {
      controller.logger.log("warn", "suggestion_listener_registration_failed");
    });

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

    void run()
      .catch(() => {
        controller.logger.log("error", "companion_action_failed", { action });
      })
      .finally(() => {
        redraw();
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
