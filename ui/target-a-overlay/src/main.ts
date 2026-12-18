import { TargetAIpcClient } from "./ipc.ts";
import { OverlayAppController } from "./overlayController.ts";

function bootstrap(): void {
  const root = document.getElementById("overlay-root");
  if (!root) {
    return;
  }

  const ipc = new TargetAIpcClient();
  const controller = new OverlayAppController(ipc);

  const redraw = (): void => {
    root.innerHTML = controller.render();
    const interactive = root.querySelectorAll("[data-interactive='true']");
    void controller.syncInteractiveRects(Array.from(interactive)).catch(() => {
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
        case "refresh-windows":
          await controller.refreshTargetWindows();
          break;
        case "toggle-auto":
          await controller.enableAutoMode();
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

  root.addEventListener("change", (ev) => {
    const target = ev.target as HTMLSelectElement | null;
    if (target?.getAttribute("data-action") === "select-target-hwnd") {
      const parsed = Number.parseInt(target.value, 10);
      controller.selectTargetHwnd(Number.isFinite(parsed) && parsed > 0 ? parsed : null);
      redraw();
    }
  });

  const init = async (): Promise<void> => {
    await ipc.onFsmStateChanged((event) => {
      controller.onStateChanged(event);
      redraw();
    });
    await ipc.onAiSuggestionReady((suggestion) => {
      controller.onSuggestionReady(suggestion);
      redraw();
    });

    const snap = await controller.refreshState();
    if (snap.os_input_permission_ready) {
      await controller.refreshTargetWindows();
    }
    redraw();
  };

  void init().catch(() => {
    redraw();
  });
}

bootstrap();
