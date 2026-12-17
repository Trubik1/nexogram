let speedMul = 1;
let shatterCount = 48;

const VARIANTS = [
  {
    id: 'thanos',
    title: '1. Распад в пыль (Telegram Thanos Snap)',
    desc: 'Реальные пиксели пузыря и текста превращаются в тысячи микрочастиц и уносятся волной турбулентности.',
    inText: 'Проверь, как удаляется сообщение.',
    outText: 'Вот так должен выглядеть нормальный распад в пыль без мыла и квадратов.',
    time: '23:14'
  },
  {
    id: 'shatter',
    title: '2. Кристальные осколки (Shatter)',
    desc: 'Каждый раз уникальные осколки с реальной текстурой сообщения, вращением, гравитацией и настройкой количества.',
    inText: 'Попробуй ещё жёсткий эффект.',
    outText: 'Осколки с реальной текстурой сообщения, вращением и гравитацией.',
    time: '23:16'
  },
  {
    id: 'peel',
    title: '3. Отклеивание стикера (Sticker Peel)',
    desc: 'Сообщение отклеивается с угла как реальный стикер — с тенью на сгибе, обратной стороной и глянцевым бликом.',
    inText: 'А если что-то аккуратное и тактильное?',
    outText: 'Плавное отклеивание с угла с тенью сгиба и эффектом реальной наклейки.',
    time: '23:17'
  },
  {
    id: 'blocks',
    title: '4. Пиксельные блоки (Pixel Blocks)',
    desc: 'Сообщение распадается на объёмные квадратные тайлы с реальной текстурой, которые разлетаются от точки клика.',
    inText: 'А если разбить на квадратные блоки?',
    outText: 'Чёткие пиксельные блоки с текстурой текста, вращением и лёгким падением.',
    time: '23:18'
  },
  {
    id: 'sand',
    title: '5. Гравитационный песок (Gravity Sand)',
    desc: 'Сообщение осыпается снизу вверх: реальные пиксели превращаются в тяжёлые песчинки и падают вниз с гравитацией.',
    inText: 'А если физика осыпания?',
    outText: 'Пиксели осыпаются вниз как мелкий песок, ускоряясь от гравитации.',
    time: '23:19'
  }
];

const grid = document.getElementById('grid');
const cards = {};

function createCard(v) {
  const card = document.createElement('div');
  card.className = 'card';
  card.innerHTML = `
    <div class="card-head">
      <div>
        <h2 class="card-title">${v.title}</h2>
        <p class="card-desc">${v.desc}</p>
      </div>
    </div>
    <div class="stage" data-id="${v.id}">
      <div class="msg msg-in">
        <div>${v.inText}</div>
        <div class="msg-meta"><span>${v.time}</span></div>
      </div>
      <div class="msg msg-out" data-target="${v.id}">
        <div class="msg-body">${v.outText}</div>
        <div class="msg-meta">
          <span>${v.time}</span>
          <svg width="14" height="10" viewBox="0 0 16 11" fill="none">
            <path d="M1 5.5L4.5 9L11 2M6.5 9L10 9L15 2" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round"/>
          </svg>
        </div>
      </div>
      <canvas class="fx-canvas"></canvas>
    </div>
    <div class="card-actions">
      <span class="hint">Кликни по сообщению или кнопке</span>
      <div class="btn-row">
        <button class="reset-btn" data-reset="${v.id}">Сброс</button>
        <button class="action-btn" data-play="${v.id}">Удалить</button>
      </div>
    </div>
    ${v.id === 'shatter' ? `
    <div class="shard-control">
      <span>Кусочков:</span>
      <input type="range" id="shatterRange" min="12" max="120" step="2" value="48" />
      <span class="shard-val" id="shatterVal">48</span>
    </div>` : ''}
  `;
  grid.appendChild(card);

  if (v.id === 'shatter') {
    const range = card.querySelector('#shatterRange');
    const valEl = card.querySelector('#shatterVal');
    range.addEventListener('input', () => {
      shatterCount = parseInt(range.value, 10);
      valEl.textContent = shatterCount;
    });
  }

  const stage = card.querySelector('.stage');
  const msg = card.querySelector('.msg-out');
  const canvas = card.querySelector('.fx-canvas');
  cards[v.id] = { card, stage, msg, canvas, variant: v, raf: 0, running: false };

  msg.addEventListener('click', (e) => {
    const rect = stage.getBoundingClientRect();
    playVariant(v.id, e.clientX - rect.left, e.clientY - rect.top);
  });
  card.querySelector('[data-play]').addEventListener('click', () => playVariant(v.id));
  card.querySelector('[data-reset]').addEventListener('click', () => resetVariant(v.id));
}

