import { open } from '@tauri-apps/plugin-dialog';
import { FolderPlus, Layers, Palette, Sparkles, Upload } from 'lucide-react';
import type { GameMode, SkinListEntry, SkinSummary } from '../types';

interface SkinPanelProps {
  activeMode?: GameMode;
  skins: SkinListEntry[];
  selectedSkinPath: string;
  skinSummary: SkinSummary | null;
  busy: boolean;
  onSelectSkin: (path: string) => Promise<void>;
  onImportOsk: (path: string) => Promise<void>;
  onScanFolder: (dir: string) => Promise<void>;
}

export function SkinPanel({
  activeMode = 'osu',
  skins,
  selectedSkinPath,
  skinSummary,
  busy,
  onSelectSkin,
  onImportOsk,
  onScanFolder,
}: SkinPanelProps) {
  const handlePickOsk = async () => {
    const selected = await open({
      title: 'Импортировать скин osu! (.osk)',
      multiple: false,
      filters: [{ name: 'osu! Skin Archive', extensions: ['osk'] }],
    });
    if (typeof selected === 'string' && selected.length > 0) {
      await onImportOsk(selected);
    }
  };

  const handlePickSkinFolder = async () => {
    const selected = await open({
      title: 'Добавить папку со скинами или отдельный скин',
      directory: true,
      multiple: false,
    });
    if (typeof selected === 'string' && selected.length > 0) {
      await onScanFolder(selected);
    }
  };

  return (
    <section className="panel">
      <div className="panel-header">
        <div className="panel-title">
          <Palette size={15} />
          2. Скин (.osk)
        </div>
        <div style={{ display: 'flex', gap: 6 }}>
          <button className="btn btn-sm" disabled={busy} onClick={handlePickSkinFolder} title="Добавить папку">
            <FolderPlus size={13} />
          </button>
          <button className="btn btn-sm btn-primary" disabled={busy} onClick={handlePickOsk}>
            <Upload size={13} />
            Свой .osk
          </button>
        </div>
      </div>

      <select
        value={selectedSkinPath}
        disabled={busy}
        onChange={(e) => onSelectSkin(e.target.value)}
      >
        {skins.map((s) => (
          <option key={s.path} value={s.path}>
            {s.is_default ? '★ По умолчанию: ' : ''}
            {s.name}
            {s.path.startsWith('<builtin-') ? '' : s.is_osk ? ' (.osk)' : ' (папка)'}
          </option>
        ))}
        {skins.every((s) => s.path.toLowerCase() !== selectedSkinPath.toLowerCase()) &&
          selectedSkinPath && <option value={selectedSkinPath}>{selectedSkinPath}</option>}
      </select>

      {activeMode === 'mania' && (
        <div className="hint" style={{ fontSize: 11 }}>
          Недостающие элементы скина для osu!mania автоматически берутся из дефолтного скина osu!lazer.
        </div>
      )}

      {skinSummary && (
        <div className="skin-meta-grid">
          <div style={{ display: 'flex', justifyContent: 'space-between', alignItems: 'center', gap: 8 }}>
            <div style={{ minWidth: 0 }}>
              <div
                style={{
                  fontWeight: 700,
                  fontSize: 13,
                  whiteSpace: 'nowrap',
                  overflow: 'hidden',
                  textOverflow: 'ellipsis',
                }}
              >
                {skinSummary.name}
              </div>
              <div className="hint">
                Автор: {skinSummary.author || '—'} • skin.ini v{skinSummary.version.toFixed(1)} •{' '}
                {skinSummary.total_files} файлов
              </div>
            </div>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span className="hint">
              <Layers size={11} style={{ verticalAlign: 'middle', marginRight: 4 }} />
              {skinSummary.has_main_hud_json
                ? `Lazer HUD (${skinSummary.hud_components_count} элем.)`
                : 'Классический HUD'}
            </span>
            <div className="colour-swatches" title="Комбо-цвета из skin.ini">
              {skinSummary.combo_colours.map(([r, g, b], i) => (
                <span
                  key={i}
                  className="swatch"
                  style={{ background: `rgb(${r}, ${g}, ${b})` }}
                />
              ))}
            </div>
          </div>

          <div className="feature-chips">
            {skinSummary.detected_features.slice(0, 6).map((f) => (
              <span key={f} className="feature-chip">
                <Sparkles size={9} style={{ verticalAlign: 'middle', marginRight: 3 }} />
                {f}
              </span>
            ))}
          </div>
        </div>
      )}
    </section>
  );
}
