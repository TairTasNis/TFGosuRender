import { useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Copy, ExternalLink, KeyRound, Save, ShieldCheck, X } from 'lucide-react';
import type { PublicAppConfig } from '../types';

interface OAuthModalProps {
  config: PublicAppConfig;
  statusMsg: { ok: boolean; text: string } | null;
  onClose: () => void;
  onConfigUpdated: (cfg: PublicAppConfig) => void;
}

export function OAuthModal({ config, statusMsg, onClose, onConfigUpdated }: OAuthModalProps) {
  const [clientId, setClientId] = useState(config.oauth_client_id || '');
  const [clientSecret, setClientSecret] = useState('');
  const [busy, setBusy] = useState(false);
  const [localError, setLocalError] = useState<string | null>(null);
  const [localSuccess, setLocalSuccess] = useState<string | null>(null);

  const hasSecret = !!clientSecret.trim() || config.has_oauth_client_secret;

  const handleSave = async () => {
    try {
      setBusy(true);
      setLocalError(null);
      setLocalSuccess(null);
      const updated = await invoke<PublicAppConfig>('save_oauth_credentials', {
        clientId,
        clientSecret,
      });
      onConfigUpdated(updated);
      setLocalSuccess('Учётные данные сохранены');
    } catch (e) {
      setLocalError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleClientCredentials = async () => {
    if (!clientId.trim() || !hasSecret) {
      setLocalError('Введите Client ID и Client Secret');
      return;
    }
    try {
      setBusy(true);
      setLocalError(null);
      setLocalSuccess(null);
      const updated = await invoke<PublicAppConfig>('connect_client_credentials_cmd', {
        clientId,
        clientSecret,
      });
      onConfigUpdated(updated);
      setLocalSuccess('Токен (Client Credentials) получен! Можно скачивать реплеи без входа в браузере.');
    } catch (e) {
      setLocalError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleLogin = async () => {
    if (!clientId.trim() || !hasSecret) {
      setLocalError('Введите оба поля: Client ID и Client Secret');
      return;
    }
    try {
      setBusy(true);
      setLocalError(null);
      setLocalSuccess(null);
      await invoke<string>('start_osu_oauth', {
        clientId,
        clientSecret,
      });
    } catch (e) {
      setLocalError(String(e));
    } finally {
      setBusy(false);
    }
  };

  const handleCopyAuthUrl = async () => {
    if (!clientId.trim()) {
      setLocalError('Сначала введите Client ID');
      return;
    }
    try {
      const url = await invoke<string>('get_oauth_authorize_url_cmd', { clientId });
      await navigator.clipboard.writeText(url);
      setLocalError(null);
      setLocalSuccess('Ссылка авторизации скопирована в буфер обмена');
    } catch (e) {
      setLocalError(String(e));
    }
  };

  return (
    <div className="modal-backdrop" onClick={onClose}>
      <div className="modal-card" onClick={(e) => e.stopPropagation()}>
        <div className="panel-header">
          <div className="panel-title">
            <KeyRound size={15} />
            osu! OAuth2 Авторизация
          </div>
          <button className="btn btn-sm" onClick={onClose}>
            <X size={14} />
          </button>
        </div>

        <p className="hint" style={{ margin: 0, lineHeight: 1.5 }}>
          Локальные <code>.osr</code> (в т.ч. из Загрузок) открываются без авторизации. Для
          прямого скачивания любых онлайн-реплеев с серверов <b>osu.ppy.sh</b> создайте OAuth
          приложение в настройках профиля osu! с Callback URL:
          <br />
          <code>http://127.0.0.1:39812/callback</code>
          <br />
          Либо используйте кнопку «Скачать через браузер» в списке ошибок, если на <b>osu.ppy.sh</b> уже открыта ваша сессия.
        </p>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <label className="hint">Client ID</label>
          <input
            type="text"
            placeholder="Например: 31415"
            value={clientId}
            onChange={(e) => setClientId(e.target.value)}
          />
          <label className="hint">
            Client Secret {config.has_oauth_client_secret ? '(уже сохранён)' : ''}
          </label>
          <input
            type="password"
            placeholder={
              config.has_oauth_client_secret
                ? 'Секрет сохранён (оставьте пустым или введите новый)'
                : 'Вставьте Client Secret'
            }
            value={clientSecret}
            onChange={(e) => setClientSecret(e.target.value)}
          />
        </div>

        {localError && <div className="error-banner">{localError}</div>}
        {localSuccess && <div className="success-banner">{localSuccess}</div>}
        {statusMsg && (
          <div className={statusMsg.ok ? 'success-banner' : 'error-banner'}>
            {statusMsg.text}
          </div>
        )}

        <div style={{ display: 'flex', gap: 8, flexWrap: 'wrap', justifyContent: 'flex-end', marginTop: 4 }}>
          <button className="btn" disabled={busy} onClick={handleCopyAuthUrl} title="Скопировать URL авторизации">
            <Copy size={14} />
            URL
          </button>
          <button className="btn" disabled={busy} onClick={handleSave}>
            <Save size={14} />
            Сохранить
          </button>
          <button
            className="btn"
            disabled={busy}
            onClick={handleClientCredentials}
            title="Получить публичный токен напрямую по ID/Secret без открытия браузера"
          >
            <ShieldCheck size={14} />
            Без браузера
          </button>
          <button className="btn btn-primary" disabled={busy} onClick={handleLogin}>
            <ExternalLink size={14} />
            Войти через osu!
          </button>
        </div>
      </div>
    </div>
  );
}