VARIANTS.forEach(createCard);

document.querySelectorAll('[data-speed]').forEach(btn => {
  btn.addEventListener('click', () => {
    document.querySelectorAll('[data-speed]').forEach(b => b.classList.remove('active'));
    btn.classList.add('active');
    speedMul = parseFloat(btn.dataset.speed);
  });
});

document.getElementById('playAllBtn').addEventListener('click', () => {
  VARIANTS.forEach((v, idx) => {
    resetVariant(v.id);
    setTimeout(() => playVariant(v.id), idx * 140);
  });
});

document.getElementById('resetAllBtn').addEventListener('click', () => {
  VARIANTS.forEach(v => resetVariant(v.id));
});

function resetVariant(id) {
  const c = cards[id];
  if (!c) return;
  if (c.raf) cancelAnimationFrame(c.raf);
  c.raf = 0;
  c.running = false;
  const ctx = c.canvas.getContext('2d');
  ctx.clearRect(0, 0, c.canvas.width, c.canvas.height);
  c.msg.style.opacity = '1';
  c.msg.style.visibility = 'visible';
  c.msg.style.transform = '';
  c.msg.style.pointerEvents = 'auto';
}

// Отрисовка точной копии DOM-пузыря в offscreen canvas
function captureBubbleToCanvas(stage, msgEl, dpr) {
  const sRect = stage.getBoundingClientRect();
  const mRect = msgEl.getBoundingClientRect();
  const x = mRect.left - sRect.left;
  const y = mRect.top - sRect.top;
  const w = Math.ceil(mRect.width);
  const h = Math.ceil(mRect.height);

  const off = document.createElement('canvas');
  off.width = Math.max(1, Math.round(w * dpr));
  off.height = Math.max(1, Math.round(h * dpr));
  const ctx = off.getContext('2d');
  ctx.scale(dpr, dpr);

  // Фон пузыря скруглённый (18px, правый нижний 6px)
  const rTL = 18, rTR = 18, rBR = 6, rBL = 18;
  ctx.beginPath();
  ctx.moveTo(rTL, 0);
  ctx.lineTo(w - rTR, 0);
  ctx.quadraticCurveTo(w, 0, w, rTR);
  ctx.lineTo(w, h - rBR);
  ctx.quadraticCurveTo(w, h, w - rBR, h);
  ctx.lineTo(rBL, h);
  ctx.quadraticCurveTo(0, h, 0, h - rBL);
  ctx.lineTo(0, rTL);
  ctx.quadraticCurveTo(0, 0, rTL, 0);
  ctx.closePath();

  const grad = ctx.createLinearGradient(0, 0, w, h);
  grad.addColorStop(0, '#2563eb');
  grad.addColorStop(1, '#5b21b6');
  ctx.fillStyle = grad;
  ctx.fill();

  // Лёгкий верхний блик
  ctx.strokeStyle = 'rgba(255,255,255,0.16)';
  ctx.lineWidth = 1;
  ctx.stroke();

  // Текст сообщения (с переносом строк как в DOM)
  const textEl = msgEl.querySelector('.msg-body');
  const text = textEl.textContent;
  ctx.fillStyle = '#ffffff';
  ctx.font = '400 13.5px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
  ctx.textBaseline = 'top';

  const padX = 14;
  const padY = 10;
  const maxWidth = w - padX * 2;
  const words = text.split(' ');
  let line = '';
  let ty = padY;
  const lineH = 18.6;

  for (let i = 0; i < words.length; i++) {
    const test = line ? line + ' ' + words[i] : words[i];
    if (ctx.measureText(test).width > maxWidth && line) {
      ctx.fillText(line, padX, ty);
      line = words[i];
      ty += lineH;
    } else {
      line = test;
    }
  }
  if (line) ctx.fillText(line, padX, ty);

  // Время и двойная галочка
  const timeText = msgEl.querySelector('.msg-meta span').textContent;
  ctx.fillStyle = 'rgba(255,255,255,0.72)';
  ctx.font = '400 10.5px -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif';
  const tw = ctx.measureText(timeText).width;
  const metaY = h - 20;
  ctx.fillText(timeText, w - padX - 18 - tw, metaY);

  ctx.strokeStyle = 'rgba(255,255,255,0.78)';
  ctx.lineWidth = 1.5;
  ctx.lineCap = 'round';
  ctx.lineJoin = 'round';
  const cx = w - padX - 13;
  const cy = metaY + 2;
  ctx.beginPath();
  ctx.moveTo(cx, cy + 4); ctx.lineTo(cx + 3, cy + 7); ctx.lineTo(cx + 8, cy + 1);
  ctx.moveTo(cx + 4.5, cy + 7); ctx.lineTo(cx + 7, cy + 7); ctx.lineTo(cx + 12, cy + 1);
  ctx.stroke();

  return { off, x, y, w, h, dpr };
}

