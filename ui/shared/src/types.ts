export type AiMode = "local" | "cloud";

export type PresentationMode = "manual_card" | "auto_action";

export type ActionType = "click" | "type_text";

export interface NormalizedCoords {
  x: number;
  y: number;
}

export interface ProposedAction {
  action_type: ActionType;
  target_hint: string;
  normalized_coords: NormalizedCoords | null;
  text_payload: string | null;
}

export interface AssistantSuggestion {
  suggestion_id: string;
  mode: PresentationMode;
  talking_points: string[];
  proposed_action: ProposedAction | null;
  confidence: number;
  trace_id: string;
}

export interface SessionStateSnapshot {
  session_id: string;
  state: string;
  ai_mode: AiMode;
  capture_consent_granted: boolean;
  cloud_consent_granted: boolean;
  os_input_permission_ready: boolean;
  abort_reason: string | null;
}

export interface FsmStateChangedEvent {
  snapshot: SessionStateSnapshot;
}

export interface AvSyncStatusEvent {
  status: "empty" | "in_sync" | "out_of_sync" | string;
  drift_ms: number;
  abs_drift_ms: number;
  gap_marker_detected: boolean;
  video_ring_len: number;
  audio_fifo_len: number;
  video_overflows: number;
  audio_overflows: number;
}

export interface InteractiveRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface PanicAbortResult {
  snapshot: SessionStateSnapshot;
  panic_abort_latency_ms: number;
  buffers_purged: boolean;
}

export interface IssuedCapabilityToken {
  capability_token: string;
  expires_at_ms: number;
  hwnd_allowlist: number[];
}
