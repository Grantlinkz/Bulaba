import assert from "node:assert/strict";
import { describe, it } from "node:test";
import { TargetBIpcClient, type IpcTransport } from "./ipc.ts";
import { CompanionAppController } from "./companionController.ts";

describe("CompanionAppController (Target B)", () => {
  it("loads session state and hardware tap readiness without auto-execution controls", async () => {
    const calls: string[] = [];
    const transport: IpcTransport = {
      async invoke<T>(cmd: string): Promise<T> {
        calls.push(cmd);
        if (cmd === "get_session_state") {
          return {
            session_id: "b-1",
            state: "Idle",
            ai_mode: "local",
            capture_consent_granted: true,
            cloud_consent_granted: false,
            os_input_permission_ready: false,
            abort_reason: null,
          } as T;
        }
        if (cmd === "get_hardware_tap_status") {
          return {
            status: "ready",
            edid_splitter_locked: true,
            uvc_device_present: true,
            uac_device_present: true,
            consecutive_degraded_frames: 0,
            last_updated_ms: 42,
          } as T;
        }
        return undefined as T;
      },
    };

    const controller = new CompanionAppController(new TargetBIpcClient(transport));
    await controller.refreshState();

    assert.deepEqual(calls.sort(), ["get_hardware_tap_status", "get_session_state"]);
    const html = controller.render();

    assert.ok(html.includes('data-tap-status="ready"'));
    assert.ok(html.includes("EDID Splitter: <strong>Locked</strong>"));
    assert.ok(html.includes('data-action="panic-abort"'));

    // Compile-time / UI isolation invariants: zero auto-execution controls
    assert.ok(!html.includes("toggle-auto"));
    assert.ok(!html.includes("Presenting.Auto"));
    assert.ok(!html.includes("hwnd_allowlist"));
    assert.ok(!html.includes("capability_token"));
  });

  it("surfaces HDCP black-frame status when HDMI signal is degraded", async () => {
    const controller = new CompanionAppController(
      new TargetBIpcClient({
        async invoke<T>(cmd: string): Promise<T> {
          if (cmd === "get_hardware_tap_status") {
            return {
              status: "hdcp_black_frame",
              edid_splitter_locked: false,
              uvc_device_present: true,
              uac_device_present: true,
              consecutive_degraded_frames: 3,
              last_updated_ms: 120,
            } as T;
          }
          return undefined as T;
        },
      }),
    );

    await controller.refreshHardwareTapStatus();
    const html = controller.render();
    assert.ok(html.includes('data-tap-status="hdcp_black_frame"'));
    assert.ok(html.includes("Degraded/HDCP frames: 3"));
  });

  it("shows no-context triggerCapture rejection visibly and refreshes session snapshot", async () => {
    const calls: string[] = [];
    const controller = new CompanionAppController(
      new TargetBIpcClient({
        async invoke<T>(cmd: string): Promise<T> {
          calls.push(cmd);
          if (cmd === "trigger_capture") {
            throw new Error(
              "no capture context available (no audio transcript or OCR context)",
            );
          }
          if (cmd === "get_session_state") {
            return {
              session_id: "b-2",
              state: "Presenting.Manual",
              ai_mode: "local",
              capture_consent_granted: true,
              cloud_consent_granted: false,
              os_input_permission_ready: false,
              abort_reason: null,
            } as T;
          }
          if (cmd === "get_hardware_tap_status") {
            return {
              status: "ready",
              edid_splitter_locked: true,
              uvc_device_present: true,
              uac_device_present: true,
              consecutive_degraded_frames: 0,
              last_updated_ms: 55,
            } as T;
          }
          return undefined as T;
        },
      }),
    );

    await assert.rejects(
      () => controller.triggerCapture(),
      /no capture context available/,
    );
    assert.deepEqual(calls, [
      "trigger_capture",
      "get_session_state",
      "get_hardware_tap_status",
    ]);
    assert.equal(controller.getState().state, "Presenting.Manual");
    const html = controller.render();
    assert.ok(html.includes('data-role="capture-error"'));
    assert.ok(html.includes("no capture context available"));
  });
});