function setupStageCanvas(c) {
  const dpr = Math.min(window.devicePixelRatio || 1, 2);
  const sRect = c.stage.getBoundingClientRect();
  c.canvas.width = Math.round(sRect.width * dpr);
  c.canvas.height = Math.round(sRect.height * dpr);
  const ctx = c.canvas.getContext('2d');
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  return { ctx, sw: sRect.width, sh: sRect.height, dpr };
}

function playVariant(id, clickX, clickY) {
  const c = cards[id];
  if (!c) return;
  resetVariant(id);
  c.running = true;

  const { ctx, sw, sh, dpr } = setupStageCanvas(c);
  const snap = captureBubbleToCanvas(c.stage, c.msg, dpr);
  const originX = typeof clickX === 'number' ? clickX : snap.x + snap.w * 0.5;
  const originY = typeof clickY === 'number' ? clickY : snap.y + snap.h * 0.5;

  c.msg.style.visibility = 'hidden';
  c.msg.style.pointerEvents = 'none';

  if (id === 'thanos') runThanos(c, ctx, snap, sw, sh);
  else if (id === 'shatter') runShatter(c, ctx, snap, originX, originY);
  else if (id === 'peel') runPeel(c, ctx, snap);
  else if (id === 'blocks') runPixelBlocks(c, ctx, snap, originX, originY);
  else if (id === 'sand') runSand(c, ctx, snap, sw, sh);
}

