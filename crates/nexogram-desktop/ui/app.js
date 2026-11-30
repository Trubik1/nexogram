const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

let appStatus = null;
let chats = [];
let activeChatId = null;

async function init() {
  try {
    appStatus = await invoke('get_status');
    updateGhostPill();
    if (appStatus.authorized) {
      showApp();
    } else {
      document.getElementById('login-view').classList.remove('hidden');
    }
  } catch (e) {
    document.getElementById('login-view').classList.remove('hidden');
    document.getElementById('auth-error').textContent = String(e);
  }
}

function showApp() {
  document.getElementById('login-view').classList.add('hidden');
  document.getElementById('app-view').classList.remove('hidden');
  loadChats();
  runSync(false);
  setInterval(() => runSync(false), 30000);
  listen('tg-update', (ev) => {
    if (activeChatId && ev.payload === activeChatId) {
      reloadActiveChat();
    }
  });
}

function updateGhostPill() {
  const pill = document.getElementById('ghost-pill');
  if (!appStatus) return;
  pill.classList.toggle('active', appStatus.ghost_mode);
  pill.textContent = appStatus.ghost_mode ? '👻 Призрак ВКЛ' : '👁 Обычный';
}

async function requestCode() {
  const err = document.getElementById('auth-error');
  err.textContent = '';
  try {
    const phone = document.getElementById('phone-input').value;
    await invoke('request_login_code', { phone });
    document.getElementById('step-phone').classList.add('hidden');
    document.getElementById('step-code').classList.remove('hidden');
  } catch (e) { err.textContent = String(e); }
}

async function submitCode() {
  const err = document.getElementById('auth-error');
  err.textContent = '';
  try {
    const code = document.getElementById('code-input').value;
    const res = await invoke('submit_login_code', { code });
    if (res === 'password_required') {
      document.getElementById('step-code').classList.add('hidden');
      document.getElementById('step-2fa').classList.remove('hidden');
    } else {
      appStatus = await invoke('get_status');
      showApp();
    }
  } catch (e) { err.textContent = String(e); }
}

async function submit2FA() {
  const err = document.getElementById('auth-error');
  err.textContent = '';
  try {
    const password = document.getElementById('pw-input').value;
    await invoke('submit_2fa_password', { password });
    appStatus = await invoke('get_status');
    showApp();
  } catch (e) { err.textContent = String(e); }
}

async function loadChats() {
  chats = await invoke('list_chats');
  renderChats();
}

function renderChats() {
  const q = document.getElementById('chat-search').value.toLowerCase();
  const list = document.getElementById('chat-list');
  const filtered = chats.filter(c => c.title.toLowerCase().includes(q));
  list.innerHTML = filtered.map(c => `
    <div class="chat-item ${c.id === activeChatId ? 'active' : ''}" onclick="openChat(${c.id})">
      <div class="avatar">${esc((c.title || '?')[0].toUpperCase())}</div>
      <div class="chat-meta">
        <div class="chat-name">${esc(c.title)}</div>
        <div class="chat-preview">${esc(c.last_message || '...')}</div>
      </div>
    </div>
  `).join('');
}

async function openChat(chatId) {
  activeChatId = chatId;
  renderChats();
  const chat = chats.find(c => c.id === chatId);
  document.getElementById('chat-empty').classList.add('hidden');
  document.getElementById('chat-active').classList.remove('hidden');
  document.getElementById('active-title').textContent = chat ? chat.title : String(chatId);
  document.getElementById('active-sub').textContent = appStatus?.ghost_mode ? 'Режим призрака: чтение скрыто' : 'Обычный режим';
  await reloadActiveChat();
}

async function reloadActiveChat() {
  if (!activeChatId) return;
  const msgs = await invoke('get_messages', { chatId: activeChatId });
  const box = document.getElementById('messages');
  box.innerHTML = msgs.map(m => {
    const cls = m.status === 'deleted' ? 'deleted' : m.status === 'edited' ? 'edited' : (m.outgoing ? 'out' : '');
    const badge = m.status === 'deleted'
      ? '<span class="badge-del">УДАЛЕНО</span>'
      : m.status === 'edited'
      ? '<span class="badge-edit">ИЗМЕНЕНО</span>'
      : '';
    const body = m.new_text
      ? `<div class="muted small">Было: ${esc(m.text)}</div><div>Стало: ${esc(m.new_text)}</div>`
      : `<div>${esc(m.text)}</div>`;
    return `
      <div class="msg ${cls}">
        <div class="msg-head"><span>${esc(m.sender_name)} ${badge}</span><span>${esc(m.date)}</span></div>
        ${body}
      </div>
    `;
  }).join('');
  box.scrollTop = box.scrollHeight;
}

async function sendMsg() {
  if (!activeChatId) return;
  const inp = document.getElementById('msg-input');
  const text = inp.value;
  if (!text.trim()) return;
  inp.value = '';
  await invoke('send_message', { chatId: activeChatId, text });
  await reloadActiveChat();
}

async function toggleGhostQuick() {
  if (!appStatus) return;
  appStatus.ghost_mode = !appStatus.ghost_mode;
  await invoke('save_settings', {
    syncUrl: appStatus.sync_url,
    syncToken: appStatus.sync_token,
    ghostMode: appStatus.ghost_mode,
  });
  updateGhostPill();
  if (activeChatId) {
    document.getElementById('active-sub').textContent = appStatus.ghost_mode ? 'Режим призрака: чтение скрыто' : 'Обычный режим';
  }
}

function openSettings() {
  document.getElementById('set-url').value = appStatus?.sync_url || 'https://nexogram.onrender.com';
  document.getElementById('set-token').value = appStatus?.sync_token || '';
  document.getElementById('set-ghost').checked = !!appStatus?.ghost_mode;
  document.getElementById('settings-status').textContent = '';
  document.getElementById('settings-modal').classList.remove('hidden');
}

function closeSettings() {
  document.getElementById('settings-modal').classList.add('hidden');
}

async function saveSettingsAndSync() {
  const syncUrl = document.getElementById('set-url').value;
  const syncToken = document.getElementById('set-token').value;
  const ghostMode = document.getElementById('set-ghost').checked;
  await invoke('save_settings', { syncUrl, syncToken, ghostMode });
  appStatus = await invoke('get_status');
  updateGhostPill();
  const res = await runSync(true);
  document.getElementById('settings-status').textContent = res.ok
    ? `Синхронизировано! Загружено событий: ${res.pulled}`
    : `Ошибка: ${res.error}`;
}

async function runSync(manual) {
  const res = await invoke('sync_now');
  const banner = document.getElementById('sync-banner');
  if (banner && res.ok) {
    banner.textContent = `Render Sync: ОК (+${res.pulled} событий)`;
  }
  if ((res.pulled > 0 || manual) && activeChatId) {
    await reloadActiveChat();
  }
  return res;
}

function esc(s) {
  return String(s).replace(/[&<>"]/g, c => ({ '&': '&amp;', '<': '&lt;', '>': '&gt;', '"': '&quot;' }[c]));
}

init();
