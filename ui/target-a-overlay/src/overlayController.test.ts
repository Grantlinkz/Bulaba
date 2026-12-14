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
});