// 1. TELEGRAM THANOS SNAP (реальные пиксели пузыря)
function runThanos(c, ctx, snap, sw, sh) {
  const offCtx = snap.off.getContext('2d');
  const img = offCtx.getImageData(0, 0, snap.off.width, snap.off.height).data;
  const step = Math.max(2, Math.round(2.5 * snap.dpr));
  const particles = [];

  for (let py = 0; py < snap.off.height; py += step) {
    for (let px = 0; px < snap.off.width; px += step) {
      const idx = (py * snap.off.width + px) * 4;
      const a = img[idx + 3];
      if (a < 25) continue;
      const lx = px / snap.dpr;
      const ly = py / snap.dpr;
      const normX = lx / snap.w;
      const delay = normX * 0.36 + Math.random() * 0.14;
      const angle = -0.45 + (Math.random() - 0.5) * 1.1;
      const speed = 45 + Math.random() * 115;
      particles.push({
        x: snap.x + lx,
        y: snap.y + ly,
        vx: Math.cos(angle) * speed,
        vy: Math.sin(angle) * speed - 18 - Math.random() * 25,
        r: img[idx], g: img[idx + 1], b: img[idx + 2], a: a / 255,
        size: 1.7 + Math.random() * 1.4,
        delay,
        life: 0.45 + Math.random() * 0.45,
        phase: Math.random() * Math.PI * 2
      });
    }
  }

  const duration = 1150 / speedMul;
  const t0 = performance.now();

  function frame(now) {
    const t = Math.min(1, (now - t0) / duration);
    ctx.clearRect(0, 0, sw, sh);

    // Нераспавшаяся левая/правая часть пузыря с плавной маской
    const wipeX = t * 1.35;
    if (wipeX < 1.05) {
      ctx.save();
      const gradMask = ctx.createLinearGradient(snap.x, 0, snap.x + snap.w, 0);
      const edge = Math.max(0, Math.min(1, wipeX));
      ctx.globalAlpha = Math.max(0, 1 - t * 1.5);
      ctx.drawImage(snap.off, snap.x + (1 - edge) * 0, snap.y, snap.w, snap.h);
      ctx.restore();
      // Стираем уже распавшуюся часть
      ctx.save();
      ctx.globalCompositeOperation = 'destination-out';
      const eraseW = Math.min(snap.w + 20, wipeX * snap.w);
      const gOut = ctx.createLinearGradient(snap.x + eraseW - 26, 0, snap.x + eraseW, 0);
      gOut.addColorStop(0, 'rgba(0,0,0,1)');
      gOut.addColorStop(1, 'rgba(0,0,0,0)');
      ctx.fillStyle = gOut;
      ctx.fillRect(snap.x - 2, snap.y - 2, eraseW + 4, snap.h + 4);
      ctx.restore();
    }

    for (let i = 0; i < particles.length; i++) {
      const p = particles[i];
      if (t < p.delay) continue;
      const lt = (t - p.delay) / p.life;
      if (lt >= 1) continue;
      const ease = 1 - Math.pow(1 - lt, 2.2);
      const swirl = Math.sin(lt * 7 + p.phase) * 9 * lt;
      const px = p.x + p.vx * ease * 0.95;
      const py = p.y + p.vy * ease * 0.95 + swirl;
      const alpha = p.a * (1 - lt * lt);
      ctx.fillStyle = `rgba(${p.r},${p.g},${p.b},${alpha.toFixed(3)})`;
      ctx.fillRect(px, py, p.size * (1 - lt * 0.35), p.size * (1 - lt * 0.35));
    }

    if (t < 1 && c.running) c.raf = requestAnimationFrame(frame);
    else c.running = false;
  }
  c.raf = requestAnimationFrame(frame);
}

