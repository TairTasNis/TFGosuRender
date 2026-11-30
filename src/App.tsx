import { useEffect, useRef, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { getCurrentWebview } from '@tauri-apps/api/webview';
import { save } from '@tauri-apps/plugin-dialog';
import {
  Activity,
  CheckCircle2,
  Cpu,
  ExternalLink,
  Eye,
  Film,
  FolderOpen,
  KeyRound,
  MonitorPlay,
  Play,
  RefreshCw,
  Sliders,
  Square,
  Trophy,
} from 'lucide-react';
import { OAuthModal } from './components/OAuthModal';
import { ReplaySourcePanel } from './components/ReplaySourcePanel';
import { SkinPanel } from './components/SkinPanel';
import type {
  AppInitPayload,
  GameMode,
  ManiaJudgementVisibility,
  ManiaScrollDirection,
  OAuthStatusEvent,
  OnlineReplayScore,
  OnlineUserProfile,
  PreparedSessionPayload,
  PreviewFramePayload,
  PublicAppConfig,
  RenderConfig,
  RenderFinishedEvent,
  RenderProgress,
  SkinListEntry,
  SkinSummary,
} from './types';

const DEFAULT_CONFIG: RenderConfig = {
  width: 1920,
  height: 1080,
  fps: 60,
  ssaa_scale: 2,
  show_pp_counter: true,
  show_hit_error_meter: true,
  show_key_counter: true,
  show_combo_burst: true,
  show_slider_break_cross: true,
  show_beatmap_video: true,
  background_dim: 0.8,
  cursor_size: 1.0,
  snaking_sliders: true,
  hit_lighting: true,
  ignore_beatmap_combo_colours: false,
  ignore_beatmap_hitsounds: false,
  mania_scroll_speed: 24.0,
  mania_auto_scroll_speed: true,
  mania_scroll_direction: 'skin_default',
  mania_constant_speed: false,
  mania_show_barlines: true,
  mania_judgement_visibility: 'skin_default',
  mania_timing_based_note_colouring: false,
  mania_stage_offset_x: 0.0,
  music_volume: 0.65,
  hitsound_volume: 0.85,
  end_screen_seconds: 5.0,
  encoder: 'Auto',
  video_cq: 16,
};

function sanitizeStoredConfig(raw: Partial<RenderConfig>): RenderConfig {
  const merged: RenderConfig = { ...DEFAULT_CONFIG, ...raw };
  const validDirs: ManiaScrollDirection[] = ['skin_default', 'down', 'up'];
  if (!validDirs.includes(merged.mania_scroll_direction)) {
    merged.mania_scroll_direction = 'skin_default';
  }
  const validVis: ManiaJudgementVisibility[] = [
    'skin_default',
    'show_all',
    'hide_max_only',
    'hide_max_and_300',
  ];
  if (!validVis.includes(merged.mania_judgement_visibility)) {
    merged.mania_judgement_visibility = 'skin_default';
  }
  if (
    typeof merged.mania_scroll_speed !== 'number' ||
    Number.isNaN(merged.mania_scroll_speed)
  ) {
    merged.mania_scroll_speed = 24.0;
  }
  merged.mania_scroll_speed = Math.max(1.0, Math.min(40.0, merged.mania_scroll_speed));
  if (
    typeof merged.mania_stage_offset_x !== 'number' ||
    Number.isNaN(merged.mania_stage_offset_x)
  ) {
    merged.mania_stage_offset_x = 0.0;
  }
  return merged;
}

function OsuModeSwitcher({
  activeMode,
  onChange,
}: {
  activeMode: GameMode;
  onChange: (mode: GameMode) => void;
}) {
  return (
    <div className="osu-mode-switcher" role="tablist" aria-label="Режим игры osu!">
      {/* osu!standard */}
      <button
        type="button"
        role="tab"
        aria-selected={activeMode === 'osu'}
        className={`osu-mode-btn ${activeMode === 'osu' ? 'active' : ''}`}
        title="osu!standard"
        onClick={() => onChange('osu')}
      >
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <circle cx="12" cy="12" r="9.2" stroke="currentColor" strokeWidth="2.25" />
          <circle cx="12" cy="12" r="4.8" fill="currentColor" />
        </svg>
      </button>

      {/* osu!taiko (disabled placeholder matching osu.ppy.sh layout) */}
      <button
        type="button"
        role="tab"
        aria-selected={false}
        disabled
        className="osu-mode-btn"
        title="osu!taiko (скоро)"
      >
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <circle cx="12" cy="12" r="9.2" stroke="currentColor" strokeWidth="2.25" />
          <circle cx="12" cy="12" r="5.1" stroke="currentColor" strokeWidth="1.95" />
          <line
            x1="12"
            y1="6.9"
            x2="12"
            y2="17.1"
            stroke="currentColor"
            strokeWidth="1.95"
          />
        </svg>
      </button>

      {/* osu!catch (disabled placeholder matching osu.ppy.sh layout) */}
      <button
        type="button"
        role="tab"
        aria-selected={false}
        disabled
        className="osu-mode-btn"
        title="osu!catch (скоро)"
      >
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <circle cx="12" cy="12" r="9.2" stroke="currentColor" strokeWidth="2.25" />
          <circle cx="10.4" cy="9.1" r="1.65" fill="currentColor" />
          <circle cx="14.3" cy="12" r="1.65" fill="currentColor" />
          <circle cx="10.4" cy="14.9" r="1.65" fill="currentColor" />
        </svg>
      </button>

      {/* osu!mania */}
      <button
        type="button"
        role="tab"
        aria-selected={activeMode === 'mania'}
        className={`osu-mode-btn ${activeMode === 'mania' ? 'active' : ''}`}
        title="osu!mania"
        onClick={() => onChange('mania')}
      >
        <svg width="24" height="24" viewBox="0 0 24 24" fill="none" aria-hidden="true">
          <circle cx="12" cy="12" r="9.2" stroke="currentColor" strokeWidth="2.25" />
          <rect x="8.15" y="9.1" width="1.95" height="5.8" rx="0.975" fill="currentColor" />
          <rect x="11.025" y="6.4" width="1.95" height="11.2" rx="0.975" fill="currentColor" />
          <rect x="13.9" y="9.1" width="1.95" height="5.8" rx="0.975" fill="currentColor" />
        </svg>
      </button>
    </div>
  );
}

function fmtMs(ms: number): string {
  const s = Math.max(0, Math.floor(ms / 1000));
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return `${m}:${rem.toString().padStart(2, '0')}`;
}

export default function App() {
  const [initData, setInitData] = useState<AppInitPayload | null>(null);
  const [config, setAppConfig] = useState<PublicAppConfig | null>(null);
  const [skins, setSkins] = useState<SkinListEntry[]>([]);
  const [skinSummary, setSkinSummary] = useState<SkinSummary | null>(null);

  const [activeMode, setActiveMode] = useState<GameMode>(() => {
    try {
      return localStorage.getItem('tfgosu_active_mode') === 'mania' ? 'mania' : 'osu';
    } catch {
      return 'osu';
    }
  });
  const [session, setSession] = useState<PreparedSessionPayload | null>(null);
  const [renderCfg, setRenderCfg] = useState<RenderConfig>(() => {
    try {
      const saved = localStorage.getItem('tfgosu_render_cfg');
      if (saved) {
        return sanitizeStoredConfig(JSON.parse(saved));
      }
    } catch {
      // ignore invalid storage
    }
    return DEFAULT_CONFIG;
  });
  const [fpsInput, setFpsInput] = useState<string>(String(renderCfg.fps));
  const [scrollSpeedInput, setScrollSpeedInput] = useState<string>(
    renderCfg.mania_scroll_speed.toFixed(1),
  );

  useEffect(() => {
    try {
      localStorage.setItem('tfgosu_active_mode', activeMode);
    } catch {
      // ignore storage errors
    }
  }, [activeMode]);

  useEffect(() => {
    try {
      localStorage.setItem('tfgosu_render_cfg', JSON.stringify(renderCfg));
    } catch {
      // ignore storage errors
    }
  }, [renderCfg]);
  const [outputPath, setOutputPath] = useState<string>('');

  const [previewMode, setPreviewMode] = useState<'gameplay' | 'end'>('gameplay');
  const [previewTimeMs, setPreviewTimeMs] = useState<number>(0);
  const [preview, setPreview] = useState<PreviewFramePayload | null>(null);
  const [previewBusy, setPreviewBusy] = useState(false);

  const [busyLabel, setBusyLabel] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [isDragging, setIsDragging] = useState(false);

  const [rendering, setRendering] = useState(false);
  const [progress, setProgress] = useState<RenderProgress | null>(null);
  const [finished, setFinished] = useState<RenderFinishedEvent | null>(null);

  const [oauthOpen, setOauthOpen] = useState(false);
  const [oauthStatus, setOauthStatus] = useState<{ ok: boolean; text: string } | null>(null);
  const [pendingAuthScore, setPendingAuthScore] = useState<OnlineReplayScore | null>(null);

  const previewSeqRef = useRef(0);

  // Initial load + Tauri events
  useEffect(() => {
    invoke<AppInitPayload>('get_app_init')
      .then((res) => {
        setInitData(res);
        setAppConfig(res.config);
        setSkins(res.available_skins);
        setSkinSummary(res.skin_summary);
      })
      .catch((e) => setErrorMsg(`Ошибка инициализации: ${e}`));

    const unlistenProgress = listen<RenderProgress>('render-progress', (ev) => {
      setProgress(ev.payload);
    });
    const unlistenFinished = listen<RenderFinishedEvent>('render-finished', (ev) => {
      setRendering(false);
      setFinished(ev.payload);
      if (!ev.payload.ok && ev.payload.error) {
        setErrorMsg(ev.payload.error);
      }
    });
    const unlistenOAuth = listen<OAuthStatusEvent>('oauth-status', async (ev) => {
      setOauthStatus({ ok: ev.payload.ok, text: ev.payload.message });
      if (ev.payload.ok) {
        try {
          const updated = await invoke<PublicAppConfig>('reload_oauth_token_into_state');
          setAppConfig(updated);
          if (updated.has_oauth_token) {
            setErrorMsg(null);
            setPendingAuthScore(null);
          }
        } catch {
          // ignore
        }
      }
    });

    return () => {
      unlistenProgress.then((u) => u());
      unlistenFinished.then((u) => u());
      unlistenOAuth.then((u) => u());
    };
  }, []);

  // Refresh preview helper
  const refreshPreview = async (
    targetSession: PreparedSessionPayload | null,
    tMs: number,
    endScreen: boolean,
    cfg: RenderConfig,
  ) => {
    if (!targetSession) return;
    const seq = ++previewSeqRef.current;
    setPreviewBusy(true);
    try {
      const res = await invoke<PreviewFramePayload>('render_preview_frame_cmd', {
        timeMs: endScreen ? null : tMs,
        showEndScreen: endScreen,
        config: cfg,
      });
      if (seq === previewSeqRef.current) {
        setPreview(res);
      }
    } catch (e) {
      if (seq === previewSeqRef.current) {
        setErrorMsg(`Ошибка превью GPU: ${e}`);
      }
    } finally {
      if (seq === previewSeqRef.current) {
        setPreviewBusy(false);
      }
    }
  };

  // Auto-update preview when sliders/toggles/skin change
  useEffect(() => {
    if (!session) return;
    const timer = setTimeout(() => {
      refreshPreview(session, previewTimeMs, previewMode === 'end', renderCfg);
    }, 90);
    return () => clearTimeout(timer);
  }, [session, previewTimeMs, previewMode, renderCfg, skinSummary]);

  const applyPreparedSession = (res: PreparedSessionPayload) => {
    setSession(res);
    setActiveMode(res.replay.mode === 3 ? 'mania' : 'osu');
    setOutputPath(res.suggested_output_path);
    setPendingAuthScore(null);
    const midT =
      res.beatmap.first_object_ms +
      (res.beatmap.last_object_end_ms - res.beatmap.first_object_ms) * 0.35;
    setPreviewMode('gameplay');
    setPreviewTimeMs(midT);
  };

  const handleLoadOsrPath = async (osrPath: string, beatmapsetId?: number) => {
    try {
      setErrorMsg(null);
      setPendingAuthScore(null);
      setFinished(null);
      setBusyLabel('Парсинг .osr, поиск карты на зеркалах и расчёт PP...');
      const res = await invoke<PreparedSessionPayload>('load_osr_and_beatmap', {
        osrPath,
        beatmapsetId: beatmapsetId ?? null,
      });
      applyPreparedSession(res);
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusyLabel(null);
    }
  };

  const handleLookupUser = async (
    username: string,
    mode: GameMode,
  ): Promise<OnlineUserProfile> => {
    setErrorMsg(null);
    setPendingAuthScore(null);
    try {
      return await invoke<OnlineUserProfile>('lookup_user_replays_cmd', { username, mode });
    } catch (e) {
      setErrorMsg(String(e));
      throw e;
    }
  };

  const handleSelectOnlineScore = async (score: OnlineReplayScore) => {
    try {
      setErrorMsg(null);
      setPendingAuthScore(null);
      setFinished(null);
      setBusyLabel(`Загрузка реплея #${score.score_id} и карты "${score.title}"...`);
      const res = await invoke<PreparedSessionPayload>('download_online_replay_cmd', {
        scoreId: score.score_id,
        beatmapsetId: score.beatmapset_id > 0 ? score.beatmapset_id : null,
        localOsrPath: score.local_osr_path,
      });
      applyPreparedSession(res);
    } catch (e) {
      const msg = String(e);
      if (msg.includes('NEED_REPLAY_AUTH:')) {
        setPendingAuthScore(score);
        setErrorMsg(msg.replace(/^NEED_REPLAY_AUTH:\s*/, ''));
      } else {
        setErrorMsg(msg);
      }
    } finally {
      setBusyLabel(null);
    }
  };

  const handleDownloadViaBrowser = async (score: OnlineReplayScore) => {
    try {
      setErrorMsg(null);
      setFinished(null);
      setBusyLabel(
        `Открыт браузер для osu.ppy.sh/scores/${score.score_id}/download — ожидаю .osr в Загрузках...`,
      );
      const res = await invoke<PreparedSessionPayload>('download_replay_via_browser_cmd', {
        scoreId: score.score_id,
        beatmapsetId: score.beatmapset_id > 0 ? score.beatmapset_id : null,
      });
      applyPreparedSession(res);
    } catch (e) {
      setPendingAuthScore(score);
      setErrorMsg(String(e));
    } finally {
      setBusyLabel(null);
    }
  };

  const handleSelectSkin = async (path: string) => {
    try {
      setErrorMsg(null);
      setBusyLabel('Загрузка скина и распаковка ассетов...');
      const summary = await invoke<SkinSummary>('select_skin_cmd', { path });
      setSkinSummary(summary);
      if (config) {
        setAppConfig({ ...config, selected_skin_path: path });
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusyLabel(null);
    }
  };

  const handleImportOsk = async (sourcePath: string) => {
    try {
      setErrorMsg(null);
      setBusyLabel('Импорт .osk архива скина...');
      const [summary, list] = await invoke<[SkinSummary, SkinListEntry[]]>('import_skin_osk_cmd', {
        sourcePath,
      });
      setSkinSummary(summary);
      setSkins(list);
      if (config) {
        setAppConfig({ ...config, selected_skin_path: summary.path });
      }
    } catch (e) {
      setErrorMsg(String(e));
    } finally {
      setBusyLabel(null);
    }
  };

  const handleScanSkinFolder = async (dir: string) => {
    try {
      const list = await invoke<SkinListEntry[]>('scan_skins_cmd', { extraDir: dir });
      setSkins(list);
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  // Native Tauri file drag-and-drop (.osr / .osk)
  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((event) => {
      if (event.payload.type === 'enter' || event.payload.type === 'over') {
        setIsDragging(true);
      } else if (event.payload.type === 'leave') {
        setIsDragging(false);
      } else if (event.payload.type === 'drop') {
        setIsDragging(false);
        const paths = event.payload.paths;
        for (const p of paths) {
          const low = p.toLowerCase();
          if (low.endsWith('.osr')) {
            handleLoadOsrPath(p);
          } else if (low.endsWith('.osk')) {
            handleImportOsk(p);
          }
        }
      }
    });
    return () => {
      unlisten.then((u) => u());
    };
  }, [config]);

  const handlePickOutputPath = async () => {
    const chosen = await save({
      title: 'Сохранить видео реплея',
      defaultPath: outputPath || 'replay.mp4',
      filters: [{ name: 'MP4 Video', extensions: ['mp4'] }],
    });
    if (chosen) {
      setOutputPath(chosen);
    }
  };

  const handleStartRender = async () => {
    if (!session || rendering) return;
    setErrorMsg(null);
    setFinished(null);
    setProgress(null);
    setRendering(true);
    try {
      await invoke('start_render_video_cmd', {
        outputPath: outputPath || session.suggested_output_path,
        config: renderCfg,
      });
    } catch (e) {
      setRendering(false);
      setErrorMsg(String(e));
    }
  };

  const handleCancelRender = async () => {
    await invoke('cancel_render_cmd');
  };

  const openPath = async (path: string, selectFile: boolean) => {
    try {
      await invoke('open_in_explorer_cmd', { path, selectFile });
    } catch (e) {
      setErrorMsg(String(e));
    }
  };

  return (
    <div className="app-shell">
      {/* Top Bar */}
      <header className="topbar">
        <div style={{ display: 'flex', alignItems: 'center', gap: 18 }}>
          <div className="brand">
            <div className="brand-logo">TF</div>
            <div>
              <div className="brand-title">TFGosu Renderer</div>
              <div className="brand-sub">
                Аппаратный GPU + NVENC рендерер {activeMode === 'mania' ? 'osu!mania' : 'osu!standard'} реплеев
              </div>
            </div>
          </div>

          <OsuModeSwitcher activeMode={activeMode} onChange={setActiveMode} />
        </div>

        <div className="topbar-right">
          {preview && (
            <span className="pill accent">
              <Cpu size={13} />
              {preview.adapter_name}
            </span>
          )}
          {initData && (
            <span className={`pill ${initData.encoder_caps.ffmpeg_found ? 'ok' : ''}`}>
              <Film size={13} />
              {initData.encoder_caps.ffmpeg_found
                ? `FFmpeg: ${initData.encoder_caps.available_h264_encoders.join(' / ')}`
                : 'FFmpeg не найден'}
            </span>
          )}
          <span className="pill">
            {renderCfg.height}p {renderCfg.fps}fps H.264
          </span>
        </div>
      </header>

      {/* Main Split Studio */}
      <div className="workspace">
        <aside className="sidebar">
          <ReplaySourcePanel
            activeMode={activeMode}
            defaultUsername={config?.last_username ?? 'ttfotg'}
            hasOauthToken={config?.has_oauth_token ?? false}
            isDraggingOsr={isDragging}
            busyLabel={busyLabel || (rendering ? 'render' : null)}
            activeOsrPath={session?.replay.osr_path ?? null}
            onLoadOsrPath={handleLoadOsrPath}
            onLookupUser={handleLookupUser}
            onSelectOnlineScore={handleSelectOnlineScore}
            onOpenOAuth={() => setOauthOpen(true)}
          />

          <SkinPanel
            activeMode={activeMode}
            skins={skins}
            selectedSkinPath={config?.selected_skin_path ?? initData?.default_skin_path ?? ''}
            skinSummary={skinSummary}
            busy={!!busyLabel || rendering}
            onSelectSkin={handleSelectSkin}
            onImportOsk={handleImportOsk}
            onScanFolder={handleScanSkinFolder}
          />
        </aside>

        <main className="main-stage">
          {errorMsg && (
            <div className="error-banner" style={{ flexWrap: 'wrap', gap: 8 }}>
              <span style={{ flex: 1, minWidth: 220 }}>{errorMsg}</span>
              <div style={{ display: 'flex', gap: 6, flexWrap: 'wrap' }}>
                {pendingAuthScore && (
                  <>
                    <button
                      className="btn btn-primary btn-sm"
                      disabled={!!busyLabel}
                      onClick={() => handleDownloadViaBrowser(pendingAuthScore)}
                    >
                      <ExternalLink size={12} />
                      Скачать через браузер (без OAuth)
                    </button>
                    <button
                      className="btn btn-sm"
                      onClick={() => {
                        setOauthOpen(true);
                      }}
                    >
                      <KeyRound size={12} />
                      Настроить OAuth
                    </button>
                  </>
                )}
                <button
                  className="btn btn-sm"
                  onClick={() => {
                    setErrorMsg(null);
                    setPendingAuthScore(null);
                  }}
                >
                  Скрыть
                </button>
              </div>
            </div>
          )}

          {busyLabel && (
            <div className="pill accent" style={{ alignSelf: 'flex-start', padding: '7px 14px' }}>
              <RefreshCw size={14} />
              {busyLabel}
            </div>
          )}

          {!session ? (
            <div
              className="panel"
              style={{
                justifyContent: 'center',
                alignItems: 'center',
                textAlign: 'center',
                padding: '32px 28px',
              }}
            >
              <MonitorPlay size={42} color="#f472b6" />
              <div style={{ fontSize: 18, fontWeight: 700, marginTop: 6 }}>
                Загрузите реплей <code>.osr</code> ({activeMode === 'mania' ? 'osu!mania' : 'osu!standard'}) или найдите игрока слева
              </div>
              <p className="hint" style={{ maxWidth: 520, margin: 0 }}>
                Приложение автоматически скачает карту с osu! зеркал по MD5, подтянет скин (при
                отсутствии ассетов — оригинальный дефолтный скин <code>osu!lazer</code>), учтёт
                правила отображения суждений 300/MAX и отрендерит 1-в-1 видео с живым PP и End
                Screen.
              </p>
            </div>
          ) : (
            <>
              {/* Hero Map & Stats Banner */}
              <div className="hero-banner">
                {session.beatmap.background_data_url && (
                  <div
                    className="hero-bg"
                    style={{ backgroundImage: `url(${session.beatmap.background_data_url})` }}
                  />
                )}
                <div className="hero-overlay">
                  <div style={{ minWidth: 240, flex: 1 }}>
                    <div style={{ fontSize: 17, fontWeight: 800 }}>
                      {session.beatmap.artist} - {session.beatmap.title}
                    </div>
                    <div style={{ fontSize: 13, color: '#cbd5e1', marginTop: 2 }}>
                      [{session.beatmap.version}] • маппер {session.beatmap.creator}
                    </div>
                    <div
                      style={{
                        display: 'flex',
                        flexWrap: 'wrap',
                        gap: 6,
                        marginTop: 8,
                        alignItems: 'center',
                      }}
                    >
                      <span className="tag mod">
                        {session.replay.mode === 3
                          ? `osu!mania ${session.beatmap.key_count ?? Math.round(session.beatmap.cs)}K`
                          : 'osu!standard'}
                      </span>
                      <span className="tag">Игрок: {session.replay.player_name}</span>
                      {session.replay.mode === 3 ? (
                        <>
                          <span className="tag">
                            {session.beatmap.key_count ?? Math.round(session.beatmap.cs)}K • OD{' '}
                            {(session.beatmap.effective_od ?? session.beatmap.od).toFixed(1)} • HP{' '}
                            {session.beatmap.hp.toFixed(1)}
                          </span>
                          <span className="tag">
                            MAX:{session.stats.count_geki} / 300:{session.stats.count_300} / 200:
                            {session.stats.count_katu} / 100:{session.stats.count_100} / 50:
                            {session.stats.count_50} / ✕:{session.stats.count_miss}
                          </span>
                        </>
                      ) : (
                        <>
                          <span className="tag">
                            AR {(session.beatmap.effective_ar ?? session.beatmap.ar).toFixed(1)} • CS{' '}
                            {session.beatmap.cs.toFixed(1)} • OD{' '}
                            {(session.beatmap.effective_od ?? session.beatmap.od).toFixed(1)}
                          </span>
                          <span className="tag">
                            300:{session.stats.count_300} / 100:{session.stats.count_100} / 50:
                            {session.stats.count_50} / ✕:{session.stats.count_miss}
                          </span>
                        </>
                      )}
                      {(session.beatmap.has_video || session.beatmap.has_storyboard) && (
                        <span className="tag pp">
                          {renderCfg.show_beatmap_video ? 'Анимация фона: вкл' : 'Анимация фона: выкл'}
                        </span>
                      )}
                      {session.replay.mods.map((m) => (
                        <span key={m} className="tag mod">
                          {m}
                          {(m === 'DT' || m === 'NC' || m === 'HT' || m === 'DC') &&
                          Math.abs(session.replay.clock_rate - (m === 'HT' || m === 'DC' ? 0.75 : 1.5)) > 0.005
                            ? ` ${session.replay.clock_rate.toFixed(2)}x`
                            : ''}
                        </span>
                      ))}
                    </div>
                  </div>

                  <div className="stat-grid">
                    <div className="stat-box">
                      <div className="stat-label">Ранг / Acc</div>
                      <div className="stat-value">
                        <span className={`rank-${session.stats.rank}`}>{session.stats.rank}</span>{' '}
                        {session.stats.accuracy.toFixed(2)}%
                      </div>
                    </div>
                    <div className="stat-box">
                      <div className="stat-label">Комбо</div>
                      <div className="stat-value">{session.stats.max_combo}x</div>
                    </div>
                    <div className="stat-box">
                      <div className="stat-label">Звёздность / UR</div>
                      <div className="stat-value">
                        {session.stats.star_rating.toFixed(2)}* •{' '}
                        {session.stats.unstable_rate.toFixed(1)}
                      </div>
                    </div>
                    <div
                      className="stat-box"
                      style={{
                        borderColor: 'rgba(244, 114, 182, 0.45)',
                        background: 'rgba(244, 114, 182, 0.1)',
                      }}
                    >
                      <div className="stat-label" style={{ color: '#f9a8d4' }}>
                        Performance (osu!lazer)
                      </div>
                      <div className="stat-value" style={{ color: '#fbcfe8' }}>
                        {session.stats.pp.toFixed(2)} pp
                      </div>
                    </div>
                  </div>
                </div>
              </div>

              {/* GPU Live Preview + Timeline Scrubber */}
              <section className="panel">
                <div className="panel-header">
                  <div className="panel-title">
                    <Eye size={15} />
                    GPU Предпросмотр (wgpu MSAA)
                  </div>
                  <div className="preview-controls">
                    <button
                      className={`btn btn-sm ${previewMode === 'gameplay' ? 'btn-primary' : ''}`}
                      onClick={() => setPreviewMode('gameplay')}
                    >
                      <Activity size={13} />
                      Геймплей
                    </button>
                    <button
                      className={`btn btn-sm ${previewMode === 'end' ? 'btn-primary' : ''}`}
                      onClick={() => setPreviewMode('end')}
                    >
                      <Trophy size={13} />
                      End Screen ({renderCfg.end_screen_seconds.toFixed(0)}с)
                    </button>
                    <button
                      className="btn btn-sm"
                      disabled={previewBusy}
                      onClick={() =>
                        refreshPreview(session, previewTimeMs, previewMode === 'end', renderCfg)
                      }
                    >
                      <RefreshCw size={13} />
                    </button>
                  </div>
                </div>

                <div className="preview-stage">
                  {preview ? (
                    <img className="preview-img" src={preview.data_url} alt="GPU Preview" />
                  ) : (
                    <div className="hint">Рендеринг кадра GPU...</div>
                  )}
                </div>

                {previewMode === 'gameplay' && (
                  <div className="scrubber-wrap">
                    <span className="hint" style={{ minWidth: 44 }}>
                      {fmtMs(previewTimeMs)}
                    </span>
                    <input
                      type="range"
                      style={{ flex: 1 }}
                      min={Math.floor(session.beatmap.gameplay_start_ms)}
                      max={Math.ceil(session.beatmap.last_object_end_ms)}
                      step={50}
                      value={Math.round(previewTimeMs)}
                      onChange={(e) => setPreviewTimeMs(Number(e.target.value))}
                    />
                    <span className="hint" style={{ minWidth: 44, textAlign: 'right' }}>
                      {fmtMs(session.beatmap.last_object_end_ms)}
                    </span>
                  </div>
                )}
              </section>
            </>
          )}

          {/* Render Settings (mode-aware for osu!standard & osu!mania) */}
          <section className="panel">
            <div className="panel-header">
              <div className="panel-title">
                <Sliders size={15} />
                Настройки рендера и скина ({activeMode === 'mania' ? 'osu!mania' : 'osu!standard'})
              </div>
              {session &&
                ((session.replay.mode === 3 && activeMode !== 'mania') ||
                  (session.replay.mode === 0 && activeMode !== 'osu')) && (
                  <span className="hint">
                    Текущий реплей: {session.replay.mode === 3 ? 'osu!mania' : 'osu!standard'}
                  </span>
                )}
            </div>

            {activeMode === 'mania' && (
              <div className="settings-grid">
                <div className="slider-item">
                  <div className="slider-head">
                    <span>Скорость нот (Scroll Speed)</span>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 4 }}>
                      {[18, 24, 28, 32].map((sp) => (
                        <button
                          key={sp}
                          type="button"
                          className={`btn btn-sm ${Math.abs(renderCfg.mania_scroll_speed - sp) < 0.05 ? 'btn-primary' : ''}`}
                          style={{ padding: '1px 6px', fontSize: 10 }}
                          onClick={() => {
                            setScrollSpeedInput(sp.toFixed(1));
                            setRenderCfg({ ...renderCfg, mania_scroll_speed: sp });
                          }}
                        >
                          {sp}
                        </button>
                      ))}
                    </div>
                  </div>
                  <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                    <input
                      type="range"
                      style={{ flex: 1 }}
                      min={1}
                      max={40}
                      step={0.1}
                      value={renderCfg.mania_scroll_speed}
                      onChange={(e) => {
                        const v = Number(e.target.value);
                        setScrollSpeedInput(v.toFixed(1));
                        setRenderCfg({ ...renderCfg, mania_scroll_speed: v });
                      }}
                    />
                    <input
                      type="number"
                      min={1}
                      max={40}
                      step={0.1}
                      value={scrollSpeedInput}
                      style={{ width: 68, padding: '5px 7px' }}
                      onChange={(e) => {
                        const raw = e.target.value;
                        setScrollSpeedInput(raw);
                        const num = parseFloat(raw);
                        if (!Number.isNaN(num) && num >= 1 && num <= 40) {
                          setRenderCfg({ ...renderCfg, mania_scroll_speed: num });
                        }
                      }}
                      onBlur={() => {
                        const num = parseFloat(scrollSpeedInput);
                        const clamped = Number.isNaN(num)
                          ? 24.0
                          : Math.max(1.0, Math.min(40.0, num));
                        setScrollSpeedInput(clamped.toFixed(1));
                        setRenderCfg({ ...renderCfg, mania_scroll_speed: clamped });
                      }}
                    />
                  </div>
                  <span className="hint" style={{ fontSize: 11 }}>
                    Окно видимости: <b>{Math.round(11485 / renderCfg.mania_scroll_speed)} мс</b> (шкала osu!lazer 1–40)
                  </span>
                </div>

                <div className="slider-item">
                  <span className="hint">Направление скролла (Downscroll / Upscroll)</span>
                  <select
                    value={renderCfg.mania_scroll_direction}
                    onChange={(e) =>
                      setRenderCfg({
                        ...renderCfg,
                        mania_scroll_direction: e.target.value as ManiaScrollDirection,
                      })
                    }
                  >
                    <option value="skin_default">По правилам скина (skin.ini)</option>
                    <option value="down">Downscroll (сверху вниз ↓)</option>
                    <option value="up">Upscroll (снизу вверх ↑)</option>
                  </select>
                </div>

                <div className="slider-item">
                  <span className="hint">Суждения 300 / MAX (правила скина)</span>
                  <select
                    value={renderCfg.mania_judgement_visibility}
                    onChange={(e) =>
                      setRenderCfg({
                        ...renderCfg,
                        mania_judgement_visibility: e.target.value as ManiaJudgementVisibility,
                      })
                    }
                  >
                    <option value="skin_default">По правилам скина (1-в-1 как в игре)</option>
                    <option value="show_all">Показывать все (MAX, 300, 200...)</option>
                    <option value="hide_max_only">Скрывать только MAX (300g)</option>
                    <option value="hide_max_and_300">Скрывать MAX и 300 (только ≤200)</option>
                  </select>
                </div>

                <div className="slider-item">
                  <div className="slider-head">
                    <span>Смещение поля по X</span>
                    <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
                      <b>
                        {renderCfg.mania_stage_offset_x > 0 ? '+' : ''}
                        {Math.round(renderCfg.mania_stage_offset_x)} px
                      </b>
                      {Math.abs(renderCfg.mania_stage_offset_x) > 0.5 && (
                        <button
                          type="button"
                          className="btn btn-sm"
                          style={{ padding: '1px 6px', fontSize: 10 }}
                          onClick={() =>
                            setRenderCfg({ ...renderCfg, mania_stage_offset_x: 0 })
                          }
                        >
                          0
                        </button>
                      )}
                    </div>
                  </div>
                  <input
                    type="range"
                    min={-400}
                    max={400}
                    step={5}
                    value={renderCfg.mania_stage_offset_x}
                    onChange={(e) =>
                      setRenderCfg({
                        ...renderCfg,
                        mania_stage_offset_x: Number(e.target.value),
                      })
                    }
                  />
                </div>
              </div>
            )}

            <div className="settings-grid">
              {activeMode === 'mania' && (
                <>
                  <label className="toggle-item">
                    <span>Брать скорость из модов реплея (если задана)</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.mania_auto_scroll_speed}
                      onChange={(e) =>
                        setRenderCfg({
                          ...renderCfg,
                          mania_auto_scroll_speed: e.target.checked,
                        })
                      }
                    />
                  </label>
                  <label className="toggle-item">
                    <span>Constant Speed (отключить SV ускорения)</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.mania_constant_speed}
                      onChange={(e) =>
                        setRenderCfg({
                          ...renderCfg,
                          mania_constant_speed: e.target.checked,
                        })
                      }
                    />
                  </label>
                  <label className="toggle-item">
                    <span>Тактовые линии (Barlines)</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.mania_show_barlines}
                      onChange={(e) =>
                        setRenderCfg({
                          ...renderCfg,
                          mania_show_barlines: e.target.checked,
                        })
                      }
                    />
                  </label>
                  <label className="toggle-item">
                    <span>Раскраска нот по ритму (1/1, 1/2, 1/3, 1/4...)</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.mania_timing_based_note_colouring}
                      onChange={(e) =>
                        setRenderCfg({
                          ...renderCfg,
                          mania_timing_based_note_colouring: e.target.checked,
                        })
                      }
                    />
                  </label>
                </>
              )}

              <label className="toggle-item">
                <span>Показывать счётчик PP (Live + End Screen)</span>
                <input
                  type="checkbox"
                  checked={renderCfg.show_pp_counter}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, show_pp_counter: e.target.checked })
                  }
                />
              </label>
              <label className="toggle-item">
                <span>Hit Error Meter</span>
                <input
                  type="checkbox"
                  checked={renderCfg.show_hit_error_meter}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, show_hit_error_meter: e.target.checked })
                  }
                />
              </label>
              <label className="toggle-item">
                <span>Key Counter (клавиши)</span>
                <input
                  type="checkbox"
                  checked={renderCfg.show_key_counter}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, show_key_counter: e.target.checked })
                  }
                />
              </label>
              <label className="toggle-item">
                <span>Combo Bursts</span>
                <input
                  type="checkbox"
                  checked={renderCfg.show_combo_burst}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, show_combo_burst: e.target.checked })
                  }
                />
              </label>
              {activeMode === 'osu' && (
                <>
                  <label className="toggle-item">
                    <span>Крестик при слайдербрейках</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.show_slider_break_cross}
                      onChange={(e) =>
                        setRenderCfg({
                          ...renderCfg,
                          show_slider_break_cross: e.target.checked,
                        })
                      }
                    />
                  </label>
                  <label className="toggle-item">
                    <span>Snaking слайдеры</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.snaking_sliders}
                      onChange={(e) =>
                        setRenderCfg({ ...renderCfg, snaking_sliders: e.target.checked })
                      }
                    />
                  </label>
                  <label className="toggle-item">
                    <span>Только цвета комбо скина (игнор. карту)</span>
                    <input
                      type="checkbox"
                      checked={renderCfg.ignore_beatmap_combo_colours}
                      onChange={(e) =>
                        setRenderCfg({
                          ...renderCfg,
                          ignore_beatmap_combo_colours: e.target.checked,
                        })
                      }
                    />
                  </label>
                </>
              )}
              <label className="toggle-item">
                <span>Видео и анимация фона карты</span>
                <input
                  type="checkbox"
                  checked={renderCfg.show_beatmap_video}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, show_beatmap_video: e.target.checked })
                  }
                />
              </label>
              <label className="toggle-item">
                <span>Hit Lighting (свечение)</span>
                <input
                  type="checkbox"
                  checked={renderCfg.hit_lighting}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, hit_lighting: e.target.checked })
                  }
                />
              </label>
              <label className="toggle-item">
                <span>Игнорировать хитсаунды карты</span>
                <input
                  type="checkbox"
                  checked={renderCfg.ignore_beatmap_hitsounds}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, ignore_beatmap_hitsounds: e.target.checked })
                  }
                />
              </label>
            </div>

            <div className="settings-grid">
              <div className="slider-item">
                <div className="slider-head">
                  <span>Затемнение фона (Background Dim)</span>
                  <b>{Math.round(renderCfg.background_dim * 100)}%</b>
                </div>
                <input
                  type="range"
                  min={0}
                  max={1}
                  step={0.02}
                  value={renderCfg.background_dim}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, background_dim: Number(e.target.value) })
                  }
                />
              </div>
              {activeMode === 'osu' && (
                <div className="slider-item">
                  <div className="slider-head">
                    <span>Размер курсора</span>
                    <b>{renderCfg.cursor_size.toFixed(2)}x</b>
                  </div>
                  <input
                    type="range"
                    min={0.5}
                    max={2.0}
                    step={0.05}
                    value={renderCfg.cursor_size}
                    onChange={(e) =>
                      setRenderCfg({ ...renderCfg, cursor_size: Number(e.target.value) })
                    }
                  />
                </div>
              )}
              <div className="slider-item">
                <div className="slider-head">
                  <span>Громкость музыки</span>
                  <b>{Math.round(renderCfg.music_volume * 100)}%</b>
                </div>
                <input
                  type="range"
                  min={0}
                  max={1}
                  step={0.05}
                  value={renderCfg.music_volume}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, music_volume: Number(e.target.value) })
                  }
                />
              </div>
              <div className="slider-item">
                <div className="slider-head">
                  <span>Громкость хитсаундов</span>
                  <b>{Math.round(renderCfg.hitsound_volume * 100)}%</b>
                </div>
                <input
                  type="range"
                  min={0}
                  max={1}
                  step={0.05}
                  value={renderCfg.hitsound_volume}
                  onChange={(e) =>
                    setRenderCfg({ ...renderCfg, hitsound_volume: Number(e.target.value) })
                  }
                />
              </div>
            </div>
          </section>

          {/* Video Encoding & Export */}
          <section className="render-box">
            <div className="settings-grid">
              <div className="slider-item">
                <span className="hint">Разрешение видео</span>
                <select
                  value={`${renderCfg.width}x${renderCfg.height}`}
                  disabled={rendering}
                  onChange={(e) => {
                    const [w, h] = e.target.value.split('x').map(Number);
                    setRenderCfg({
                      ...renderCfg,
                      width: w,
                      height: h,
                    });
                  }}
                >
                  <option value="256x144">144p (256×144)</option>
                  <option value="640x360">360p (640×360)</option>
                  <option value="1280x720">720p HD (1280×720)</option>
                  <option value="1920x1080">1080p FullHD (1920×1080)</option>
                  <option value="2048x1152">2K (2048×1152)</option>
                  <option value="2560x1440">1440p / 2K QHD (2560×1440)</option>
                </select>
              </div>

              <div className="slider-item">
                <div className="slider-head">
                  <span>FPS (своё значение)</span>
                  <div style={{ display: 'flex', gap: 4 }}>
                    {[30, 60, 120, 240].map((preset) => (
                      <button
                        key={preset}
                        type="button"
                        className={`btn btn-sm ${renderCfg.fps === preset ? 'btn-primary' : ''}`}
                        disabled={rendering}
                        style={{ padding: '1px 6px', fontSize: 10 }}
                        onClick={() => {
                          setFpsInput(String(preset));
                          setRenderCfg({ ...renderCfg, fps: preset });
                        }}
                      >
                        {preset}
                      </button>
                    ))}
                  </div>
                </div>
                <input
                  type="number"
                  min={1}
                  max={480}
                  step={1}
                  disabled={rendering}
                  value={fpsInput}
                  onChange={(e) => {
                    const val = e.target.value;
                    setFpsInput(val);
                    const parsed = parseInt(val, 10);
                    if (!Number.isNaN(parsed) && parsed >= 1 && parsed <= 480) {
                      setRenderCfg({ ...renderCfg, fps: parsed });
                    }
                  }}
                  onBlur={() => {
                    const parsed = parseInt(fpsInput, 10);
                    const clamped = Number.isNaN(parsed)
                      ? 60
                      : Math.max(1, Math.min(480, parsed));
                    setFpsInput(String(clamped));
                    setRenderCfg({ ...renderCfg, fps: clamped });
                  }}
                />
              </div>

              <div className="slider-item">
                <span className="hint">H.264 Энкодер</span>
                <select
                  value={renderCfg.encoder}
                  disabled={rendering}
                  onChange={(e) =>
                    setRenderCfg({
                      ...renderCfg,
                      encoder: e.target.value as RenderConfig['encoder'],
                    })
                  }
                >
                  <option value="Auto">
                    Авто ({initData?.encoder_caps.recommended ?? 'Nvenc'})
                  </option>
                  <option value="Nvenc">NVIDIA NVENC (h264_nvenc)</option>
                  <option value="Qsv">Intel QuickSync (h264_qsv)</option>
                  <option value="Amf">AMD AMF (h264_amf)</option>
                  <option value="Libx264">CPU x264 (libx264)</option>
                </select>
              </div>

              <div className="slider-item">
                <span className="hint">Сглаживание (Anti-Aliasing)</span>
                <select
                  value={String(renderCfg.ssaa_scale)}
                  disabled={rendering}
                  onChange={(e) =>
                    setRenderCfg({
                      ...renderCfg,
                      ssaa_scale: Number(e.target.value),
                    })
                  }
                >
                  <option value="2">4x MSAA + 2x SSAA (Ультра-гладко)</option>
                  <option value="1">4x MSAA + Mipmaps (Быстро)</option>
                </select>
              </div>

              <div className="slider-item">
                <div className="slider-head">
                  <span>Качество видео (CQ / CRF)</span>
                  <b>CQ {renderCfg.video_cq}</b>
                </div>
                <input
                  type="range"
                  min={10}
                  max={30}
                  step={1}
                  disabled={rendering}
                  value={renderCfg.video_cq}
                  onChange={(e) =>
                    setRenderCfg({
                      ...renderCfg,
                      video_cq: Number(e.target.value),
                    })
                  }
                />
              </div>

              <div className="slider-item">
                <div className="slider-head">
                  <span>End Screen (сек)</span>
                  <b>{renderCfg.end_screen_seconds.toFixed(1)} с</b>
                </div>
                <input
                  type="range"
                  min={0}
                  max={10}
                  step={0.5}
                  disabled={rendering}
                  value={renderCfg.end_screen_seconds}
                  onChange={(e) =>
                    setRenderCfg({
                      ...renderCfg,
                      end_screen_seconds: Number(e.target.value),
                    })
                  }
                />
              </div>
            </div>

            <div className="input-row" style={{ alignItems: 'center' }}>
              <input
                type="text"
                value={outputPath}
                disabled={rendering}
                onChange={(e) => setOutputPath(e.target.value)}
                placeholder="Путь сохранения .mp4 (подставится автоматически при выборе реплея)"
              />
              <button
                className="btn"
                disabled={rendering}
                onClick={handlePickOutputPath}
                style={{ flexShrink: 0 }}
              >
                <FolderOpen size={14} />
                Обзор...
              </button>
              {!rendering ? (
                <button
                  className="btn btn-primary"
                  disabled={!session || !!busyLabel}
                  onClick={handleStartRender}
                  style={{ flexShrink: 0, padding: '9px 18px' }}
                >
                  <Play size={15} />
                  Рендерить MP4
                </button>
              ) : (
                <button
                  className="btn btn-danger"
                  onClick={handleCancelRender}
                  style={{ flexShrink: 0, padding: '9px 18px' }}
                >
                  <Square size={14} />
                  Отменить
                </button>
              )}
            </div>

            {progress && (
              <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
                <div className="progress-track">
                  <div
                    className="progress-fill"
                    style={{ width: `${Math.min(100, progress.percent)}%` }}
                  />
                </div>
                <div
                  style={{
                    display: 'flex',
                    justifyContent: 'space-between',
                    fontSize: 12,
                    color: '#cbd5e1',
                  }}
                >
                  <span>
                    {progress.phase} ({progress.current_frame} / {progress.total_frames})
                  </span>
                  <span>
                    <b>{progress.percent.toFixed(1)}%</b> • {progress.fps.toFixed(1)} fps • ETA{' '}
                    {progress.eta_secs.toFixed(0)}с
                  </span>
                </div>
              </div>
            )}

            {finished?.ok && finished.output_path && (
              <div className="success-banner">
                <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
                  <CheckCircle2 size={16} />
                  <span>
                    Видео готово за {finished.elapsed_secs.toFixed(1)}с:{' '}
                    <code>{finished.output_path}</code>
                  </span>
                </div>
                <div style={{ display: 'flex', gap: 8 }}>
                  <button
                    className="btn btn-sm btn-primary"
                    onClick={() => openPath(finished.output_path!, false)}
                  >
                    Открыть видео
                  </button>
                  <button
                    className="btn btn-sm"
                    onClick={() => openPath(finished.output_path!, true)}
                  >
                    Показать в папке
                  </button>
                </div>
              </div>
            )}
          </section>
        </main>
      </div>

      {oauthOpen && config && (
        <OAuthModal
          config={config}
          statusMsg={oauthStatus}
          onClose={() => setOauthOpen(false)}
          onConfigUpdated={(updated) => {
            setAppConfig(updated);
            if (updated.has_oauth_token) {
              setErrorMsg(null);
              setPendingAuthScore(null);
            }
          }}
        />
      )}
    </div>
  );
}
