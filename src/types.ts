export type GameMode = 'osu' | 'mania';

export type VideoEncoderKind = 'Auto' | 'Nvenc' | 'Libx264' | 'Qsv' | 'Amf';

export type ManiaScrollDirection = 'skin_default' | 'down' | 'up';

export type ManiaJudgementVisibility =
  | 'skin_default'
  | 'show_all'
  | 'hide_max_only'
  | 'hide_max_and_300';

export interface EncoderCapabilities {
  ffmpeg_found: boolean;
  available_h264_encoders: string[];
  recommended: VideoEncoderKind;
}

export interface SkinSummary {
  path: string;
  name: string;
  author: string;
  version: number;
  total_files: number;
  has_main_hud_json: boolean;
  has_playfield_json: boolean;
  hud_components_count: number;
  hitcircle_prefix: string;
  score_prefix: string;
  combo_prefix: string;
  combo_colours: [number, number, number, number][];
  detected_features: string[];
}

export interface SkinListEntry {
  path: string;
  name: string;
  is_osk: boolean;
  is_default: boolean;
}

export interface PublicAppConfig {
  oauth_client_id: string;
  has_oauth_client_secret: boolean;
  has_oauth_token: boolean;
  last_username: string;
  selected_skin_path: string;
  scan_dirs: string[];
  output_dir: string;
}

export interface AppInitPayload {
  encoder_caps: EncoderCapabilities;
  default_skin_path: string;
  skin_summary: SkinSummary | null;
  available_skins: SkinListEntry[];
  config: PublicAppConfig;
}

export interface OnlineReplayScore {
  score_id: number;
  category: string;
  beatmap_id: number;
  beatmapset_id: number;
  beatmap_md5: string;
  artist: string;
  title: string;
  version: string;
  difficulty_rating: number;
  rank: string;
  accuracy: number;
  max_combo: number;
  total_score: number;
  classic_total_score: number;
  pp: number | null;
  mods: string[];
  has_replay: boolean;
  ended_at: string;
  count_geki?: number;
  count_300: number;
  count_katu?: number;
  count_100: number;
  count_50: number;
  count_miss: number;
  cover_url: string;
  local_osr_path: string | null;
}

export interface OnlineUserProfile {
  user_id: number;
  username: string;
  avatar_url: string;
  profile_url: string;
  scores: OnlineReplayScore[];
}

export interface ReplaySummaryDto {
  osr_path: string;
  mode: number;
  player_name: string;
  beatmap_md5: string;
  played_at_iso: string;
  total_score: number;
  max_combo: number;
  accuracy_percent: number;
  rank: string;
  mods: string[];
  clock_rate: number;
  is_legacy_score: boolean;
  frames_count: number;
  count_geki: number;
  count_300: number;
  count_katu: number;
  count_100: number;
  count_50: number;
  count_miss: number;
}

export interface BeatmapSummaryDto {
  mode: number;
  key_count: number | null;
  beatmap_set_id: number;
  beatmap_id: number;
  beatmap_dir: string;
  artist: string;
  title: string;
  version: string;
  creator: string;
  ar: number;
  effective_ar?: number;
  cs: number;
  od: number;
  effective_od?: number;
  hp: number;
  objects_count: number;
  gameplay_start_ms: number;
  first_object_ms: number;
  last_object_end_ms: number;
  end_screen_start_ms: number;
  has_video: boolean;
  has_storyboard: boolean;
  background_data_url: string | null;
}

export interface StatsDto {
  count_geki: number;
  count_300: number;
  count_katu: number;
  count_100: number;
  count_50: number;
  count_miss: number;
  max_combo: number;
  total_score: number;
  accuracy: number;
  pp: number;
  star_rating: number;
  rank: string;
  unstable_rate: number;
  is_perfect: boolean;
}

export interface PreparedSessionPayload {
  replay: ReplaySummaryDto;
  beatmap: BeatmapSummaryDto;
  stats: StatsDto;
  suggested_output_path: string;
}

export interface RenderConfig {
  width: number;
  height: number;
  fps: number;
  ssaa_scale: number;
  show_pp_counter: boolean;
  show_hit_error_meter: boolean;
  show_key_counter: boolean;
  show_combo_burst: boolean;
  show_slider_break_cross: boolean;
  show_beatmap_video: boolean;
  background_dim: number;
  cursor_size: number;
  snaking_sliders: boolean;
  hit_lighting: boolean;
  ignore_beatmap_combo_colours: boolean;
  ignore_beatmap_hitsounds: boolean;
  mania_scroll_speed: number;
  mania_auto_scroll_speed: boolean;
  mania_scroll_direction: ManiaScrollDirection;
  mania_constant_speed: boolean;
  mania_show_barlines: boolean;
  mania_judgement_visibility: ManiaJudgementVisibility;
  mania_timing_based_note_colouring: boolean;
  mania_stage_offset_x: number;
  music_volume: number;
  hitsound_volume: number;
  end_screen_seconds: number;
  encoder: VideoEncoderKind;
  video_cq: number;
}

export interface PreviewFramePayload {
  data_url: string;
  time_ms: number;
  width: number;
  height: number;
  adapter_name: string;
}

export interface RenderProgress {
  phase: string;
  current_frame: number;
  total_frames: number;
  percent: number;
  fps: number;
  elapsed_secs: number;
  eta_secs: number;
  adapter_name: string;
}

export interface RenderFinishedEvent {
  ok: boolean;
  output_path: string | null;
  error: string | null;
  elapsed_secs: number;
}

export interface OAuthStatusEvent {
  ok: boolean;
  message: string;
}
