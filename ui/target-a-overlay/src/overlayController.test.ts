import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { TargetAIpcClient, type IpcTransport } from "./ipc.ts";
import { OverlayAppController } from "./overlayController.ts";

describe("OverlayAppController", () => {
  it("collects positive interactive bounding rects for click-through controller", async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
    const transport: IpcTransport = {
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        calls.push({ cmd, args });
        if (cmd === "get_session_state") {
          return {
            session_id: "s-1",
            state: "Idle",
            ai_mode: "local",
            capture_consent_granted: false,
            cloud_consent_granted: false,
            os_input_permission_ready: false,
            abort_reason: null,
          } as T;
        }
        return undefined as T;
      },
    };

    const controller = new OverlayAppController(new TargetAIpcClient(transport));
    await controller.refreshState();

    const rects = await controller.syncInteractiveRects(
      [
        { getBoundingClientRect: () => ({ left: 10.4, top: 20.2, width: 120, height: 40 }) },
        { getBoundingClientRect: () => ({ left: 0, top: 0, width: 0, height: 10 }) },
      ],
      100,
      50,
    );

    assert.deepEqual(rects, [{ x: 110, y: 70, width: 120, height: 40 }]);
    assert.deepEqual(calls[1], {
      cmd: "update_overlay_interactive_rects",
      args: { rects: [{ x: 110, y: 70, width: 120, height: 40 }] },
    });
  });

  it("keeps Auto toggle disabled when os_input_permission_ready is false", () => {
    const controller = new OverlayAppController(
      new TargetAIpcClient({
        async invoke<T>(): Promise<T> {
          return undefined as T;
        },
      }),
    );
    const html = controller.render();
    assert.ok(html.includes('data-action="toggle-auto" disabled'));
    assert.ok(html.includes('data-action="panic-abort"'));
  });

  it("enables gated Auto mode with allowlisted HWND and surfaces containment abort reasons", async () => {
    const calls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
    let currentAbortReason: string | null = null;
    let currentState = "Presenting.Manual";
    const transport: IpcTransport = {
      async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
        calls.push({ cmd, args });
        if (cmd === "get_session_state") {
          return {
            session_id: "s-auto",
            state: currentState,
            ai_mode: "local",
            capture_consent_granted: true,
            cloud_consent_granted: false,
            os_input_permission_ready: true,
            abort_reason: currentAbortReason,
          } as T;
        }
        if (cmd === "list_target_windows") {
          return [
            {
              hwnd: 4040,
              title: "Browser",
              class_name: "Chrome_WidgetWin_1",
              rect: { left: 0, top: 0, right: 1280, bottom: 720 },
              is_visible: true,
              is_minimized: false,
            },
          ] as T;
        }
        if (cmd === "issue_capability_token") {
          return {
            capability_token: "signed-tok-1",
            expires_at_ms: 999999,
            hwnd_allowlist: [4040],
          } as T;
        }
        if (cmd === "enable_auto_mode") {
          currentState = "Presenting.Auto";
          return {
            session_id: "s-auto",
            state: currentState,
            ai_mode: "local",
            capture_consent_granted: true,
            cloud_consent_granted: false,
            os_input_permission_ready: true,
            abort_reason: null,
          } as T;
        }
        return undefined as T;
      },
    };

    const controller = new OverlayAppController(new TargetAIpcClient(transport));
    await controller.refreshState();
    await controller.refreshTargetWindows();
    controller.selectTargetHwnd(4040);

    const htmlReady = controller.render();
    assert.ok(!htmlReady.includes('data-action="toggle-auto" disabled'));
    assert.ok(htmlReady.includes("Browser (HWND 4040)"));

    const autoSnap = await controller.enableAutoMode();
    assert.equal(autoSnap.state, "Presenting.Auto");

    currentState = "Presenting.Manual";
    currentAbortReason = "hwnd_mismatch";
    await controller.refreshState();
    const htmlAbort = controller.render();
    assert.ok(htmlAbort.includes('data-abort-reason="hwnd_mismatch"'));
    assert.ok(htmlAbort.includes("Foreground HWND Mismatch"));
  });
});