// 2. КРИСТАЛЬНЫЕ ОСКОЛКИ (разные кусочки каждый раз + настройка количества)
function runShatter(c, ctx, snap, ox, oy) {
  const target = Math.max(8, Math.min(140, shatterCount));
  const aspect = snap.w / Math.max(1, snap.h);

  // Подбираем базовую сетку под ~65% от целевого числа осколков, остальное дробим случайно
  const baseCells = Math.max(4, Math.round(target * 0.34));
  let rows = Math.max(2, Math.round(Math.sqrt(baseCells / aspect)));
  let cols = Math.max(2, Math.round(baseCells / rows));

  const pts = [];
  for (let r = 0; r <= rows; r++) {
    const rowPts = [];
    for (let col = 0; col <= cols; col++) {
      let x = (col / cols) * snap.w;
      let y = (r / rows) * snap.h;
      if (col > 0 && col < cols) x += (Math.random() - 0.5) * (snap.w / cols) * 0.88;
      if (r > 0 && r < rows) y += (Math.random() - 0.5) * (snap.h / rows) * 0.88;
      rowPts.push({ x, y });
    }
    pts.push(rowPts);
  }

  let tris = [];
  for (let r = 0; r < rows; r++) {
    for (let col = 0; col < cols; col++) {
      const a = pts[r][col];
      const b = pts[r][col + 1];
      const cPt = pts[r + 1][col + 1];
      const d = pts[r + 1][col];
      if (Math.random() > 0.5) {
        tris.push([a, b, cPt], [a, cPt, d]);
      } else {
        tris.push([a, b, d], [b, cPt, d]);
      }
    }
  }

  // Случайно дробим отдельные треугольники на неравномерные мелкие и средние осколки
  function triArea(t) {
    return Math.abs((t[1].x - t[0].x) * (t[2].y - t[0].y) - (t[2].x - t[0].x) * (t[1].y - t[0].y)) * 0.5;
  }

  let guard = 0;
  while (tris.length < target && guard < 400) {
    guard++;
    // Выбираем случайный треугольник (предпочтительно покрупнее)
    const idx = Math.floor(Math.random() * tris.length);
    const t = tris[idx];
    if (triArea(t) < 28 && guard < 250) continue;

    // Находим самую длинную сторону и делим её со случайным смещением (0.3..0.7)
    const edges = [
      [0, 1, 2],
      [1, 2, 0],
      [2, 0, 1]
    ];
    let best = edges[0];
    let bestLen = -1;
    for (const e of edges) {
      const len = Math.hypot(t[e[1]].x - t[e[0]].x, t[e[1]].y - t[e[0]].y);
      if (len > bestLen) {
        bestLen = len;
        best = e;
      }
    }
    const ratio = 0.28 + Math.random() * 0.44;
    const pA = t[best[0]];
    const pB = t[best[1]];
    const pOpp = t[best[2]];
    const splitPt = {
      x: pA.x + (pB.x - pA.x) * ratio,
      y: pA.y + (pB.y - pA.y) * ratio
    };
    tris.splice(idx, 1, [pA, splitPt, pOpp], [splitPt, pB, pOpp]);
  }

  // Если получилось чуть больше целевого — обрезаем лишние мелкие слияния не делаем, просто ограничиваем старт сетки
  const shards = tris.map((tri) => {
    const cx = (tri[0].x + tri[1].x + tri[2].x) / 3;
    const cy = (tri[0].y + tri[1].y + tri[2].y) / 3;
    const dx = snap.x + cx - ox;
    const dy = snap.y + cy - oy;
    const dist = Math.max(8, Math.hypot(dx, dy));
    const blast = 85 + (1 - Math.min(1, dist / 220)) * 135 + Math.random() * 45;
    return {
      tri, cx, cy,
      vx: (dx / dist) * blast + (Math.random() - 0.5) * 65,
      vy: (dy / dist) * blast - 45 + (Math.random() - 0.5) * 55,
      vr: (Math.random() - 0.5) * 9.5,
      tiltFreq: 2 + Math.random() * 4,
      delay: Math.min(0.15, dist / 1450) + Math.random() * 0.03,
      glint: Math.random() * 0.65 + 0.2
    };
  });

  const duration = 920 / speedMul;
  const t0 = performance.now();

  function frame(now) {
    const t = Math.min(1, (now - t0) / duration);
    ctx.clearRect(0, 0, c.canvas.width, c.canvas.height);

    // Вспышка трещин в первые 14% времени
    if (t < 0.14) {
      const flash = 1 - t / 0.14;
      ctx.save();
      ctx.globalAlpha = flash * 0.72;
      ctx.strokeStyle = '#bae6fd';
      ctx.lineWidth = 1.25;
      for (const s of shards) {
        ctx.beginPath();
        ctx.moveTo(snap.x + s.tri[0].x, snap.y + s.tri[0].y);
        ctx.lineTo(snap.x + s.tri[1].x, snap.y + s.tri[1].y);
        ctx.lineTo(snap.x + s.tri[2].x, snap.y + s.tri[2].y);
        ctx.closePath();
        ctx.stroke();
      }
      ctx.restore();
    }

    for (const s of shards) {
      const lt = Math.max(0, (t - s.delay) / (1 - s.delay));
      if (lt >= 1) continue;
      const dt = lt * 0.9;
      const tx = snap.x + s.cx + s.vx * dt;
      const ty = snap.y + s.cy + s.vy * dt + 205 * dt * dt;
      const rot = s.vr * dt;
      const scale = 1 - lt * 0.22;
      const flip = 0.65 + 0.35 * Math.cos(lt * s.tiltFreq * Math.PI);
      const alpha = Math.max(0, 1 - Math.pow(lt, 1.85));

      ctx.save();
      ctx.globalAlpha = alpha;
      ctx.translate(tx, ty);
      ctx.rotate(rot);
      ctx.scale(scale, scale * flip);

      ctx.beginPath();
      ctx.moveTo(s.tri[0].x - s.cx, s.tri[0].y - s.cy);
      ctx.lineTo(s.tri[1].x - s.cx, s.tri[1].y - s.cy);
      ctx.lineTo(s.tri[2].x - s.cx, s.tri[2].y - s.cy);
      ctx.closePath();

      ctx.save();
      ctx.clip();
      ctx.drawImage(snap.off, -s.cx, -s.cy, snap.w, snap.h);
      ctx.restore();

      ctx.strokeStyle = `rgba(186, 230, 253, ${s.glint * (1 - lt)})`;
      ctx.lineWidth = 0.85;
      ctx.stroke();
      ctx.restore();
    }

    if (t < 1 && c.running) c.raf = requestAnimationFrame(frame);
    else c.running = false;
  }
  c.raf = requestAnimationFrame(frame);
}

