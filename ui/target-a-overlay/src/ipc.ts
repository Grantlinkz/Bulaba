import type {
  AiMode,
  AssistantSuggestion,
  FsmStateChangedEvent,
  InteractiveRect,
  IssuedCapabilityToken,
  PanicAbortResult,
  ProposedAction,
  SessionStateSnapshot,
  TargetWindowInfo,
} from "../../shared/src/types.ts";

export interface IpcTransport {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  listen?<T>(event: string, handler: (payload: T) => void): Promise<() => void>;
}

interface TauriEventEnvelope<T> {
  payload: T;
}

interface TauriInternals {
  invoke?: <T>(cmd: string, args?: Record<string, unknown>) => Promise<T>;
  transformCallback?: <T>(callback: (response: T) => void, once?: boolean) => number;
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
    async listen<T>(event: string, handler: (payload: T) => void): Promise<() => void> {
      const win = globalThis as unknown as { __TAURI_INTERNALS__?: TauriInternals };
      const internals = win.__TAURI_INTERNALS__;
      if (!internals?.invoke || !internals.transformCallback) {
        return () => {};
      }
      const callbackId = internals.transformCallback<TauriEventEnvelope<T>>((ev) => {
        handler(ev.payload);
      });
      const eventId = await internals.invoke<number>("plugin:event|listen", {
        event,
        target: { kind: "Any" },
        handler: callbackId,
      });
      return () => {
        void internals.invoke?.("plugin:event|unlisten", { event, eventId });
      };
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

  onFsmStateChanged(handler: (event: FsmStateChangedEvent) => void): Promise<() => void> {
    if (!this.transport.listen) {
      return Promise.resolve(() => {});
    }
    return this.transport.listen<FsmStateChangedEvent>("fsm://state-changed", handler);
  }

  onAiSuggestionReady(handler: (suggestion: AssistantSuggestion) => void): Promise<() => void> {
    if (!this.transport.listen) {
      return Promise.resolve(() => {});
    }
    return this.transport.listen<AssistantSuggestion>("ai://suggestion-ready", handler);
  }
}
