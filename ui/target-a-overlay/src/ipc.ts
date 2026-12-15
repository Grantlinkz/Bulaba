import type {
  AiMode,
  InteractiveRect,
  IssuedCapabilityToken,
  PanicAbortResult,
  ProposedAction,
  SessionStateSnapshot,
  TargetWindowInfo,
} from "../../shared/src/types.ts";

export interface IpcTransport {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
}

interface TauriInternals {
  invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
}

export function createTauriTransport(): IpcTransport {
  return {
    async invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
      const win = globalThis as unknown as { __TAURI_INTERNALS__?: TauriInternals };
      const fn = win.__TAURI_INTERNALS__?.invoke;
      if (!fn) {
        throw new Error(`Tauri IPC unavailable for command: ${cmd}`);
      }
      return fn<T>(cmd, args);
    },
  };
}

export class TargetAIpcClient {
  private readonly transport: IpcTransport;

  constructor(transport: IpcTransport = createTauriTransport()) {
    this.transport = transport;
  }

  getSessionState(): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("get_session_state");
  }

  grantCaptureConsent(accepted: boolean): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("grant_capture_consent", { accepted });
  }

  setAiMode(mode: AiMode, consentConfirmed: boolean): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("set_ai_mode", {
      mode,
      consentConfirmed,
    });
  }

  triggerCapture(): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("trigger_capture");
  }

  panicAbort(): Promise<PanicAbortResult> {
    return this.transport.invoke<PanicAbortResult>("panic_abort");
  }

  issueCapabilityToken(targetHwndAllowlist: number[]): Promise<IssuedCapabilityToken> {
    return this.transport.invoke<IssuedCapabilityToken>("issue_capability_token", {
      targetHwndAllowlist,
    });
  }

  enableAutoMode(
    capabilityToken: string,
    targetHwndAllowlist: number[],
  ): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("enable_auto_mode", {
      capabilityToken,
      targetHwndAllowlist,
    });
  }

  updateOverlayInteractiveRects(rects: InteractiveRect[]): Promise<void> {
    return this.transport.invoke<void>("update_overlay_interactive_rects", { rects });
  }

  listTargetWindows(): Promise<TargetWindowInfo[]> {
    return this.transport.invoke<TargetWindowInfo[]>("list_target_windows");
  }

  getForegroundHwnd(): Promise<number> {
    return this.transport.invoke<number>("get_foreground_hwnd");
  }

  executeAutoAction(action: ProposedAction): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("execute_auto_action", { action });
  }
}