// 3. ОТКЛЕИВАНИЕ СТИКЕРА (Sticker Peel)
function runPeel(c, ctx, snap) {
  const duration = 740 / speedMul;
  const t0 = performance.now();

  // Нормаль от правого нижнего угла к левому верхнему
  const len = Math.hypot(snap.w, snap.h) || 1;
  const nx = -snap.w / len;
  const ny = -snap.h / len;
  // Перпендикулярный вектор вдоль линии сгиба
  const tx = -ny;
  const ty = nx;

  const corners = [
    { x: snap.x, y: snap.y },
    { x: snap.x + snap.w, y: snap.y },
    { x: snap.x + snap.w, y: snap.y + snap.h },
    { x: snap.x, y: snap.y + snap.h }
  ];
  let minProj = Infinity, maxProj = -Infinity;
  for (const p of corners) {
    const d = p.x * nx + p.y * ny;
    if (d < minProj) minProj = d;
    if (d > maxProj) maxProj = d;
  }

  // Создаем матовую «изнанку» стикера на основе формы пузыря
  const backCanvas = document.createElement('canvas');
  backCanvas.width = snap.off.width;
  backCanvas.height = snap.off.height;
  const bCtx = backCanvas.getContext('2d');
  bCtx.drawImage(snap.off, 0, 0);
  bCtx.globalCompositeOperation = 'source-atop';
  const bgGrad = bCtx.createLinearGradient(0, 0, snap.off.width, snap.off.height);
  bgGrad.addColorStop(0, 'rgba(219, 234, 254, 0.88)');
  bgGrad.addColorStop(0.5, 'rgba(147, 197, 253, 0.82)');
  bgGrad.addColorStop(1, 'rgba(99, 102, 241, 0.86)');
  bCtx.fillStyle = bgGrad;
  bCtx.fillRect(0, 0, snap.off.width, snap.off.height);

  function frame(now) {
    const rawT = Math.min(1, (now - t0) / duration);
    const ease = rawT < 0.5
      ? 2 * rawT * rawT
      : 1 - Math.pow(-2 * rawT + 2, 2) / 2;

    ctx.clearRect(0, 0, c.canvas.width, c.canvas.height);

    // Позиция линии сгиба от minProj (правый нижний угол) до maxProj (левый верхний)
    const foldD = minProj + (maxProj - minProj) * ease;
    // Точка на линии сгиба
    const fx = foldD * nx;
    const fy = foldD * ny;
    const span = Math.max(snap.w, snap.h) * 2.5;

    const fadeOut = rawT > 0.72 ? Math.max(0, 1 - (rawT - 0.72) / 0.28) : 1;

    // 1. Неотклеенная часть пузыря (со стороны nx, ny > foldD)
    ctx.save();
    ctx.globalAlpha = fadeOut;
    ctx.beginPath();
    ctx.moveTo(fx - tx * span, fy - ty * span);
    ctx.lineTo(fx + tx * span, fy + ty * span);
    ctx.lineTo(fx + tx * span + nx * span, fy + ty * span + ny * span);
    ctx.lineTo(fx - tx * span + nx * span, fy - ty * span + ny * span);
    ctx.closePath();
    ctx.clip();

    ctx.drawImage(snap.off, snap.x, snap.y, snap.w, snap.h);

    // Мягкая тень под загнутым краем на самом пузыре
    const shadowGrad = ctx.createLinearGradient(fx, fy, fx + nx * 24, fy + ny * 24);
    shadowGrad.addColorStop(0, `rgba(2, 6, 23, ${(0.48 * fadeOut).toFixed(3)})`);
    shadowGrad.addColorStop(1, 'rgba(2, 6, 23, 0)');
    ctx.fillStyle = shadowGrad;
    ctx.fillRect(snap.x - 10, snap.y - 10, snap.w + 20, snap.h + 20);
    ctx.restore();

    // 2. Отклеенный уголок (отражение относительно линии сгиба)
    // Отражаем только ту часть, которая уже за линией сгиба (проекция < foldD)
    ctx.save();
    ctx.globalAlpha = fadeOut;

    // Матрица отражения относительно прямой x*nx + y*ny = foldD
    const a = 1 - 2 * nx * nx;
    const b = -2 * nx * ny;
    const d = 1 - 2 * ny * ny;
    const e = 2 * foldD * nx;
    const f = 2 * foldD * ny;

    ctx.transform(a, b, b, d, e, f);

    // Клип по уже отклеенной области (в отражённых координатах она переносится на сторону nx, ny)
    ctx.beginPath();
    ctx.moveTo(fx - tx * span, fy - ty * span);
    ctx.lineTo(fx + tx * span, fy + ty * span);
    ctx.lineTo(fx + tx * span - nx * span, fy + ty * span - ny * span);
    ctx.lineTo(fx - tx * span - nx * span, fy - ty * span - ny * span);
    ctx.closePath();
    ctx.clip();

    // Тень от отклеенного клапана
    ctx.shadowColor = 'rgba(0, 0, 0, 0.35)';
    ctx.shadowBlur = 14;
    ctx.drawImage(backCanvas, snap.x, snap.y, snap.w, snap.h);
    ctx.restore();

    // 3. Глянцевый блик вдоль ребра сгиба
    const creaseAlpha = Math.sin(rawT * Math.PI) * 0.72 * fadeOut;
    if (creaseAlpha > 0.02) {
      ctx.save();
      ctx.beginPath();
      // Ограничиваем блик рамкой пузыря (приблизительно)
      ctx.rect(snap.x - 4, snap.y - 4, snap.w + 8, snap.h + 8);
      ctx.clip();

      const lineGrad = ctx.createLinearGradient(fx, fy, fx + nx * 10, fy + ny * 10);
      lineGrad.addColorStop(0, `rgba(255, 255, 255, ${creaseAlpha.toFixed(3)})`);
      lineGrad.addColorStop(1, 'rgba(255, 255, 255, 0)');
      ctx.strokeStyle = lineGrad;
      ctx.lineWidth = 3.5;
      ctx.beginPath();
      ctx.moveTo(fx - tx * span, fy - ty * span);
      ctx.lineTo(fx + tx * span, fy + ty * span);
      ctx.stroke();
      ctx.restore();
    }

    if (rawT < 1 && c.running) c.raf = requestAnimationFrame(frame);
    else c.running = false;
  }
  c.raf = requestAnimationFrame(frame);
}

