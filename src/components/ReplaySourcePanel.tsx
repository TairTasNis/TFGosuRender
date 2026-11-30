import { useEffect, useRef, useState } from 'react';
import { open } from '@tauri-apps/plugin-dialog';
import { Download, FileUp, FolderOpen, KeyRound, Search, User } from 'lucide-react';
import type { GameMode, OnlineReplayScore, OnlineUserProfile } from '../types';

interface ReplaySourcePanelProps {
  activeMode: GameMode;
  defaultUsername: string;
  hasOauthToken: boolean;
  isDraggingOsr: boolean;
  busyLabel: string | null;
  activeOsrPath: string | null;
  onLoadOsrPath: (path: string, beatmapsetId?: number) => Promise<void>;
  onLookupUser: (username: string, mode: GameMode) => Promise<OnlineUserProfile>;
  onSelectOnlineScore: (score: OnlineReplayScore) => Promise<void>;
  onOpenOAuth: () => void;
}

export function ReplaySourcePanel({
  activeMode,
  defaultUsername,
  hasOauthToken,
  isDraggingOsr,
  busyLabel,
  activeOsrPath,
  onLoadOsrPath,
  onLookupUser,
  onSelectOnlineScore,
  onOpenOAuth,
}: ReplaySourcePanelProps) {
  const [tab, setTab] = useState<'file' | 'user'>('file');
  const [username, setUsername] = useState(defaultUsername || 'ttfotg');
  const [profile, setProfile] = useState<OnlineUserProfile | null>(null);
  const [categoryFilter, setCategoryFilter] = useState<string>('all');
  const [searching, setSearching] = useState(false);
  const lastFetchedModeRef = useRef<GameMode>(activeMode);

  const pickOsrFile = async () => {
    const selected = await open({
      title: 'Выберите .osr файл реплея (osu!standard / osu!mania)',
      multiple: false,
      filters: [{ name: 'osu! Replay', extensions: ['osr'] }],
    });
    if (typeof selected === 'string' && selected.length > 0) {
      await onLoadOsrPath(selected);
    }
  };

  const handleSearchUser = async (modeOverride?: GameMode) => {
    const targetMode = modeOverride ?? activeMode;
    if (!username.trim() || searching) return;
    setSearching(true);
    try {
      const res = await onLookupUser(username.trim(), targetMode);
      lastFetchedModeRef.current = targetMode;
      setProfile(res);
      setCategoryFilter('all');
    } finally {
      setSearching(false);
    }
  };

  useEffect(() => {
    if (profile && lastFetchedModeRef.current !== activeMode && username.trim() && !searching) {
      handleSearchUser(activeMode);
    }
  }, [activeMode]);

  const filteredScores =
    profile?.scores.filter(
      (s) => categoryFilter === 'all' || s.category.toLowerCase() === categoryFilter,
    ) ?? [];

  return (
    <section className="panel">
      <div className="panel-header">
        <div className="panel-title">
          <FileUp size={15} />
          1. Реплей (.osr)
        </div>
        <button
          className={`btn btn-sm ${hasOauthToken ? '' : 'btn-primary'}`}
          onClick={onOpenOAuth}
          title="Настройка OAuth для скачивания онлайн-реплеев"
        >
          <KeyRound size={12} />
          {hasOauthToken ? 'OAuth OK' : 'OAuth Вход'}
        </button>
      </div>

      <div className="tabs">
        <button
          className={`tab-btn ${tab === 'file' ? 'active' : ''}`}
          onClick={() => setTab('file')}
        >
          <FolderOpen size={14} />
          Файл .osr
        </button>
        <button
          className={`tab-btn ${tab === 'user' ? 'active' : ''}`}
          onClick={() => setTab('user')}
        >
          <User size={14} />
          По нику osu!
        </button>
      </div>

      {tab === 'file' ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div
            className={`dropzone ${isDraggingOsr ? 'dragging' : ''}`}
            onClick={() => !busyLabel && pickOsrFile()}
          >
            <FileUp size={24} color="#f472b6" />
            <div style={{ fontSize: 13, fontWeight: 700 }}>
              Перетащите <code>.osr</code> файл сюда
            </div>
            <div className="hint">или нажмите, чтобы открыть проводник</div>
            <button
              className="btn btn-primary btn-sm"
              disabled={!!busyLabel}
              onClick={(e) => {
                e.stopPropagation();
                pickOsrFile();
              }}
            >
              Выбрать .osr файл
            </button>
          </div>
          {activeOsrPath && (
            <div
              className="hint"
              style={{
                whiteSpace: 'nowrap',
                overflow: 'hidden',
                textOverflow: 'ellipsis',
                padding: '0 2px',
              }}
              title={activeOsrPath}
            >
              Активен: <code>{activeOsrPath}</code>
            </div>
          )}
        </div>
      ) : (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
          <div className="input-row">
            <input
              type="text"
              placeholder="Никнейм игрока (напр. ttfotg)"
              value={username}
              onChange={(e) => setUsername(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === 'Enter') handleSearchUser();
              }}
            />
            <button
              className="btn btn-primary"
              disabled={searching || !!busyLabel}
              onClick={() => handleSearchUser()}
              style={{ flexShrink: 0 }}
            >
              <Search size={14} />
              {searching ? 'Поиск...' : 'Найти'}
            </button>
          </div>

          {profile && (
            <>
              <div className="profile-card">
                <img className="profile-avatar" src={profile.avatar_url} alt={profile.username} />
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div style={{ fontWeight: 700, fontSize: 13 }}>
                    {profile.username}{' '}
                    <span className="tag mod" style={{ marginLeft: 4 }}>
                      {activeMode === 'mania' ? 'osu!mania' : 'osu!standard'}
                    </span>
                  </div>
                  <div className="hint">
                    Доступно реплеев: {profile.scores.length} (ID #{profile.user_id})
                  </div>
                </div>
              </div>

              <div style={{ display: 'flex', gap: 4, flexWrap: 'wrap' }}>
                {(['all', 'best', 'recent', 'pinned', 'firsts'] as const).map((cat) => (
                  <button
                    key={cat}
                    className={`btn btn-sm ${categoryFilter === cat ? 'btn-primary' : ''}`}
                    onClick={() => setCategoryFilter(cat)}
                  >
                    {cat === 'all' ? 'Все' : cat.toUpperCase()}
                  </button>
                ))}
              </div>

              <div className="scores-list">
                {filteredScores.map((s) => (
                  <button
                    key={s.score_id}
                    className="score-item"
                    disabled={!!busyLabel}
                    onClick={() => onSelectOnlineScore(s)}
                  >
                    {s.cover_url ? (
                      <img className="score-cover" src={s.cover_url} alt={s.title} />
                    ) : (
                      <div className="score-cover" />
                    )}
                    <div className="score-meta">
                      <div className="score-title">
                        {s.artist} - {s.title}
                      </div>
                      <div className="score-sub">
                        [{s.version}] • {s.accuracy.toFixed(2)}% • {s.max_combo}x
                      </div>
                      <div className="score-badges">
                        {s.pp != null && <span className="tag pp">{Math.round(s.pp)}pp</span>}
                        {s.mods.map((m) => (
                          <span key={m} className="tag mod">
                            {m}
                          </span>
                        ))}
                        {s.local_osr_path ? (
                          <span className="tag local">Локальный .osr</span>
                        ) : (
                          <span className="tag">
                            <Download size={9} style={{ marginRight: 2 }} />
                            {hasOauthToken ? 'Онлайн .osr' : 'Онлайн (OAuth / браузер)'}
                          </span>
                        )}
                      </div>
                    </div>
                    <div className={`rank-badge rank-${s.rank}`}>{s.rank}</div>
                  </button>
                ))}
                {filteredScores.length === 0 && (
                  <div className="hint" style={{ textAlign: 'center', padding: 12 }}>
                    В этой категории нет скоров с доступным реплеем
                  </div>
                )}
              </div>
            </>
          )}
        </div>
      )}
    </section>
  );
}
