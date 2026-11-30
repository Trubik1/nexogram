(function () {
  if (!window.__TAURI__) return;
  const { invoke } = window.__TAURI__.core;

  const style = document.createElement('style');
  style.textContent = `
    #nexo-pill {
      position: fixed; bottom: 16px; left: 16px; z-index: 99999;
      background: #17212b; color: #fff; border: 1px solid #2b5278;
      border-radius: 999px; padding: 7px 14px; font: 600 12px/1.2 system-ui,sans-serif;
      cursor: pointer; box-shadow: 0 6px 20px rgba(0,0,0,.45); display: flex; gap: 6px; align-items: center;
    }
    #nexo-pill:hover { background: #22303f; }
    #nexo-badge { background: #e53935; color: #fff; border-radius: 999px; padding: 1px 6px; font-size: 11px; display: none; }
    #nexo-drawer {
      position: fixed; top: 0; right: 0; bottom: 0; width: 360px; max-width: 92vw; z-index: 100000;
      background: #17212b; color: #e8edf5; border-left: 1px solid #2b5278;
      box-shadow: -10px 0 30px rgba(0,0,0,.6); display: none; flex-direction: column;
      font-family: system-ui, -apple-system, sans-serif;
    }
    #nexo-drawer.open { display: flex; }
    .nx-head { padding: 14px 16px; border-bottom: 1px solid #243447; display: flex; justify-content: space-between; align-items: center; }
    .nx-body { padding: 14px 16px; overflow-y: auto; flex: 1; display: flex; flex-direction: column; gap: 10px; }
    .nx-inp { width: 100%; padding: 8px 10px; border-radius: 8px; border: 1px solid #2b5278; background: #0e1621; color: #fff; font-size: 13px; box-sizing: border-box; }
    .nx-btn { padding: 8px 12px; border-radius: 8px; border: 0; background: #3390ec; color: #fff; font-weight: 600; cursor: pointer; font-size: 13px; }
    .nx-ev { background: #0e1621; border: 1px solid #243447; border-radius: 10px; padding: 10px; font-size: 13px; }
    .nx-del { color: #ff7b72; font-weight: 700; font-size: 11px; }
    .nx-edit { color: #fbbf24; font-weight: 700; font-size: 11px; }
  `;
  document.head.appendChild(style);

  const pill = document.createElement('button');
  pill.id = 'nexo-pill';
  pill.innerHTML = '<span>👻 Nexogram Sync</span><span id="nexo-badge">0</span>';
  document.body.appendChild(pill);

  const drawer = document.createElement('div');
  drawer.id = 'nexo-drawer';
  drawer.innerHTML = `
    <div class="nx-head">
      <strong>Nexogram Cloud Sync</strong>
      <button id="nx-close" style="background:none;border:0;color:#8b9bb4;font-size:18px;cursor:pointer">✕</button>
    </div>
    <div class="nx-body">
      <div style="font-size:12px;color:#8b9bb4">Render Server URL</div>
      <input id="nx-url" class="nx-inp" placeholder="https://nexogram.onrender.com" />
      <div style="font-size:12px;color:#8b9bb4">Sync Auth Token</div>
      <input id="nx-tok" type="password" class="nx-inp" placeholder="SYNC_AUTH_TOKEN" />
      <button id="nx-save" class="nx-btn">Сохранить и синхронизировать</button>
      <div id="nx-status" style="font-size:12px;color:#8b9bb4"></div>
      <hr style="border:0;border-top:1px solid #243447;width:100%" />
      <strong style="font-size:13px">Удалённые и изменённые (Render)</strong>
      <div id="nx-feed" style="display:flex;flex-direction:column;gap:8px"></div>
    </div>
  `;
  document.body.appendChild(drawer);

  const stored = JSON.parse(localStorage.getItem('nexo_events') || '[]');
  let events = Array.isArray(stored) ? stored : [];

  function esc(s) {
    return String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
  }

  function renderFeed() {
    const badge = document.getElementById('nexo-badge');
    if (events.length > 0) {
      badge.style.display = 'inline-block';
      badge.textContent = String(events.length);
    }
    const feed = document.getElementById('nx-feed');
    if (!events.length) {
      feed.innerHTML = '<div style="font-size:12px;color:#8b9bb4">Пока пусто. Нажмите «Сохранить и синхронизировать».</div>';
      return;
    }
    feed.innerHTML = events.slice().reverse().slice(0, 100).map(e => `
      <div class="nx-ev">
        <div><span class="${e.kind === 'deleted' ? 'nx-del' : 'nx-edit'}">${e.kind === 'deleted' ? 'УДАЛЕНО' : 'ИЗМЕНЕНО'}</span> · chat ${e.chat_id}</div>
        <div style="margin-top:4px">${e.new_text ? `<div style="color:#8b9bb4;font-size:11px">Было: ${esc(e.text)}</div><div>Стало: ${esc(e.new_text)}</div>` : esc(e.text || '[медиа]')}</div>
      </div>
    `).join('');
  }

  async function loadConfig() {
    const url = localStorage.getItem('nexo_url') || 'https://nexogram.onrender.com';
    const tok = localStorage.getItem('nexo_tok') || '';
    document.getElementById('nx-url').value = url;
    document.getElementById('nx-tok').value = tok;
    if (tok) {
      await invoke('save_settings', { syncUrl: url, syncToken: tok, ghostMode: true });
    }
  }

  async function pullSync() {
    const tok = localStorage.getItem('nexo_tok') || '';
    if (!tok) return;
    try {
      const res = await invoke('sync_now');
      if (res.ok && res.events && res.events.length) {
        events = events.concat(res.events).slice(-200);
        localStorage.setItem('nexo_events', JSON.stringify(events));
        renderFeed();
      }
      const st = document.getElementById('nx-status');
      if (st) st.textContent = res.ok ? `Синк ОК (+${res.pulled})` : `Ошибка: ${res.error}`;
    } catch {}
  }

  pill.onclick = () => drawer.classList.toggle('open');
  document.getElementById('nx-close').onclick = () => drawer.classList.remove('open');
  document.getElementById('nx-save').onclick = async () => {
    const url = document.getElementById('nx-url').value.trim();
    const tok = document.getElementById('nx-tok').value.trim();
    localStorage.setItem('nexo_url', url);
    localStorage.setItem('nexo_tok', tok);
    await invoke('save_settings', { syncUrl: url, syncToken: tok, ghostMode: true });
    await pullSync();
  };

  renderFeed();
  loadConfig().then(pullSync);
  setInterval(pullSync, 30000);
})();