// 4. ПИКСЕЛЬНЫЕ БЛОКИ (Pixel Blocks)
function runPixelBlocks(c, ctx, snap, ox, oy) {
  const tileSize = 11;
  const cols = Math.max(4, Math.ceil(snap.w / tileSize));
  const rows = Math.max(3, Math.ceil(snap.h / tileSize));
  const cw = snap.w / cols;
  const ch = snap.h / rows;
  const swSrc = snap.off.width / cols;
  const shSrc = snap.off.height / rows;

  const blocks = [];
  for (let r = 0; r < rows; r++) {
    for (let col = 0; col < cols; col++) {
      const cx = (col + 0.5) * cw;
      const cy = (r + 0.5) * ch;
      const dx = snap.x + cx - ox;
      const dy = snap.y + cy - oy;
      const dist = Math.max(8, Math.hypot(dx, dy));
      const blast = 70 + (1 - Math.min(1, dist / 210)) * 115 + Math.random() * 45;
      blocks.push({
        col, r, cx, cy,
        vx: (dx / dist) * blast + (Math.random() - 0.5) * 40,
        vy: (dy / dist) * blast - 35 + (Math.random() - 0.5) * 35,
        vr: (Math.random() - 0.5) * 8,
        delay: Math.min(0.18, dist / 1200) + Math.random() * 0.04
      });
    }
  }

  const duration = 840 / speedMul;
  const t0 = performance.now();

  function frame(now) {
    const t = Math.min(1, (now - t0) / duration);
    ctx.clearRect(0, 0, c.canvas.width, c.canvas.height);

    for (const b of blocks) {
      const lt = Math.max(0, (t - b.delay) / (1 - b.delay));
      if (lt >= 1) continue;
      const dt = lt * 0.85;
      const tx = snap.x + b.cx + b.vx * dt;
      const ty = snap.y + b.cy + b.vy * dt + 170 * dt * dt;
      const rot = b.vr * dt;
      const scale = Math.max(0, 1 - Math.pow(lt, 1.4) * 0.85);
      const alpha = Math.max(0, 1 - Math.pow(lt, 1.9));

      ctx.save();
      ctx.globalAlpha = alpha;
      ctx.translate(tx, ty);
      ctx.rotate(rot);
      ctx.scale(scale, scale);

      ctx.drawImage(
        snap.off,
        b.col * swSrc, b.r * shSrc, swSrc + 0.4, shSrc + 0.4,
        -cw * 0.5, -ch * 0.5, cw + 0.4, ch + 0.4
      );
      ctx.restore();
    }

    if (t < 1 && c.running) c.raf = requestAnimationFrame(frame);
    else c.running = false;
  }
  c.raf = requestAnimationFrame(frame);
}

