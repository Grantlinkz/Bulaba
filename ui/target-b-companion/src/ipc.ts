import type {
  AiMode,
  AssistantSuggestion,
  HardwareTapReport,
  PanicAbortResult,
  SessionStateSnapshot,
} from "../../shared/src/types.ts";

export interface IpcTransport {
  invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T>;
  listen?<T>(event: string, handler: (payload: T) => void): Promise<() => void>;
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
      const invoke = win.__TAURI_INTERNALS__?.invoke;
      const transformCallback = win.__TAURI_INTERNALS__?.transformCallback;
      if (!invoke || !transformCallback) {
        return () => {};
      }
      const callbackId = transformCallback<{ payload: T }>((ev) => {
        handler(ev.payload);
      });
      const eventId = await invoke<number>("plugin:event|listen", {
        event,
        target: { kind: "Any" },
        handler: callbackId,
      });
      return () => {
        void invoke("plugin:event|unlisten", { event, eventId }).catch(() => {});
      };
    },
  };
}

/**
 * Read-only companion IPC client for Build Target B.
 * Auto-execution commands (`issue_capability_token`, `enable_auto_mode`,
 * `update_overlay_interactive_rects`) are omitted by design.
 */
export class TargetBIpcClient {
  private readonly transport: IpcTransport;

  constructor(transport: IpcTransport = createTauriTransport()) {
    this.transport = transport;
  }

  getSessionState(): Promise<SessionStateSnapshot> {
    return this.transport.invoke<SessionStateSnapshot>("get_session_state");
  }

  getHardwareTapStatus(): Promise<HardwareTapReport> {
    return this.transport.invoke<HardwareTapReport>("get_hardware_tap_status");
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

  onSuggestionReady(handler: (suggestion: AssistantSuggestion) => void): Promise<() => void> {
    if (!this.transport.listen) {
      return Promise.resolve(() => {});
    }
    return this.transport.listen<AssistantSuggestion>("ai://suggestion-ready", handler);
  }
}