// 5. ГРАВИТАЦИОННЫЙ ПЕСОК (Gravity Sand)
function runSand(c, ctx, snap, sw, sh) {
  const offCtx = snap.off.getContext('2d');
  const img = offCtx.getImageData(0, 0, snap.off.width, snap.off.height).data;
  const step = Math.max(2, Math.round(2.4 * snap.dpr));
  const grains = [];

  for (let py = 0; py < snap.off.height; py += step) {
    for (let px = 0; px < snap.off.width; px += step) {
      const idx = (py * snap.off.width + px) * 4;
      const a = img[idx + 3];
      if (a < 25) continue;
      const lx = px / snap.dpr;
      const ly = py / snap.dpr;
      // Осыпается снизу вверх + лёгкая волна
      const fromBottom = 1 - ly / Math.max(1, snap.h);
      const delay = fromBottom * 0.42 + Math.random() * 0.12;
      grains.push({
        x: snap.x + lx,
        y: snap.y + ly,
        vx: (Math.random() - 0.5) * 32,
        vy: 15 + Math.random() * 35,
        r: img[idx], g: img[idx + 1], b: img[idx + 2], a: a / 255,
        size: 1.6 + Math.random() * 1.4,
        delay,
        life: 0.42 + Math.random() * 0.35
      });
    }
  }

  const duration = 1050 / speedMul;
  const t0 = performance.now();

  function frame(now) {
    const t = Math.min(1, (now - t0) / duration);
    ctx.clearRect(0, 0, sw, sh);

    // Оставшаяся верхняя часть пузыря
    const cutNorm = Math.min(1.05, t * 2.15);
    if (cutNorm < 1) {
      const keepH = snap.h * (1 - cutNorm);
      if (keepH > 1) {
        ctx.save();
        ctx.beginPath();
        ctx.rect(snap.x - 2, snap.y - 2, snap.w + 4, keepH + 2);
        ctx.clip();
        ctx.drawImage(snap.off, snap.x, snap.y, snap.w, snap.h);
        ctx.restore();
      }
    }

    // Падающие песчинки
    for (let i = 0; i < grains.length; i++) {
      const g = grains[i];
      if (t < g.delay) continue;
      const lt = (t - g.delay) / g.life;
      if (lt >= 1) continue;
      const px = g.x + g.vx * lt;
      const py = g.y + g.vy * lt + 185 * lt * lt;
      const alpha = g.a * (1 - Math.pow(lt, 1.8));
      ctx.fillStyle = `rgba(${g.r},${g.g},${g.b},${alpha.toFixed(3)})`;
      ctx.fillRect(px, py, g.size * (1 - lt * 0.25), g.size * (1 - lt * 0.25));
    }

    if (t < 1 && c.running) c.raf = requestAnimationFrame(frame);
    else c.running = false;
  }
  c.raf = requestAnimationFrame(frame);
}